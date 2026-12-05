//! Shared checkout boundary for text-only Fix providers.

use super::{Cancellation, ProviderError};
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const MAX_PATCH: usize = 8 * 1024 * 1024;
const APPLY: &[&str] = &["apply", "--no-unsafe-paths", "--no-ignore-whitespace", "--whitespace=nowarn", "--no-reject"];

pub(super) fn apply_text_patch(git: &str, cwd: &Path, text: &str, cancel: &Cancellation) -> Result<(), ProviderError> {
    check_cancel(cancel)?;
    let command = |args: &[&str]| {
        let mut command = Command::new(git);
        command.args(args).current_dir(cwd).env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        command
    };
    let run = |args: &[&str], input: &[u8]| {
        super::transport::capture(command(args), input.to_vec(), cancel, Some(Duration::from_secs(30)))
    };
    let top = run(&["rev-parse", "--show-toplevel"], &[])?;
    let root = cwd.canonicalize().map_err(|_| failed("could not resolve the checkout"))?;
    if top.status != 0 || Path::new(top.stdout_string().trim_end()) != root {
        return Err(failed("Fix requires the root of a Git checkout"));
    }
    // Keep an ending newline, which Git needs even if the answer wrapped the patch.
    let patch = format!("{}\n", text.trim_end_matches('\n'));
    if !patch.starts_with("diff --git ") || patch.len() >= MAX_PATCH || patch.contains('\0')
        || patch.lines().any(|line| {
            ["old mode ", "new mode ", "rename ", "copy ",
                "GIT binary patch", "Binary files "].iter().any(|bad| line.starts_with(bad))
                || line.strip_prefix("new file mode ").is_some_and(|mode| mode != "100644")
                || line.strip_prefix("deleted file mode ").is_some_and(|mode| !matches!(mode, "100644" | "100755"))
                || line.strip_prefix("index ").and_then(|index| index.split_once(' '))
                    .is_some_and(|(_, mode)| !matches!(mode, "100644" | "100755"))
        })
    {
        return Err(failed("Fix requires a Git text patch without renames, copies, or mode changes"));
    }
    let stats = run(&["apply", "--numstat", "-z", "-"], patch.as_bytes())?;
    if stats.status != 0 || stats.stdout.is_empty() {
        return Err(failed("the proposed patch is not a valid Git text patch"));
    }
    let entries = stats.stdout.strip_suffix(&[0]).ok_or(ProviderError::BadOutput)?;
    let mut staged = vec!["--literal-pathspecs", "diff", "--cached", "--quiet", "--no-ext-diff", "--no-textconv", "--"];
    let mut seen = HashSet::new();
    for entry in entries.split(|b| *b == 0) {
        check_cancel(cancel)?;
        let mut fields = std::str::from_utf8(entry).map_err(|_| ProviderError::BadOutput)?.splitn(3, '\t');
        for _ in 0..2 {
            if !fields.next().is_some_and(|count| count.parse::<u64>().is_ok()) {
                return Err(failed("the fix patch contains a non-text edit"));
            }
        }
        let path = fields.next().ok_or(ProviderError::BadOutput)?;
        if !seen.insert(Path::new(path)) {
            return Err(failed("the fix patch contains more than one edit for a file"));
        }
        check_patch_path(&root, Path::new(path))?;
        staged.push(path);
    }
    if run(&staged, &[])?.status != 0 {
        return Err(failed("the proposed patch would touch staged changes"));
    }
    // Validate against both the index and worktree, so an add cannot overwrite
    // an untracked file and an edit or delete cannot discard local changes.
    let check = run(&[APPLY, &["--index", "--check", "-"]].concat(), patch.as_bytes())?;
    if check.status != 0 {
        return Err(failed("the proposed patch does not apply cleanly to the index and checkout"));
    }
    check_cancel(cancel)?;
    // Let Git validate every hunk before writing. Once writes start, cancellation
    // must not kill Git between files. Keep the checkout until Git has exited.
    let applied = super::transport::capture(command(&[APPLY, &["-"]].concat()), patch.into_bytes(),
        &Cancellation::default(), None)?;
    if applied.status != 0 {
        return Err(failed("Git could not apply the proposed patch"));
    }
    Ok(())
}

fn check_patch_path(root: &Path, path: &Path) -> Result<(), ProviderError> {
    let mut components = path.components().peekable();
    if components.peek().is_none() {
        return Err(ProviderError::BadOutput);
    }
    let mut full = root.to_path_buf();
    while let Some(part) = components.next() {
        let std::path::Component::Normal(name) = part else {
            return Err(failed("the proposed patch has a path outside the checkout"));
        };
        if name.to_string_lossy().eq_ignore_ascii_case(".git") {
            return Err(failed("the proposed patch targets Git metadata"));
        }
        full.push(name);
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if components.peek().is_some() && meta.is_dir() => {}
            Ok(meta) if components.peek().is_none() && meta.is_file() => {
                #[cfg(unix)]
                if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
                    return Err(failed("the proposed patch would touch a hard link"));
                }
                if std::fs::read_to_string(&full).map_or(true, |s| s.contains('\0')) {
                    return Err(failed("the proposed patch must target text files"));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(failed("the proposed patch targets a link or conflicts with a file or directory")),
        }
    }
    Ok(())
}

fn failed(message: &str) -> ProviderError {
    ProviderError::Failed(format!("Fix: {message}."))
}

fn check_cancel(cancel: &Cancellation) -> Result<(), ProviderError> {
    if cancel.is_cancelled() { Err(ProviderError::Cancelled) } else { Ok(()) }
}
