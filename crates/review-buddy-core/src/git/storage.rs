//! Sizes and safe background cleanup for Review Buddy's managed Git caches.
//!
//! Only paths under the app's data directory (`repos/` and `worktrees/`) are
//! considered. User clones, PR state, drafts and unrelated files are never
//! touched. Every checkout is removed through [`WorktreeManager::remove_if_clean`];
//! a managed bare repository is removed only after it proves disposable: it is a
//! bare Git directory with no worktrees and no local-only commits.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::worktree::{RemoveOutcome, Worktree, WorktreeManager};

pub const DEFAULT_STORAGE_RETENTION_DAYS: u32 = 7;
pub const MIN_STORAGE_RETENTION_DAYS: u32 = 1;
pub const MAX_STORAGE_RETENTION_DAYS: u32 = 365;

pub const DEFAULT_STORAGE_REPO_LIMIT_BYTES: u64 = 5 * 1024 * 1024 * 1024;
pub const MIN_STORAGE_REPO_LIMIT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_STORAGE_REPO_LIMIT_BYTES: u64 = 100 * 1024 * 1024 * 1024;

const PROVENANCE_FILE: &str = "review-buddy-managed.json";
const PROVENANCE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct RepoProvenance {
    version: u32,
    repo: String,
    /// Refs observed immediately after the app cloned the bare cache.
    original_refs: Vec<(String, String)>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Managed bare repository path for a validated `owner/repo` slug.
pub fn managed_repo_path(root: &Path, name_with_owner: &str) -> Option<PathBuf> {
    let (owner, repo) = name_with_owner.split_once('/')?;
    (valid_name(owner) && valid_name(repo))
        .then(|| root.join("repos").join(owner).join(format!("{repo}.git")))
}

/// Managed checkout path for a validated `owner/repo` slug and PR number.
pub fn managed_worktree_path(root: &Path, name_with_owner: &str, number: u64) -> Option<PathBuf> {
    let (owner, repo) = name_with_owner.split_once('/')?;
    (valid_name(owner) && valid_name(repo)).then(|| {
        root.join("worktrees")
            .join(owner)
            .join(repo)
            .join(format!("pr-{number}"))
    })
}

/// Bytes used by the app-managed repository cache and PR checkouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageUsage {
    pub repos: u64,
    pub worktrees: u64,
}

impl StorageUsage {
    pub fn total(&self) -> u64 {
        self.repos.saturating_add(self.worktrees)
    }
}

/// Paths belonging to open PRs or active operations. Cleanup never touches them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageActive {
    pub repos: std::collections::BTreeSet<PathBuf>,
    pub worktrees: std::collections::BTreeSet<PathBuf>,
}

impl StorageActive {
    pub fn contains(&self, path: &Path) -> bool {
        if self.repos.contains(path) || self.worktrees.contains(path) {
            return true;
        }
        // macOS volumes are case-insensitive by default: the same owner/repo
        // opened with different casing resolves to the same managed directory.
        #[cfg(target_os = "macos")]
        {
            let needle = path.to_string_lossy().to_lowercase();
            return self
                .repos
                .iter()
                .chain(self.worktrees.iter())
                .any(|active| active.to_string_lossy().to_lowercase() == needle);
        }
        #[cfg(not(target_os = "macos"))]
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageCleanupOptions {
    /// Copies unused for at least this long are eligible for automatic cleanup.
    pub retention: Duration,
    /// Upper bound for `repos/`. Older safe repositories are evicted first.
    pub repo_limit_bytes: u64,
    /// Manual cleanup removes every safe inactive checkout, regardless of age.
    pub include_fresh_worktrees: bool,
    pub now: SystemTime,
}

impl StorageCleanupOptions {
    pub fn automatic(retention: Duration, repo_limit_bytes: u64) -> Self {
        Self {
            retention,
            repo_limit_bytes,
            include_fresh_worktrees: false,
            now: SystemTime::now(),
        }
    }

    pub fn manual(retention: Duration, repo_limit_bytes: u64) -> Self {
        Self {
            retention,
            repo_limit_bytes,
            include_fresh_worktrees: true,
            now: SystemTime::now(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanupItemKind {
    Worktree,
    Repository,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanupSkipReason {
    Active,
    Recent,
    Dirty,
    UnsafeCheckout,
    LocalCommits,
    MissingHead,
    NotManaged,
    SymbolicLink,
    WorktreesPresent,
    UnexpectedRefs,
    UnexpectedContents,
    NotBare,
    Unprovenanced,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupRemoved {
    pub kind: CleanupItemKind,
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupSkip {
    pub kind: CleanupItemKind,
    pub path: PathBuf,
    pub reason: CleanupSkipReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupError {
    pub kind: CleanupItemKind,
    pub path: PathBuf,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageCleanupReport {
    pub removed: Vec<CleanupRemoved>,
    pub skipped: Vec<CleanupSkip>,
    pub errors: Vec<CleanupError>,
}

impl StorageCleanupReport {
    pub fn freed_bytes(&self) -> u64 {
        self.removed.iter().map(|item| item.bytes).sum()
    }

    pub fn removed_of(&self, kind: CleanupItemKind) -> usize {
        self.removed.iter().filter(|item| item.kind == kind).count()
    }
}

/// Total size of the managed `repos/` and `worktrees/` directories. Symlinks are
/// not followed and do not count.
pub fn storage_usage(root: &Path) -> StorageUsage {
    StorageUsage {
        repos: dir_size(&root.join("repos")),
        worktrees: dir_size(&root.join("worktrees")),
    }
}

/// Size of a directory tree without following symlinks.
pub fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        total = total.saturating_add(dir_size(&entry.path()));
    }
    total
}

enum RepoCheckFailure {
    Skip(CleanupSkipReason),
    Error(String),
}

struct RepoInfo {
    path: PathBuf,
    slug: String,
    size: u64,
    last_used: SystemTime,
}

enum RepoDeleteOutcome {
    Removed,
    Skip(CleanupSkipReason),
    Error(String),
}

impl WorktreeManager {
    pub fn storage_usage(&self) -> StorageUsage {
        storage_usage(self.root())
    }

    /// Clean expired PR checkouts and, when `repos/` exceeds the limit, evict the
    /// least recently used disposable bare repositories. Blocking: run off the UI thread.
    pub fn clean_up_storage(
        &self,
        options: &StorageCleanupOptions,
        is_active: &(dyn Fn(&Path) -> bool + Sync),
    ) -> StorageCleanupReport {
        let mut report = StorageCleanupReport::default();
        let root = self.root();
        if let Some(worktrees_root) = safe_managed_root(root, "worktrees", &mut report) {
            let mut worktrees = Vec::new();
            discover_worktrees(&worktrees_root, &mut worktrees, &mut report);
            worktrees.sort();

            let mut registered_cache: HashMap<PathBuf, Result<Vec<PathBuf>, String>> =
                HashMap::new();
            for (path, owner, repo_name, number) in worktrees {
                let repo_dir = root.join("repos").join(format!("{owner}/{repo_name}.git"));
                if !managed_path_is_safe(root, &path) || !managed_path_is_safe(root, &repo_dir) {
                    report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::SymbolicLink,
                    });
                    continue;
                }
                if active_matches(is_active, &path) {
                    report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::Active,
                    });
                    continue;
                }
                let last_used = match newest_modified(&path) {
                    Ok(time) => time,
                    Err(message) => {
                        report.errors.push(CleanupError {
                            kind: CleanupItemKind::Worktree,
                            path,
                            message,
                        });
                        continue;
                    }
                };
                if !options.include_fresh_worktrees
                    && !expired(last_used, options.now, options.retention)
                {
                    report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::Recent,
                    });
                    continue;
                }
                if !worktree_gitfile_is_managed(&path, &repo_dir) {
                    report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::NotManaged,
                    });
                    continue;
                }

                let registered = match registered_cache
                    .entry(repo_dir.clone())
                    .or_insert_with(|| self.registered_worktrees(&repo_dir))
                {
                    Ok(paths) => paths,
                    Err(message) => {
                        report.errors.push(CleanupError {
                            kind: CleanupItemKind::Worktree,
                            path,
                            message: message.clone(),
                        });
                        continue;
                    }
                };
                let canonical_path = match fs::canonicalize(&path) {
                    Ok(path) => path,
                    Err(error) => {
                        report.errors.push(CleanupError {
                            kind: CleanupItemKind::Worktree,
                            path,
                            message: error.to_string(),
                        });
                        continue;
                    }
                };
                if !registered.iter().any(|entry| entry == &canonical_path) {
                    report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::NotManaged,
                    });
                    continue;
                }

                let wt = Worktree {
                    path: path.clone(),
                    branch: format!("review-buddy/pr-{number}"),
                    repo_dir: repo_dir.clone(),
                    remote_head_ref: format!("refs/review-buddy/head-{number}"),
                };
                let pr_head = match self.resolve_commit(&repo_dir, &wt.remote_head_ref) {
                    Ok(Some(sha)) => sha,
                    Ok(None) => {
                        report.skipped.push(CleanupSkip {
                            kind: CleanupItemKind::Worktree,
                            path,
                            reason: CleanupSkipReason::MissingHead,
                        });
                        continue;
                    }
                    Err(message) => {
                        report.errors.push(CleanupError {
                            kind: CleanupItemKind::Worktree,
                            path,
                            message,
                        });
                        continue;
                    }
                };
                if active_matches(is_active, &wt.path) {
                    report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::Active,
                    });
                    continue;
                }
                let bytes = dir_size(&wt.path);
                // The final activity check and the removal happen under the same
                // WorktreeManager mutex that serializes worktree preparation.
                let outcome = self.with_mutation(|| {
                    if active_matches(is_active, &wt.path) {
                        return Ok(RemoveOutcome::Active);
                    }
                    let still_allowed = || !active_matches(is_active, &wt.path);
                    self.remove_if_clean_checked_guarded_unlocked(&wt, &pr_head, &still_allowed)
                });
                match outcome {
                    Ok(RemoveOutcome::Removed) => {
                        if wt.path.exists() {
                            report.errors.push(CleanupError {
                                kind: CleanupItemKind::Worktree,
                                path,
                                message:
                                    "Git reported a removal, but the checkout is still present."
                                        .into(),
                            });
                        } else {
                            report.removed.push(CleanupRemoved {
                                kind: CleanupItemKind::Worktree,
                                path,
                                bytes,
                            });
                        }
                    }
                    Ok(RemoveOutcome::Dirty) => report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::Dirty,
                    }),
                    Ok(RemoveOutcome::Unsafe) => report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::UnsafeCheckout,
                    }),
                    Ok(RemoveOutcome::LocalCommits) => report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::LocalCommits,
                    }),
                    Ok(RemoveOutcome::Active) => report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::Active,
                    }),
                    Err(error) => report.errors.push(CleanupError {
                        kind: CleanupItemKind::Worktree,
                        path,
                        message: error.to_string(),
                    }),
                }
            }
        }
        if options.repo_limit_bytes == 0 {
            return report;
        }
        let repos_root = match safe_managed_root(root, "repos", &mut report) {
            Some(path) => path,
            None => return report,
        };
        let mut total = dir_size(&repos_root);
        if total <= options.repo_limit_bytes {
            return report;
        }

        let mut repos = Vec::new();
        discover_repos(&repos_root, &mut repos, &mut report);
        let mut kept = Vec::new();
        for (path, slug) in repos {
            if !managed_path_is_safe(root, &path) {
                report.skipped.push(CleanupSkip {
                    kind: CleanupItemKind::Repository,
                    path,
                    reason: CleanupSkipReason::SymbolicLink,
                });
                continue;
            }
            if active_matches(is_active, &path) {
                report.skipped.push(CleanupSkip {
                    kind: CleanupItemKind::Repository,
                    path,
                    reason: CleanupSkipReason::Active,
                });
                continue;
            }
            let last_used = match newest_modified(&path) {
                Ok(time) => time,
                Err(message) => {
                    report.errors.push(CleanupError {
                        kind: CleanupItemKind::Repository,
                        path,
                        message,
                    });
                    continue;
                }
            };
            let size = dir_size(&path);
            match self.repository_is_safe(&path, &slug) {
                Ok(()) => kept.push(RepoInfo {
                    path,
                    slug,
                    size,
                    last_used,
                }),
                Err(RepoCheckFailure::Skip(reason)) => report.skipped.push(CleanupSkip {
                    kind: CleanupItemKind::Repository,
                    path,
                    reason,
                }),
                Err(RepoCheckFailure::Error(message)) => report.errors.push(CleanupError {
                    kind: CleanupItemKind::Repository,
                    path,
                    message,
                }),
            }
        }
        kept.sort_by(|a, b| {
            a.last_used
                .cmp(&b.last_used)
                .then_with(|| a.path.cmp(&b.path))
        });
        for candidate in kept {
            if total <= options.repo_limit_bytes {
                break;
            }
            if active_matches(is_active, &candidate.path) {
                report.skipped.push(CleanupSkip {
                    kind: CleanupItemKind::Repository,
                    path: candidate.path,
                    reason: CleanupSkipReason::Active,
                });
                continue;
            }
            // Revalidate and delete under the preparation mutex so a concurrent
            // ensure_worktree/fetch for an open PR cannot race with deletion.
            let outcome = self.with_mutation(|| {
                match self.repository_is_safe(&candidate.path, &candidate.slug) {
                    Ok(()) => {
                        if active_matches(is_active, &candidate.path) {
                            return RepoDeleteOutcome::Skip(CleanupSkipReason::Active);
                        }
                        match fs::remove_dir_all(&candidate.path) {
                            Ok(()) => RepoDeleteOutcome::Removed,
                            Err(error) => RepoDeleteOutcome::Error(error.to_string()),
                        }
                    }
                    Err(RepoCheckFailure::Skip(reason)) => RepoDeleteOutcome::Skip(reason),
                    Err(RepoCheckFailure::Error(message)) => RepoDeleteOutcome::Error(message),
                }
            });
            match outcome {
                RepoDeleteOutcome::Removed => {
                    total = total.saturating_sub(candidate.size);
                    report.removed.push(CleanupRemoved {
                        kind: CleanupItemKind::Repository,
                        path: candidate.path,
                        bytes: candidate.size,
                    });
                }
                RepoDeleteOutcome::Skip(reason) => report.skipped.push(CleanupSkip {
                    kind: CleanupItemKind::Repository,
                    path: candidate.path,
                    reason,
                }),
                RepoDeleteOutcome::Error(message) => report.errors.push(CleanupError {
                    kind: CleanupItemKind::Repository,
                    path: candidate.path,
                    message,
                }),
            }
        }
        report
    }

    pub(crate) fn record_repo_provenance(&self, repo_dir: &Path, repo: &str) -> Result<(), String> {
        // Scripted test runners may report a successful clone without creating
        // a directory. Real clones always exist here; unmarked caches are never
        // deleted by cleanup.
        if !repo_dir.is_dir() {
            return Ok(());
        }
        let refs = self.all_refs(repo_dir)?;
        let data = RepoProvenance {
            version: PROVENANCE_VERSION,
            repo: repo.to_string(),
            original_refs: refs,
        };
        let bytes = serde_json::to_vec_pretty(&data).map_err(|error| error.to_string())?;
        let temp = repo_dir.join(format!(".{PROVENANCE_FILE}.tmp"));
        fs::write(&temp, bytes).map_err(|error| error.to_string())?;
        fs::rename(&temp, repo_dir.join(PROVENANCE_FILE)).map_err(|error| error.to_string())
    }

    fn all_refs(&self, repo_dir: &Path) -> Result<Vec<(String, String)>, String> {
        let out = self
            .run_git_unchecked(vec![
                "--git-dir".into(),
                repo_dir.to_string_lossy().into_owned(),
                "for-each-ref".into(),
                "--format=%(refname) %(objectname)".into(),
            ])
            .map_err(|error| error.to_string())?;
        if out.status != 0 {
            return Err(git_error(&out.stderr, "Could not read Git refs."));
        }
        let mut refs = Vec::new();
        for line in out.stdout_string().lines() {
            let Some((name, sha)) = line.split_once(' ') else {
                return Err("Could not parse Git refs.".into());
            };
            refs.push((name.to_string(), sha.to_string()));
        }
        Ok(refs)
    }

    fn registered_worktrees(&self, repo_dir: &Path) -> Result<Vec<PathBuf>, String> {
        let out = self
            .run_git_unchecked(vec![
                "--git-dir".into(),
                repo_dir.to_string_lossy().into_owned(),
                "worktree".into(),
                "list".into(),
                "--porcelain".into(),
            ])
            .map_err(|error| error.to_string())?;
        if out.status != 0 {
            return Err(git_error(&out.stderr, "Could not verify linked worktrees."));
        }
        let mut paths = Vec::new();
        for line in out.stdout_string().lines() {
            let Some(raw) = line.strip_prefix("worktree ") else {
                continue;
            };
            let path = PathBuf::from(raw);
            paths.push(fs::canonicalize(&path).unwrap_or(path));
        }
        Ok(paths)
    }

    fn resolve_commit(&self, repo_dir: &Path, name: &str) -> Result<Option<String>, String> {
        let out = self
            .run_git_unchecked(vec![
                "--git-dir".into(),
                repo_dir.to_string_lossy().into_owned(),
                "rev-parse".into(),
                "--verify".into(),
                "--quiet".into(),
                format!("{name}^{{commit}}"),
            ])
            .map_err(|error| error.to_string())?;
        if out.status != 0 {
            return Ok(None);
        }
        let sha = out.stdout_string().trim().to_owned();
        Ok((!sha.is_empty()).then_some(sha))
    }

    fn repository_is_safe(&self, repo_dir: &Path, repo_slug: &str) -> Result<(), RepoCheckFailure> {
        let git = |args: &[String]| -> Result<String, RepoCheckFailure> {
            let mut all = vec![
                "--git-dir".to_string(),
                repo_dir.to_string_lossy().into_owned(),
            ];
            all.extend(args.iter().cloned());
            let out = self
                .run_git_unchecked(all)
                .map_err(|error| RepoCheckFailure::Error(error.to_string()))?;
            if out.status != 0 {
                return Err(RepoCheckFailure::Error(git_error(
                    &out.stderr,
                    "Could not verify the managed repository.",
                )));
            }
            Ok(out.stdout_string())
        };

        if git(&["rev-parse".into(), "--is-bare-repository".into()])?.trim() != "true" {
            return Err(RepoCheckFailure::Skip(CleanupSkipReason::NotBare));
        }
        let absolute = git(&["rev-parse".into(), "--absolute-git-dir".into()])?;
        match (
            fs::canonicalize(absolute.trim()),
            fs::canonicalize(repo_dir),
        ) {
            (Ok(found), Ok(expected)) if found == expected => {}
            _ => return Err(RepoCheckFailure::Skip(CleanupSkipReason::NotManaged)),
        }

        // Top-level Git metadata only. Foreign files inside the managed clone stop cleanup.
        let entries =
            fs::read_dir(repo_dir).map_err(|error| RepoCheckFailure::Error(error.to_string()))?;
        for entry in entries {
            let entry = entry.map_err(|error| RepoCheckFailure::Error(error.to_string()))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return Err(RepoCheckFailure::Skip(
                    CleanupSkipReason::UnexpectedContents,
                ));
            };
            let meta = fs::symlink_metadata(entry.path())
                .map_err(|error| RepoCheckFailure::Error(error.to_string()))?;
            if meta.file_type().is_symlink() {
                return Err(RepoCheckFailure::Skip(CleanupSkipReason::SymbolicLink));
            }
            if !matches!(
                name,
                "HEAD"
                    | "config"
                    | "description"
                    | "hooks"
                    | "info"
                    | "objects"
                    | "packed-refs"
                    | "refs"
                    | "worktrees"
                    | "logs"
                    | "index"
                    | "branches"
                    | "FETCH_HEAD"
                    | "ORIG_HEAD"
                    | PROVENANCE_FILE
            ) {
                return Err(RepoCheckFailure::Skip(
                    CleanupSkipReason::UnexpectedContents,
                ));
            }
        }

        let marker = repo_dir.join(PROVENANCE_FILE);
        let marker_meta = fs::symlink_metadata(&marker)
            .map_err(|_| RepoCheckFailure::Skip(CleanupSkipReason::Unprovenanced))?;
        if !marker_meta.is_file() || marker_meta.file_type().is_symlink() {
            return Err(RepoCheckFailure::Skip(CleanupSkipReason::Unprovenanced));
        }
        let provenance: RepoProvenance = fs::read(&marker)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or(RepoCheckFailure::Skip(CleanupSkipReason::Unprovenanced))?;
        if provenance.version != PROVENANCE_VERSION || provenance.repo != repo_slug {
            return Err(RepoCheckFailure::Skip(CleanupSkipReason::Unprovenanced));
        }

        let worktrees = self
            .registered_worktrees(repo_dir)
            .map_err(RepoCheckFailure::Error)?;
        let expected = fs::canonicalize(repo_dir)
            .map_err(|error| RepoCheckFailure::Error(error.to_string()))?;
        if worktrees.len() != 1 || worktrees[0] != expected {
            return Err(RepoCheckFailure::Skip(CleanupSkipReason::WorktreesPresent));
        }
        let admin = repo_dir.join("worktrees");
        match fs::symlink_metadata(&admin) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(RepoCheckFailure::Skip(CleanupSkipReason::SymbolicLink));
            }
            Ok(meta) if meta.is_dir() => {
                if fs::read_dir(&admin)
                    .map_err(|error| RepoCheckFailure::Error(error.to_string()))?
                    .next()
                    .is_some()
                {
                    return Err(RepoCheckFailure::Skip(CleanupSkipReason::WorktreesPresent));
                }
            }
            Ok(_) => {
                return Err(RepoCheckFailure::Skip(
                    CleanupSkipReason::UnexpectedContents,
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(RepoCheckFailure::Error(error.to_string())),
        }

        let head = git(&["symbolic-ref".into(), "-q".into(), "HEAD".into()]);
        if head.is_err() {
            return Err(RepoCheckFailure::Skip(CleanupSkipReason::UnexpectedRefs));
        }
        let refs = git(&[
            "for-each-ref".into(),
            "--format=%(refname) %(objectname)".into(),
        ])?;
        let current: Vec<(String, String)> = refs
            .lines()
            .map(|line| {
                line.split_once(' ')
                    .map(|(name, sha)| (name.to_string(), sha.to_string()))
                    .ok_or(RepoCheckFailure::Skip(CleanupSkipReason::UnexpectedRefs))
            })
            .collect::<Result<_, _>>()?;
        for (name, original) in &provenance.original_refs {
            if !current
                .iter()
                .any(|(current_name, sha)| current_name == name && sha == original)
            {
                return Err(RepoCheckFailure::Skip(CleanupSkipReason::UnexpectedRefs));
            }
        }
        for (name, sha) in &current {
            if provenance
                .original_refs
                .iter()
                .any(|(original_name, _)| original_name == name)
            {
                continue;
            }
            if let Some(number) = name
                .strip_prefix("refs/heads/review-buddy/pr-")
                .filter(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
            {
                let head_ref = format!("refs/review-buddy/head-{number}^{{commit}}");
                let Ok(remote) = git(&[
                    "rev-parse".into(),
                    "--verify".into(),
                    "--quiet".into(),
                    head_ref,
                ]) else {
                    return Err(RepoCheckFailure::Skip(CleanupSkipReason::LocalCommits));
                };
                let remote = remote.trim();
                let ancestor = self
                    .run_git_unchecked(vec![
                        "--no-replace-objects".into(),
                        "--git-dir".into(),
                        repo_dir.to_string_lossy().into_owned(),
                        "merge-base".into(),
                        "--is-ancestor".into(),
                        sha.clone(),
                        remote.to_string(),
                    ])
                    .map_err(|error| RepoCheckFailure::Error(error.to_string()))?;
                match ancestor.status {
                    0 => {}
                    1 => return Err(RepoCheckFailure::Skip(CleanupSkipReason::LocalCommits)),
                    _ => {
                        return Err(RepoCheckFailure::Error(git_error(
                            &ancestor.stderr,
                            "Could not verify local commits.",
                        )));
                    }
                }
            } else if let Some(rest) = name.strip_prefix("refs/review-buddy/") {
                let valid = ["base-", "head-"].iter().any(|prefix| {
                    rest.strip_prefix(prefix).is_some_and(|number| {
                        !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
                    })
                });
                if !valid {
                    return Err(RepoCheckFailure::Skip(CleanupSkipReason::UnexpectedRefs));
                }
            } else if name.starts_with("refs/heads/review-buddy/") {
                return Err(RepoCheckFailure::Skip(CleanupSkipReason::UnexpectedRefs));
            } else {
                // A local branch/tag/ref created after the clone is not covered by
                // the creation provenance and must be preserved.
                return Err(RepoCheckFailure::Skip(CleanupSkipReason::UnexpectedRefs));
            }
        }
        Ok(())
    }
}

fn active_matches(is_active: &(dyn Fn(&Path) -> bool + Sync), path: &Path) -> bool {
    if is_active(path) {
        return true;
    }
    fs::canonicalize(path)
        .ok()
        .is_some_and(|canonical| canonical != path && is_active(&canonical))
}

fn safe_managed_root(
    root: &Path,
    name: &str,
    report: &mut StorageCleanupReport,
) -> Option<PathBuf> {
    let path = root.join(name);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            report.errors.push(CleanupError {
                kind: if name == "repos" {
                    CleanupItemKind::Repository
                } else {
                    CleanupItemKind::Worktree
                },
                path,
                message: "The managed storage directory is a symbolic link.".into(),
            });
            None
        }
        Ok(meta) if meta.is_dir() => Some(path),
        Ok(_) => {
            report.errors.push(CleanupError {
                kind: if name == "repos" {
                    CleanupItemKind::Repository
                } else {
                    CleanupItemKind::Worktree
                },
                path,
                message: "The managed storage path is not a directory.".into(),
            });
            None
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            report.errors.push(CleanupError {
                kind: if name == "repos" {
                    CleanupItemKind::Repository
                } else {
                    CleanupItemKind::Worktree
                },
                path,
                message: error.to_string(),
            });
            None
        }
    }
}

fn read_dirs(path: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut entries = Vec::new();
    let list = fs::read_dir(path).map_err(|error| error.to_string())?;
    for entry in list {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((name, entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn discover_worktrees(
    root: &Path,
    candidates: &mut Vec<(PathBuf, String, String, u64)>,
    report: &mut StorageCleanupReport,
) {
    let owners = match read_dirs(root) {
        Ok(entries) => entries,
        Err(message) => {
            report.errors.push(CleanupError {
                kind: CleanupItemKind::Worktree,
                path: root.to_path_buf(),
                message,
            });
            return;
        }
    };
    for (owner, owner_path) in owners {
        if !valid_name(&owner) {
            continue;
        }
        let meta = match fs::symlink_metadata(&owner_path) {
            Ok(meta) => meta,
            Err(error) => {
                report.errors.push(CleanupError {
                    kind: CleanupItemKind::Worktree,
                    path: owner_path,
                    message: error.to_string(),
                });
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            report.skipped.push(CleanupSkip {
                kind: CleanupItemKind::Worktree,
                path: owner_path,
                reason: CleanupSkipReason::SymbolicLink,
            });
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        let repos = match read_dirs(&owner_path) {
            Ok(entries) => entries,
            Err(message) => {
                report.errors.push(CleanupError {
                    kind: CleanupItemKind::Worktree,
                    path: owner_path,
                    message,
                });
                continue;
            }
        };
        for (repo, repo_path) in repos {
            if !valid_name(&repo) {
                continue;
            }
            let meta = match fs::symlink_metadata(&repo_path) {
                Ok(meta) => meta,
                Err(error) => {
                    report.errors.push(CleanupError {
                        kind: CleanupItemKind::Worktree,
                        path: repo_path,
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                report.skipped.push(CleanupSkip {
                    kind: CleanupItemKind::Worktree,
                    path: repo_path,
                    reason: CleanupSkipReason::SymbolicLink,
                });
                continue;
            }
            if !meta.is_dir() {
                continue;
            }
            let prs = match read_dirs(&repo_path) {
                Ok(entries) => entries,
                Err(message) => {
                    report.errors.push(CleanupError {
                        kind: CleanupItemKind::Worktree,
                        path: repo_path,
                        message,
                    });
                    continue;
                }
            };
            for (name, path) in prs {
                let Some(number) = name
                    .strip_prefix("pr-")
                    .filter(|number| {
                        !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
                    })
                    .and_then(|number| number.parse::<u64>().ok())
                else {
                    continue;
                };
                if format!("pr-{number}") != name || number == 0 {
                    continue;
                }
                let meta = match fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(error) => {
                        report.errors.push(CleanupError {
                            kind: CleanupItemKind::Worktree,
                            path,
                            message: error.to_string(),
                        });
                        continue;
                    }
                };
                if meta.file_type().is_symlink() {
                    report.skipped.push(CleanupSkip {
                        kind: CleanupItemKind::Worktree,
                        path,
                        reason: CleanupSkipReason::SymbolicLink,
                    });
                    continue;
                }
                if !meta.is_dir() {
                    continue;
                }
                candidates.push((path, owner.clone(), repo.clone(), number));
            }
        }
    }
}

fn discover_repos(
    root: &Path,
    candidates: &mut Vec<(PathBuf, String)>,
    report: &mut StorageCleanupReport,
) {
    let owners = match read_dirs(root) {
        Ok(entries) => entries,
        Err(message) => {
            report.errors.push(CleanupError {
                kind: CleanupItemKind::Repository,
                path: root.to_path_buf(),
                message,
            });
            return;
        }
    };
    for (owner, owner_path) in owners {
        if !valid_name(&owner) {
            continue;
        }
        let meta = match fs::symlink_metadata(&owner_path) {
            Ok(meta) => meta,
            Err(error) => {
                report.errors.push(CleanupError {
                    kind: CleanupItemKind::Repository,
                    path: owner_path,
                    message: error.to_string(),
                });
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            report.skipped.push(CleanupSkip {
                kind: CleanupItemKind::Repository,
                path: owner_path,
                reason: CleanupSkipReason::SymbolicLink,
            });
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        let repos = match read_dirs(&owner_path) {
            Ok(entries) => entries,
            Err(message) => {
                report.errors.push(CleanupError {
                    kind: CleanupItemKind::Repository,
                    path: owner_path,
                    message,
                });
                continue;
            }
        };
        for (name, path) in repos {
            let Some(repo) = name.strip_suffix(".git") else {
                continue;
            };
            if !valid_name(repo) {
                continue;
            }
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) => {
                    report.errors.push(CleanupError {
                        kind: CleanupItemKind::Repository,
                        path,
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                report.skipped.push(CleanupSkip {
                    kind: CleanupItemKind::Repository,
                    path,
                    reason: CleanupSkipReason::SymbolicLink,
                });
                continue;
            }
            if meta.is_dir() {
                candidates.push((path, format!("{owner}/{repo}")));
            }
        }
    }
}

fn managed_path_is_safe(root: &Path, path: &Path) -> bool {
    let Ok(root_canonical) = fs::canonicalize(root) else {
        return false;
    };
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        let Ok(meta) = fs::symlink_metadata(&current) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
    }
    fs::canonicalize(path).is_ok_and(|canonical| canonical.starts_with(&root_canonical))
}

fn worktree_gitfile_is_managed(path: &Path, repo_dir: &Path) -> bool {
    let gitfile = path.join(".git");
    let Ok(meta) = fs::symlink_metadata(&gitfile) else {
        return false;
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return false;
    }
    let Ok(content) = fs::read_to_string(&gitfile) else {
        return false;
    };
    let Some(target) = content.trim().strip_prefix("gitdir:") else {
        return false;
    };
    let target = PathBuf::from(target.trim());
    let target = if target.is_absolute() {
        target
    } else {
        path.join(target)
    };
    let (Ok(target), Ok(admin)) = (
        fs::canonicalize(target),
        fs::canonicalize(repo_dir.join("worktrees")),
    ) else {
        return false;
    };
    target.starts_with(admin)
}

fn expired(last_used: SystemTime, now: SystemTime, retention: Duration) -> bool {
    now.duration_since(last_used)
        .is_ok_and(|age| age >= retention)
}

/// Latest modification time in a directory tree; symlinks are not followed.
fn newest_modified(path: &Path) -> Result<SystemTime, String> {
    let meta = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("The path is a symbolic link.".into());
    }
    let mut newest = meta.modified().map_err(|error| error.to_string())?;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|error| error.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let child = entry.path();
            let meta = fs::symlink_metadata(&child).map_err(|error| error.to_string())?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let modified = meta.modified().map_err(|error| error.to_string())?;
            if modified > newest {
                newest = modified;
            }
            if meta.is_dir() {
                stack.push(child);
            }
        }
    }
    Ok(newest)
}

fn git_error(stderr: &[u8], fallback: &str) -> String {
    let message = String::from_utf8_lossy(stderr);
    let message = message.trim();
    if message.is_empty() {
        fallback.to_string()
    } else {
        message.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::process::{ProcessRunner, ToolLocator};
    use crate::models::{PRDetail, PRRef};
    use std::process::Command;
    use std::sync::Arc;

    struct Sandbox {
        dir: PathBuf,
        origin: PathBuf,
        git: String,
        manager: WorktreeManager,
    }

    impl Sandbox {
        fn new() -> Self {
            let base = fs::canonicalize(std::env::temp_dir()).unwrap();
            let dir = base.join(format!("rb-storage-{}", uuid::Uuid::new_v4()));
            let origin = dir.join("origin");
            fs::create_dir_all(&origin).unwrap();
            let git = ToolLocator::find("git").expect("git");
            let sb = Sandbox {
                dir: dir.clone(),
                origin: origin.clone(),
                git: git.clone(),
                manager: WorktreeManager::with_options(
                    dir.join("support"),
                    Arc::new(ProcessRunner::new()),
                    Some(git),
                    Some(Box::new(move |_: &str| {
                        origin.to_string_lossy().into_owned()
                    })),
                )
                .unwrap(),
            };
            sb.git_cmd(&sb.origin, &["init", "-q", "-b", "main"]);
            sb.git_cmd(&sb.origin, &["config", "user.email", "test@example.com"]);
            sb.git_cmd(&sb.origin, &["config", "user.name", "Test"]);
            sb.write("a.txt", "one\ntwo\n");
            sb.git_cmd(&sb.origin, &["add", "."]);
            sb.git_cmd(&sb.origin, &["commit", "-q", "-m", "base"]);
            sb.git_cmd(&sb.origin, &["checkout", "-q", "-b", "feature"]);
            sb.write("a.txt", "one\nTWO\n");
            sb.git_cmd(&sb.origin, &["add", "."]);
            sb.git_cmd(&sb.origin, &["commit", "-q", "-m", "feature"]);
            sb.git_cmd(&sb.origin, &["update-ref", "refs/pull/1/head", "HEAD"]);
            sb.git_cmd(&sb.origin, &["update-ref", "refs/pull/2/head", "HEAD"]);
            sb.git_cmd(&sb.origin, &["checkout", "-q", "main"]);
            sb
        }

        fn git_cmd(&self, cwd: &Path, args: &[&str]) {
            let mut cmd = Command::new(&self.git);
            cmd.arg("-C").arg(cwd).args(args);
            for (k, v) in [
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_TERMINAL_PROMPT", "0"),
            ] {
                cmd.env(k, v);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.origin.join(name), text).unwrap();
        }

        fn pr(&self, number: u64) -> PRDetail {
            let head = self
                .manager
                .run_git_unchecked(vec![
                    "-C".into(),
                    self.origin.to_string_lossy().into_owned(),
                    "rev-parse".into(),
                    "refs/heads/feature".into(),
                ])
                .unwrap();
            let head = String::from_utf8_lossy(&head.stdout).trim().to_owned();
            let mut pr = PRDetail::new(
                PRRef::new("o", "r", number),
                "PR",
                "T",
                "main",
                "feature",
                "",
                &head,
            );
            pr.head_repo_name_with_owner = Some("o/r".into());
            pr
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn options(include_fresh: bool, limit: u64) -> StorageCleanupOptions {
        StorageCleanupOptions {
            retention: Duration::from_secs(7 * 24 * 3600),
            repo_limit_bytes: limit,
            include_fresh_worktrees: include_fresh,
            now: SystemTime::now(),
        }
    }

    #[test]
    fn reports_managed_sizes_and_ignores_symlinked_directories() {
        let sb = Sandbox::new();
        let wt = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let usage = sb.manager.storage_usage();
        assert!(usage.repos > 0 && usage.worktrees > 0);
        assert_eq!(usage.total(), usage.repos + usage.worktrees);
        assert!(wt.path.exists());

        let outside = sb.dir.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret"), vec![0u8; 1024]).unwrap();
        let root = sb.manager.root();
        fs::create_dir_all(root.join("worktrees/o/r")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("worktrees/o/r/pr-9")).unwrap();
        let usage2 = sb.manager.storage_usage();
        assert_eq!(usage.worktrees, usage2.worktrees);
        assert!(outside.join("secret").exists());
    }

    fn age_tree(path: &Path, time: SystemTime) {
        use std::fs::File;
        let meta = fs::symlink_metadata(path).unwrap();
        if meta.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                age_tree(&entry.unwrap().path(), time);
            }
            File::open(path).unwrap().set_modified(time).unwrap();
        } else if !meta.file_type().is_symlink() {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
    }

    #[test]
    fn cleans_expired_and_manual_checkouts_only_when_safe() {
        let sb = Sandbox::new();
        let old = SystemTime::now() - Duration::from_secs(10 * 24 * 3600);
        let wt1 = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let wt2 = sb.manager.ensure_worktree(&sb.pr(2), None).unwrap();
        age_tree(&wt1.path, old);
        age_tree(&wt2.path, old);
        fs::write(wt2.path.join("a.txt"), "dirty\n").unwrap();
        age_tree(&wt2.path, old);

        let report = sb
            .manager
            .clean_up_storage(&options(false, u64::MAX), &|_: &Path| false);
        assert!(!wt1.path.exists(), "{report:?}");
        assert!(wt2.path.exists(), "dirty checkout must stay: {report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.removed.len(), 1);
        assert_eq!(report.removed[0].kind, CleanupItemKind::Worktree);
        assert!(report.removed[0].bytes > 0);
        assert!(report
            .skipped
            .iter()
            .any(|s| s.path == wt2.path && s.reason == CleanupSkipReason::Dirty));

        // Manual cleanup skips dirty and removes fresh clean checkouts.
        let wt3 = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let report = sb
            .manager
            .clean_up_storage(&options(true, u64::MAX), &|_: &Path| false);
        assert!(!wt3.path.exists(), "{report:?}");
        assert!(wt2.path.exists(), "dirty checkout must stay: {report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn active_pr_protects_its_repo_but_not_other_clean_checkouts() {
        let sb = Sandbox::new();
        let open = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let unused = sb.manager.ensure_worktree(&sb.pr(2), None).unwrap();

        let report = sb.manager.clean_up_storage(&options(true, 1), &|path| {
            path == open.path || path == open.repo_dir
        });

        assert!(report.errors.is_empty(), "{report:?}");
        assert!(open.path.exists() && open.repo_dir.exists());
        assert!(!unused.path.exists(), "{report:?}");
    }

    #[test]
    fn preserves_active_and_unpushed_worktrees() {
        let sb = Sandbox::new();
        let wt = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let report = sb
            .manager
            .clean_up_storage(&options(true, u64::MAX), &|path: &Path| path == wt.path);
        assert!(wt.path.exists());
        assert!(report
            .skipped
            .iter()
            .any(|s| s.reason == CleanupSkipReason::Active));
        assert!(report.errors.is_empty(), "{report:?}");

        let head = sb.manager.head_sha(&wt).unwrap();
        fs::write(wt.path.join("a.txt"), "local\n").unwrap();
        sb.git_cmd(&wt.path, &["add", "a.txt"]);
        sb.git_cmd(&wt.path, &["commit", "-q", "-m", "local"]);
        assert_ne!(sb.manager.head_sha(&wt).unwrap(), head);
        let report = sb
            .manager
            .clean_up_storage(&options(true, u64::MAX), &|_: &Path| false);
        assert!(wt.path.exists(), "unpushed commits must stay: {report:?}");
        assert!(report
            .skipped
            .iter()
            .any(|s| s.reason == CleanupSkipReason::LocalCommits));
    }

    #[test]
    fn repo_limit_evicts_least_recently_used_repository_only_when_safe() {
        let sb = Sandbox::new();
        let wt = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let repo = sb.manager.managed_repo_dir("o/r");
        assert!(
            repo.join("FETCH_HEAD").exists(),
            "fetch leaves FETCH_HEAD in the bare repo"
        );
        sb.manager
            .remove_if_clean(&wt, &sb.manager.head_sha(&wt).unwrap())
            .unwrap();
        assert!(repo.exists());
        let usage = sb.manager.storage_usage();
        let report = sb
            .manager
            .clean_up_storage(&options(false, 1), &|_: &Path| false);
        assert!(!repo.exists(), "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.removed_of(CleanupItemKind::Repository), 1);
        assert!(report
            .removed
            .iter()
            .any(|r| r.kind == CleanupItemKind::Repository && r.bytes == usage.repos));
    }

    #[test]
    fn repo_with_local_ref_or_foreign_file_is_preserved() {
        let sb = Sandbox::new();
        let wt = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let head = sb.manager.head_sha(&wt).unwrap();
        sb.manager.remove_if_clean(&wt, &head).unwrap();
        let repo = sb.manager.managed_repo_dir("o/r");
        // Unpushed branch on the bare cache.
        let local = sb.git_stdout(
            &repo,
            &[
                "commit-tree",
                &format!("{head}^{{tree}}"),
                "-p",
                &head,
                "-m",
                "local",
            ],
        );
        sb.git_cmd(
            &repo,
            &["update-ref", "refs/heads/review-buddy/pr-1", &local],
        );
        let report = sb
            .manager
            .clean_up_storage(&options(false, 1), &|_: &Path| false);
        assert!(
            repo.exists(),
            "unpushed branch must preserve repo: {report:?}"
        );
        assert!(report
            .skipped
            .iter()
            .any(|s| s.reason == CleanupSkipReason::LocalCommits));

        // Foreign file inside the managed repo also preserves it.
        sb.git_cmd(&repo, &["update-ref", "-d", "refs/heads/review-buddy/pr-1"]);
        fs::write(repo.join("my-notes.txt"), "keep").unwrap();
        let report = sb
            .manager
            .clean_up_storage(&options(false, 1), &|_: &Path| false);
        assert!(repo.exists(), "foreign file must preserve repo: {report:?}");
        assert!(report
            .skipped
            .iter()
            .any(|s| s.reason == CleanupSkipReason::UnexpectedContents));
    }

    impl Sandbox {
        fn git_stdout(&self, cwd: &Path, args: &[&str]) -> String {
            let out = Command::new(&self.git)
                .arg("-C")
                .arg(cwd)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        }
    }

    #[test]
    fn preserves_unmarked_bare_repositories() {
        let sb = Sandbox::new();
        let repo = sb.dir.join("support/repos/o/unmarked.git");
        fs::create_dir_all(repo.parent().unwrap()).unwrap();
        let out = Command::new(&sb.git)
            .args(["clone", "-q", "--bare"])
            .arg(&sb.origin)
            .arg(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!repo.join(PROVENANCE_FILE).exists());
        let report = sb
            .manager
            .clean_up_storage(&options(false, 1), &|_: &Path| false);
        assert!(repo.exists(), "unmarked repository must stay: {report:?}");
        assert!(
            report
                .skipped
                .iter()
                .any(|s| s.reason == CleanupSkipReason::Unprovenanced),
            "{report:?}"
        );
    }

    #[test]
    fn preserves_arbitrary_local_branch_created_after_fetch() {
        let sb = Sandbox::new();
        let wt = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let head = sb.manager.head_sha(&wt).unwrap();
        sb.manager.remove_if_clean(&wt, &head).unwrap();
        let repo = sb.manager.managed_repo_dir("o/r");
        let local = sb.git_stdout(
            &repo,
            &[
                "commit-tree",
                &format!("{head}^{{tree}}"),
                "-p",
                &head,
                "-m",
                "my local work",
            ],
        );
        sb.git_cmd(&repo, &["update-ref", "refs/heads/my-local-work", &local]);
        let report = sb
            .manager
            .clean_up_storage(&options(false, 1), &|_: &Path| false);
        assert!(
            repo.exists(),
            "local branch must preserve the cache: {report:?}"
        );
        assert!(report
            .skipped
            .iter()
            .any(|s| s.reason == CleanupSkipReason::UnexpectedRefs));
    }

    #[test]
    fn guarded_removal_keeps_checkout_when_it_becomes_active() {
        let sb = Sandbox::new();
        let wt = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let head = sb.manager.head_sha(&wt).unwrap();
        let outcome = sb
            .manager
            .remove_if_clean_checked_guarded(&wt, &head, &|| false)
            .unwrap();
        assert_eq!(outcome, RemoveOutcome::Active);
        assert!(wt.path.exists());
        let outcome = sb
            .manager
            .remove_if_clean_checked_guarded(&wt, &head, &|| true)
            .unwrap();
        assert_eq!(outcome, RemoveOutcome::Removed);
        assert!(!wt.path.exists());
    }

    #[test]
    fn active_checkout_added_during_checks_is_preserved() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let sb = Sandbox::new();
        let wt = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let calls = AtomicUsize::new(0);
        let report = sb
            .manager
            .clean_up_storage(&options(true, u64::MAX), &|_: &Path| {
                calls.fetch_add(1, Ordering::SeqCst) >= 2
            });
        assert!(wt.path.exists(), "{report:?}");
        assert!(report
            .skipped
            .iter()
            .any(|s| s.reason == CleanupSkipReason::Active));
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn repository_activated_during_checks_is_preserved() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let sb = Sandbox::new();
        let wt = sb.manager.ensure_worktree(&sb.pr(1), None).unwrap();
        let head = sb.manager.head_sha(&wt).unwrap();
        sb.manager.remove_if_clean(&wt, &head).unwrap();
        let repo = sb.manager.managed_repo_dir("o/r");
        let calls = AtomicUsize::new(0);
        let report = sb
            .manager
            .clean_up_storage(&options(false, 1), &|_: &Path| {
                calls.fetch_add(1, Ordering::SeqCst) >= 1
            });
        assert!(
            repo.exists(),
            "repo activated during checks must stay: {report:?}"
        );
        assert!(report
            .skipped
            .iter()
            .any(|s| s.reason == CleanupSkipReason::Active));
    }

    #[test]
    fn cleanup_deletion_is_serialized_with_worktree_preparation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;

        let sb = Sandbox::new();
        let pr = sb.pr(1);
        let manager = &sb.manager;
        let wt = manager.ensure_worktree(&pr, None).unwrap();
        let (ready, checking) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let (done, prepared) = mpsc::channel();

        std::thread::scope(|scope| {
            let path = &wt.path;
            let cleanup = scope.spawn(move || {
                let checks = AtomicUsize::new(0);
                let paused = std::sync::Mutex::new(paused);
                manager.clean_up_storage(&options(true, u64::MAX), &|candidate| {
                    // Count only this checkout, excluding canonical aliases on macOS.
                    if candidate == path && checks.fetch_add(1, Ordering::SeqCst) == 3 {
                        ready.send(()).unwrap();
                        paused
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(5))
                            .unwrap();
                    }
                    false
                })
            });

            checking.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(wt.path.exists());
            let prep = scope.spawn(move || {
                let result = manager.ensure_worktree(&pr, None);
                done.send(()).unwrap();
                result
            });

            let blocked = prepared.recv_timeout(Duration::from_millis(100));
            resume.send(()).unwrap();
            assert_eq!(blocked, Err(mpsc::RecvTimeoutError::Timeout));

            let report = cleanup.join().unwrap();
            assert_eq!(report.removed_of(CleanupItemKind::Worktree), 1);
            assert!(report.errors.is_empty(), "{report:?}");
            let result = prep.join().unwrap();
            let prepared = result.expect("preparation recreates the cleaned checkout");
            assert!(prepared.path.exists());
            assert_eq!(prepared.path, wt.path);
        });
    }

    #[test]
    fn active_set_matches_owner_repo_case_insensitively_on_macos() {
        let mut active = StorageActive::default();
        active
            .worktrees
            .insert(PathBuf::from("/root/worktrees/Owner/Repo/pr-1"));
        active
            .repos
            .insert(PathBuf::from("/root/repos/Owner/Repo.git"));
        assert!(active.contains(Path::new("/root/worktrees/Owner/Repo/pr-1")));
        #[cfg(target_os = "macos")]
        {
            assert!(active.contains(Path::new("/root/worktrees/owner/repo/pr-1")));
            assert!(active.contains(Path::new("/root/repos/owner/repo.git")));
        }
    }

    #[test]
    fn cleanup_is_noop_outside_managed_root() {
        let sb = Sandbox::new();
        let external = sb.dir.join("external");
        fs::create_dir_all(external.join(".git")).unwrap();
        fs::write(external.join("keep.txt"), "keep").unwrap();
        let report = sb
            .manager
            .clean_up_storage(&options(true, 1), &|_: &Path| false);
        assert!(report.removed.is_empty());
        assert!(external.join("keep.txt").exists());
    }
}
