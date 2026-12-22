//! On-disk checkouts used by Discuss / Fix it / summaries.
//!
//! Every PR gets its own worktree on branch `review-buddy/pr-<N>`, so the user's working
//! copy is never touched. The repo is either the user's mapped clone or a blobless bare
//! clone managed under the app's data dir. Blocking: call from worker threads.

use base64::Engine;

use crate::args;
use crate::git::process::{CommandRunning, ProcessResult, ProcessRunner, ToolLocator};
use crate::github::client::GHTokenProvider;
use crate::models::{Date, PRDetail};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    /// The git dir (bare clone or `.git` of the user's clone) the worktree belongs to.
    pub repo_dir: PathBuf,
    /// Ref holding the PR head as last fetched from GitHub.
    pub remote_head_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CommitInfo {
    pub sha: String,
    pub subject: String,
    pub author: String,
    pub date: Option<Date>,
}

impl CommitInfo {
    pub fn id(&self) -> &str {
        &self.sha
    }
    pub fn short_sha(&self) -> &str {
        match self.sha.char_indices().nth(7) {
            Some((i, _)) => &self.sha[..i],
            None => &self.sha,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeError {
    GitNotFound,
    CannotPush(String),
    NotAGitRepo(String),
    /// A git command failed or couldn't start (message from the process runner).
    Command(String),
    Io(String),
}

impl std::fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorktreeError::GitNotFound => f.write_str("git was not found. Install the Xcode command line tools."),
            WorktreeError::CannotPush(why) => f.write_str(why),
            WorktreeError::NotAGitRepo(p) => write!(f, "{p} is not a git repository."),
            WorktreeError::Command(msg) | WorktreeError::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for WorktreeError {}

impl From<std::io::Error> for WorktreeError {
    fn from(e: std::io::Error) -> Self {
        WorktreeError::Io(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, WorktreeError>;

/// Result of [`WorktreeManager::remove_if_clean_checked`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveOutcome {
    Removed,
    Dirty,
    /// A Git safety check could not confirm the checkout is disposable.
    Unsafe,
    /// Commits in the checkout are not in the fetched PR head.
    LocalCommits,
    /// The checkout became active while it was being checked.
    Active,
}

/// Builds the remote URL for `owner/repo`.
pub type RemoteUrlFn = Box<dyn Fn(&str) -> String + Send + Sync>;

pub struct WorktreeManager {
    root: PathBuf,
    runner: Arc<dyn CommandRunning>,
    git: String,
    /// Remote URL builder, overridable in tests (file remotes).
    remote_url: RemoteUrlFn,
    credential_args: Vec<String>,
    auth: Option<Arc<GHTokenProvider>>,
    /// Serializes worktree/repository preparation with destructive cleanup.
    /// UI code never takes this lock.
    mutation: Mutex<()>,
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn trimmed(r: &ProcessResult) -> String {
    r.stdout_string().trim().to_string()
}

fn concat(a: &[String], b: Vec<String>) -> Vec<String> {
    a.iter().cloned().chain(b).collect()
}

fn valid_repo_slug(repo: &str) -> bool {
    let valid_part = |s: &str| {
        !s.is_empty() && !matches!(s, "." | "..")
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    repo.split_once('/').is_some_and(|(owner, name)| valid_part(owner) && valid_part(name))
}

impl WorktreeManager {
    /// A manager using the real process runner, `git` from the tool locator and GitHub https remotes.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        Self::with_options(root, Arc::new(ProcessRunner::new()), None, None)
    }

    pub fn with_options(
        root: impl Into<PathBuf>,
        runner: Arc<dyn CommandRunning>,
        git_path: Option<String>,
        remote_url: Option<RemoteUrlFn>,
    ) -> Result<Self> {
        let git = git_path.or_else(|| ToolLocator::find("git")).ok_or(WorktreeError::GitNotFound)?;
        let remote_url = remote_url.unwrap_or_else(|| Box::new(|nwo: &str| format!("https://github.com/{nwo}.git")));
        // Authenticate https fetch/push through the GitHub CLI.
        let credential_args = match ToolLocator::find("gh") {
            Some(gh) => args!["-c", "credential.helper=", "-c", format!("credential.helper=!{gh} auth git-credential")],
            None => Vec::new(),
        };
        Ok(WorktreeManager {
            root: root.into(),
            runner,
            git,
            remote_url,
            credential_args,
            auth: None,
            mutation: Mutex::new(()),
        })
    }

    fn mutation_guard(&self) -> MutexGuard<'_, ()> {
        self.mutation.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Runs `work` while holding the preparation/cleanup mutex. Used by cleanup
    /// so its final activity check and deletion are atomic with respect to
    /// `ensure_worktree`, `fetch_pr` and other destructive operations.
    pub(crate) fn with_mutation<T>(&self, work: impl FnOnce() -> T) -> T {
        let _guard = self.mutation_guard();
        work()
    }

    pub fn with_github_auth(mut self, auth: Arc<GHTokenProvider>) -> Self {
        self.auth = Some(auth);
        self
    }

    fn pat(&self) -> Option<String> {
        self.auth.as_ref().and_then(|auth| auth.configured_pat())
    }

    /// Keep the PAT out of command lines, repo config, hooks, trace output and errors.
    fn remote_command(
        &self, repo: &str, operation: &str, args: Vec<String>, pat: Option<&str>,
    ) -> Result<()> {
        let Some(pat) = pat else {
            return self.check(concat(&self.credential_args, args)).map(|_| ());
        };
        if !valid_repo_slug(repo) || (self.remote_url)(repo) != format!("https://github.com/{repo}.git") {
            return Err(WorktreeError::Command("PAT authentication requires a github.com HTTPS repository.".into()));
        }
        let header = format!("http.https://github.com/{repo}.git.extraHeader");
        let prefix = args![
            "-c", "credential.helper=", "-c", "core.hooksPath=/dev/null", "-c", "init.templateDir=",
            "-c", "maintenance.auto=false", "-c", "gc.auto=0",
            "-c", format!("http.https://github.com/{repo}.git.followRedirects=false"),
            "-c", format!("http.https://github.com/{repo}.git.sslVerify=true"),
            "-c", format!("{header}="), format!("--config-env={header}=RB_GIT_AUTH_HEADER")
        ];
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{pat}"));
        let env = [
            ("RB_GIT_AUTH_HEADER".into(), format!("Authorization: Basic {auth}")),
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()), ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_ALLOW_PROTOCOL".into(), "https".into()), ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ].into();
        let result = self.runner.run_isolated(&self.git, &concat(&prefix, args), Some(Path::new("/")), &env);
        if matches!(result, Ok(r) if r.status == 0) {
            Ok(())
        } else {
            Err(WorktreeError::Command(format!(
                "Git could not {operation} {repo} with the saved token. Check its repository access and permissions."
            )))
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of an app-managed worktree for `name_with_owner` / PR number.
    /// Invalid repository slugs yield `None`, never a parent directory.
    pub fn managed_worktree_dir(&self, name_with_owner: &str, number: u64) -> Option<PathBuf> {
        super::storage::managed_worktree_path(&self.root, name_with_owner, number)
    }

    pub(crate) fn run_git_unchecked(&self, args: Vec<String>) -> Result<ProcessResult> {
        self.run(args)
    }

    fn run(&self, args: Vec<String>) -> Result<ProcessResult> {
        self.runner.run(&self.git, &args, None, None, None).map_err(WorktreeError::Command)
    }

    fn check(&self, args: Vec<String>) -> Result<ProcessResult> {
        self.runner.check(&self.git, &args, None, None, None).map_err(WorktreeError::Command)
    }

    // MARK: Repos

    pub fn managed_repo_dir(&self, name_with_owner: &str) -> PathBuf {
        self.root.join("repos").join(format!("{name_with_owner}.git"))
    }

    /// Returns the git dir to use, cloning a managed bare repo if needed.
    pub fn ensure_repo(&self, name_with_owner: &str, local_clone: Option<&Path>) -> Result<PathBuf> {
        self.with_mutation(|| self.ensure_repo_unlocked(name_with_owner, local_clone))
    }

    fn ensure_repo_unlocked(&self, name_with_owner: &str, local_clone: Option<&Path>) -> Result<PathBuf> {
        if let Some(clone) = local_clone {
            let r = self.run(args!["-C", path_str(clone), "rev-parse", "--absolute-git-dir"])?;
            if r.status != 0 {
                return Err(WorktreeError::NotAGitRepo(path_str(clone)));
            }
            return Ok(PathBuf::from(trimmed(&r)));
        }
        if !valid_repo_slug(name_with_owner) {
            return Err(WorktreeError::Command("Expected a GitHub repository name in owner/repo form.".into()));
        }
        let dir = self.managed_repo_dir(name_with_owner);
        if dir.join("HEAD").exists() {
            return Ok(dir);
        }
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let pat = self.pat();
        let mut args = args!["clone", "--bare", "--quiet"];
        if pat.is_none() {
            args.push("--filter=blob:none".into());
        }
        args.extend(args!["--", (self.remote_url)(name_with_owner), path_str(&dir)]);
        self.remote_command(name_with_owner, "clone", args, pat.as_deref())?;
        self.record_repo_provenance(&dir, name_with_owner)
            .map_err(WorktreeError::Command)?;
        Ok(dir)
    }

    fn worktree_path(&self, repo_dir: &Path, pr: &PRDetail, is_managed: bool) -> Result<PathBuf> {
        let r = &pr.pr_ref;
        if is_managed {
            return self
                .managed_worktree_dir(&r.name_with_owner(), r.number)
                .ok_or_else(|| WorktreeError::Command(
                    "Expected a GitHub repository name in owner/repo form.".into(),
                ));
        }
        Ok(repo_dir.join("review-buddy-worktrees").join(format!("pr-{}", r.number)))
    }

    // MARK: Worktrees

    /// Fetches the PR head and base and creates (or updates) its worktree.
    pub fn ensure_worktree(&self, pr: &PRDetail, local_clone: Option<&Path>) -> Result<Worktree> {
        self.with_mutation(|| self.ensure_worktree_unlocked(pr, local_clone))
    }

    fn ensure_worktree_unlocked(&self, pr: &PRDetail, local_clone: Option<&Path>) -> Result<Worktree> {
        let repo_dir = self.ensure_repo_unlocked(&pr.pr_ref.name_with_owner(), local_clone)?;
        let n = pr.pr_ref.number;
        // Not `refs/review-buddy/pr-N`: that would make the branch name `review-buddy/pr-N` ambiguous.
        let head_ref = format!("refs/review-buddy/head-{n}");
        self.fetch_pr_unlocked(&repo_dir, pr)?;
        let path = self.worktree_path(&repo_dir, pr, local_clone.is_none())?;
        let branch = format!("review-buddy/pr-{n}");
        let wt = Worktree {
            path: path.clone(),
            branch: branch.clone(),
            repo_dir: repo_dir.clone(),
            remote_head_ref: head_ref.clone(),
        };
        if path.join(".git").exists() {
            // Fast-forward when there is nothing local to lose.
            if self.local_commits(&wt)?.is_empty() && !self.is_dirty(&wt)? {
                self.run(args!["-C", path_str(&path), "merge", "--ff-only", "--quiet", head_ref])?;
            }
        } else {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let _ = self.run(args!["--git-dir", path_str(&repo_dir), "worktree", "prune"]);
            let repo = path_str(&repo_dir);
            let exists = self.run(args!["--git-dir", &repo, "show-ref", "--verify", "--quiet", format!("refs/heads/{branch}")])?;
            match exists.status {
                0 => {
                    // Auto-cleanup leaves the branch intact. Never reset it on reopening.
                    self.check(args!["--git-dir", &repo, "worktree", "add", "--quiet", path_str(&path), branch])?;
                    if self.local_commits(&wt)?.is_empty() && !self.is_dirty(&wt)? {
                        self.run(args!["-C", path_str(&path), "merge", "--ff-only", "--quiet", head_ref])?;
                    }
                }
                1 => {
                    self.check(args!["--git-dir", &repo, "worktree", "add", "--quiet", "-b", branch, path_str(&path), head_ref])?;
                }
                _ => return Err(WorktreeError::Command(exists.stderr_string())),
            }
        }
        Ok(wt)
    }

    /// The PR's worktree if one already exists; never clones or fetches.
    pub fn ensure_existing_worktree(&self, pr: &PRDetail, local_clone: Option<&Path>) -> Result<Option<Worktree>> {
        self.with_mutation(|| self.ensure_existing_worktree_unlocked(pr, local_clone))
    }

    fn ensure_existing_worktree_unlocked(&self, pr: &PRDetail, local_clone: Option<&Path>) -> Result<Option<Worktree>> {
        let repo_dir = match local_clone {
            Some(_) => self.ensure_repo_unlocked(&pr.pr_ref.name_with_owner(), local_clone)?,
            None => {
                let dir = self.managed_repo_dir(&pr.pr_ref.name_with_owner());
                if !dir.join("HEAD").exists() {
                    return Ok(None);
                }
                dir
            }
        };
        let path = self.worktree_path(&repo_dir, pr, local_clone.is_none())?;
        if !path.join(".git").exists() {
            return Ok(None);
        }
        let n = pr.pr_ref.number;
        Ok(Some(Worktree {
            path,
            branch: format!("review-buddy/pr-{n}"),
            repo_dir,
            remote_head_ref: format!("refs/review-buddy/head-{n}"),
        }))
    }

    /// Fetches the PR head and base. The head comes from the head repository's branch:
    /// GitHub updates `refs/pull/N/head` asynchronously, so right after a push it can still
    /// point at the old commit. Falls back to the pull ref when the branch is gone.
    pub fn fetch_pr(&self, repo_dir: &Path, pr: &PRDetail) -> Result<()> {
        self.with_mutation(|| self.fetch_pr_unlocked(repo_dir, pr))
    }

    fn fetch_pr_unlocked(&self, repo_dir: &Path, pr: &PRDetail) -> Result<()> {
        let n = pr.pr_ref.number;
        let nwo = pr.pr_ref.name_with_owner();
        let pat = self.pat();
        // An older gh-mode clone can lack blobs. Hydrate the requested refs before any
        // checkout so filters and other local commands never need the PAT.
        let partial = pat.is_some() && self.run(args![
            "--git-dir", path_str(repo_dir), "config", "--get-regexp", r"^remote\..*\.promisor$"
        ])?.status == 0;
        let fetch = |repo: &str, refspec: String| {
            let mut args = args!["--git-dir", path_str(repo_dir), "fetch", "--quiet", "--no-tags"];
            if pat.is_some() {
                args.push("--no-recurse-submodules".into());
            }
            if partial {
                args.extend(args!["--refetch", "--no-filter"]);
            }
            args.extend(args!["--", (self.remote_url)(repo), refspec]);
            self.remote_command(repo, "fetch", args, pat.as_deref())
        };
        fetch(&nwo, format!("+refs/heads/{}:refs/review-buddy/base-{n}", pr.base_ref_name))?;
        if let Some(head_repo) = &pr.head_repo_name_with_owner {
            if fetch(head_repo, format!("+refs/heads/{}:refs/review-buddy/head-{n}", pr.head_ref_name)).is_ok() {
                return Ok(());
            }
        }
        fetch(&nwo, format!("+refs/pull/{n}/head:refs/review-buddy/head-{n}"))?;
        Ok(())
    }

    pub fn is_dirty(&self, wt: &Worktree) -> Result<bool> {
        let r = self.check(args!["-C", path_str(&wt.path), "status", "--porcelain", "--untracked-files=all"])?;
        Ok(!r.stdout.is_empty())
    }

    pub fn pending_fix_changes(&self, wt: &Worktree) -> Result<String> {
        let dir = path_str(&wt.path);
        let status = self.check(args!["-C", &dir, "-c", "core.fsmonitor=false", "status", "--porcelain", "--untracked-files=all"])?;
        if status.stdout.is_empty() {
            return Ok(String::new());
        }
        let diff = self.check(args!["-C", &dir, "diff", "--no-ext-diff", "--no-textconv", "--no-color", "HEAD", "--"])?;
        let output = format!("{}\n{}", status.stdout_string(), diff.stdout_string());
        Ok(if output.len() <= 24_000 { output } else {
            let end = output.floor_char_boundary(24_000);
            format!("{}\n… Open the worktree to see all changes.", &output[..end])
        })
    }

    /// Only the app commits. No hooks, signing, or publication can run here.
    pub fn commit_fix(&self, wt: &Worktree, before: &str) -> Result<Option<String>> {
        let dir = path_str(&wt.path);
        let branch = self.check(args!["-C", &dir, "symbolic-ref", "--short", "HEAD"])?;
        if trimmed(&branch) != wt.branch || self.head_sha(wt)? != before {
            return Err(WorktreeError::Command("The worktree changed during Fix it. Review its changes before retrying.".into()));
        }
        if !self.is_dirty(wt)? {
            return Ok(None);
        }
        let git = || args!["-C", &dir, "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "-c", "commit.gpgsign=false"];
        self.check(concat(&git(), args!["add", "-A", "--", "."]))?;
        self.check(concat(&git(), args!["commit", "-m", "Apply local Review Buddy fix"]))?;
        self.head_sha(wt).map(Some)
    }

    pub fn checkout_contains(&self, wt: &Worktree, head: &str) -> Result<bool> {
        let out = self.run(args!["--no-replace-objects", "-C", path_str(&wt.path), "merge-base", "--is-ancestor", head, "HEAD"])?;
        match out.status {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(WorktreeError::Command("Could not verify the pinned PR head in the local checkout.".into())),
        }
    }

    /// Commits on the worktree branch that are not in the PR head on GitHub.
    pub fn local_commits(&self, wt: &Worktree) -> Result<Vec<CommitInfo>> {
        self.commits_between(wt, &wt.remote_head_ref, "HEAD")
    }

    pub fn commits_between(&self, wt: &Worktree, from: &str, to: &str) -> Result<Vec<CommitInfo>> {
        let r = self.check(args![
            "--no-replace-objects",
            "-C",
            path_str(&wt.path),
            "log",
            "--no-show-signature",
            "-z",
            "--format=%H%x00%s%x00%an%x00%aI",
            format!("{from}..{to}"),
            "--"
        ])?;
        Ok(Self::parse_log(&r.stdout_string()))
    }

    /// Commits on the remote PR head that the worktree does not have (PR moved on).
    pub fn remote_ahead(&self, wt: &Worktree) -> Result<usize> {
        let r = self.check(args![
            "-C",
            path_str(&wt.path),
            "rev-list",
            "--count",
            format!("HEAD..{}", wt.remote_head_ref)
        ])?;
        Ok(trimmed(&r).parse().unwrap_or(0))
    }

    pub fn head_sha(&self, wt: &Worktree) -> Result<String> {
        Ok(trimmed(&self.check(args!["-C", path_str(&wt.path), "rev-parse", "HEAD"])?))
    }

    fn parse_log(s: &str) -> Vec<CommitInfo> {
        let fields: Vec<_> = s.split_terminator('\0').collect();
        fields.chunks_exact(4).map(|f| CommitInfo {
            sha: f[0].to_string(),
            subject: f[1].to_string(),
            author: f[2].to_string(),
            date: chrono::DateTime::parse_from_rfc3339(f[3]).ok().map(|d| d.with_timezone(&chrono::Utc)),
        }).collect()
    }

    /// Rebases local fix commits on top of the updated PR head; aborts the rebase on failure.
    pub fn rebase_onto_remote(&self, wt: &Worktree) -> Result<()> {
        let path = path_str(&wt.path);
        if let Err(e) = self.check(args!["-C", path.clone(), "rebase", "--quiet", wt.remote_head_ref.clone()]) {
            let _ = self.run(args!["-C", path, "rebase", "--abort"]);
            return Err(e);
        }
        Ok(())
    }

    /// Pushes only the confirmed SHA, and only as a fast-forward of the expected branch tip.
    pub fn push(&self, wt: &Worktree, pr: &PRDetail, confirmed_sha: &str) -> Result<()> {
        if !pr.can_push_fixes() {
            return Err(WorktreeError::CannotPush("Unknown push destination or missing write access.".into()));
        }
        let valid_oid = |oid: &str| oid.len() == 40 && oid.bytes().all(|b| b.is_ascii_hexdigit());
        if !valid_oid(confirmed_sha) || !valid_oid(&pr.head_oid) || confirmed_sha == pr.head_oid {
            return Err(WorktreeError::CannotPush("No valid local commit to push.".into()));
        }
        let repo = pr.head_repo_name_with_owner.as_deref().unwrap();
        let target = (self.remote_url)(repo);
        let branch = format!("refs/heads/{}", pr.head_ref_name);
        let path = path_str(&wt.path);
        self.check(args!["check-ref-format", &branch])?;
        let rewrites = self.run(args!["-C", &path, "config", "--null", "--get-regexp",
            r"^url\..*\.(insteadof|pushinsteadof)$"])?;
        // Git emits each match as key, newline, value, NUL. A matching prefix
        // means Git may replace our explicit destination at transport time.
        let matches_url = rewrites.stdout.split(|&b| b == 0).any(|entry| {
            entry.iter().position(|&b| b == b'\n')
                .is_some_and(|i| target.as_bytes().starts_with(&entry[i + 1..]))
        });
        if matches_url || !matches!(rewrites.status, 0 | 1) {
            return Err(WorktreeError::CannotPush("Git rewrites the confirmed push URL. Check your Git URL settings.".into()));
        }
        if self.check(args!["--no-replace-objects", "-C", &path, "merge-base", "--is-ancestor", &pr.head_oid, confirmed_sha]).is_err() {
            return Err(WorktreeError::CannotPush("The confirmed commits are not a fast-forward of the PR branch. Fetch and rebase first.".into()));
        }
        if self.head_sha(wt)? != confirmed_sha {
            return Err(WorktreeError::CannotPush("Local HEAD changed. Review the commits again before pushing.".into()));
        }
        // The ancestry check prohibits rewriting history. The lease also prohibits
        // updating a branch that changed or disappeared after GitHub's last response.
        let pat = self.pat();
        let mut args = args!["--no-replace-objects", "-C", &path, "-c", "http.followRedirects=false", "push",
            "--quiet", "--no-follow-tags", "--recurse-submodules=no", format!("--force-with-lease={branch}:{}", pr.head_oid)];
        if pat.is_some() {
            args.push("--no-verify".into());
        }
        args.extend(args!["--", target, format!("{confirmed_sha}:{branch}")]);
        self.remote_command(repo, "push to", args, pat.as_deref())?;
        // A failed local cache write must not turn a successful push into a retry.
        let _ = self.run(args!["-C", path, "update-ref", wt.remote_head_ref.clone(), confirmed_sha]);
        Ok(())
    }

    /// Delete only a disposable checkout. A failed check is never permission to remove it.
    pub fn remove_if_clean(&self, wt: &Worktree, pr_head: &str) -> Result<()> {
        self.with_mutation(|| self.remove_if_clean_checked_unlocked(wt, pr_head))
            .map(|_| ())
    }

    /// Like [`remove_if_clean`](Self::remove_if_clean), but reports why a checkout was kept.
    pub fn remove_if_clean_checked(&self, wt: &Worktree, pr_head: &str) -> Result<RemoveOutcome> {
        self.with_mutation(|| self.remove_if_clean_checked_unlocked(wt, pr_head))
    }

    fn remove_if_clean_checked_unlocked(&self, wt: &Worktree, pr_head: &str) -> Result<RemoveOutcome> {
        self.remove_if_clean_checked_guarded_unlocked(wt, pr_head, &|| true)
    }

    /// Runs the same checks, then asks `still_allowed` once more immediately before
    /// `git worktree remove`. Returning `false` keeps the checkout (`RemoveOutcome::Active`).
    pub fn remove_if_clean_checked_guarded(
        &self,
        wt: &Worktree,
        pr_head: &str,
        still_allowed: &dyn Fn() -> bool,
    ) -> Result<RemoveOutcome> {
        self.with_mutation(|| self.remove_if_clean_checked_guarded_unlocked(wt, pr_head, still_allowed))
    }

    pub(crate) fn remove_if_clean_checked_guarded_unlocked(
        &self,
        wt: &Worktree,
        pr_head: &str,
        still_allowed: &dyn Fn() -> bool,
    ) -> Result<RemoveOutcome> {
        let path = path_str(&wt.path);
        let status = self.check(args![
            "-C", &path, "-c", "core.fsmonitor=false", "status", "--porcelain=v1",
            "--untracked-files=all", "--ignored=matching", "--ignore-submodules=none"
        ])?;
        if !status.stdout.is_empty() {
            return Ok(RemoveOutcome::Dirty);
        }
        if !status.stderr.is_empty() {
            return Ok(RemoveOutcome::Unsafe);
        }
        let index = self.check(args!["-C", &path, "ls-files", "-v", "-z"])?;
        // Git status can hide edits to paths marked skip-worktree or assume-unchanged.
        if !index.stderr.is_empty() || index.stdout.split(|&b| b == 0).filter_map(|e| e.first())
            .any(|b| *b == b'S' || b.is_ascii_lowercase())
        {
            return Ok(RemoveOutcome::Unsafe);
        }
        let head = self.head_sha(wt)?;
        let ancestor = self.run(args!["--no-replace-objects", "-C", &path, "merge-base", "--is-ancestor", &head, pr_head])?;
        if ancestor.status == 1 {
            return Ok(RemoveOutcome::LocalCommits);
        }
        if ancestor.status != 0 {
            return Err(WorktreeError::Command(ancestor.stderr_string()));
        }
        if !still_allowed() {
            return Ok(RemoveOutcome::Active);
        }
        self.check(args!["-c", "core.fsmonitor=false", "-c", "status.showUntrackedFiles=all",
            "--git-dir", path_str(&wt.repo_dir), "worktree", "remove", &path])?;
        Ok(RemoveOutcome::Removed)
    }

    // MARK: Content

    /// Three-dot diff (merge-base), the same thing GitHub shows. No size limits.
    pub fn diff(&self, repo_dir: &Path, base: &str, head: &str) -> Result<Vec<u8>> {
        Ok(self
            .check(args![
                "--no-replace-objects",
                "--git-dir",
                path_str(repo_dir),
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "-U3",
                "-M",
                format!("{base}...{head}")
            ])?
            .stdout)
    }

    /// Diff between two commits for one path, used to remap anchors.
    pub fn diff_path(&self, repo_dir: &Path, from: &str, to: &str, path: &str) -> Result<Vec<u8>> {
        Ok(self
            .check(args![
                "--no-replace-objects",
                "--git-dir",
                path_str(repo_dir),
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "-U0",
                from,
                to,
                "--",
                path
            ])?
            .stdout)
    }

    pub fn merge_base(&self, repo_dir: &Path, base: &str, head: &str) -> Result<String> {
        Ok(trimmed(&self.check(args!["--no-replace-objects", "--git-dir", path_str(repo_dir), "merge-base", base, head])?))
    }

    pub fn file_contents(&self, repo_dir: &Path, sha: &str, path: &str) -> Result<Vec<u8>> {
        Ok(self.check(args![
            "--no-replace-objects", "--git-dir", path_str(repo_dir), "cat-file", "blob", format!("{sha}:{path}")
        ])?.stdout)
    }

    pub fn commit_diff(&self, wt: &Worktree, sha: &str) -> Result<Vec<u8>> {
        Ok(self.check(args!["--no-replace-objects", "-C", path_str(&wt.path), "show", "--format=", "--no-color", "--no-ext-diff",
            "--no-textconv", "--first-parent", "-m", sha, "--"])?.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PRRef;
    use std::collections::HashMap;

    #[test]
    fn pat_network_commands_are_scoped_and_fork_fetch_can_fall_back() {
        #[derive(Default)]
        struct RemoteMock(std::sync::Mutex<Vec<String>>);

        impl CommandRunning for RemoteMock {
            fn run(
                &self, _: &str, args: &[String], _: Option<&Path>,
                env: Option<&HashMap<String, String>>, _: Option<&[u8]>,
            ) -> std::result::Result<ProcessResult, String> {
                assert!(env.is_none(), "local Git must not receive the PAT");
                assert!(!args.iter().any(|arg| arg.contains("mock-secret")));
                let status = i32::from(args.iter().any(|arg| arg == "config"));
                let stdout = if args.iter().any(|arg| arg == "rev-parse") { "2".repeat(40).into_bytes() } else { vec![] };
                Ok(ProcessResult { status, stdout, ..Default::default() })
            }

            fn run_isolated(
                &self, _: &str, args: &[String], _: Option<&Path>, env: &HashMap<String, String>,
            ) -> std::result::Result<ProcessResult, String> {
                let url = args.iter().find(|arg| arg.starts_with("https://")).unwrap();
                let encoded = base64::engine::general_purpose::STANDARD.encode("x-access-token:mock-secret");
                assert_eq!(env["RB_GIT_AUTH_HEADER"], format!("Authorization: Basic {encoded}"));
                assert!(args.contains(&format!("--config-env=http.{url}.extraHeader=RB_GIT_AUTH_HEADER")));
                assert!(args.contains(&format!("http.{url}.followRedirects=false")));
                assert!(args.contains(&"core.hooksPath=/dev/null".into()));
                assert_eq!(env["GIT_ALLOW_PROTOCOL"], "https");
                assert!(!args.iter().any(|arg| arg.contains(&encoded) || arg.contains("mock-secret")));
                self.0.lock().unwrap().push(args.join(" "));
                if url.contains("fork") && args.contains(&"fetch".into()) {
                    return Ok(ProcessResult { status: 1, stderr: encoded.into_bytes(), ..Default::default() });
                }
                Ok(ProcessResult::default())
            }
        }

        let sb = GitSandbox::new();
        let remote = Arc::new(RemoteMock::default());
        let auth = Arc::new(GHTokenProvider::with_sources(
            remote.clone(), Box::new(|| None), Box::new(|| Some("mock-secret".into())),
        ));
        let m = WorktreeManager::with_options(sb.dir.join("mock"), remote.clone(), Some(sb.git_path.clone()), None)
            .unwrap().with_github_auth(auth);
        let mut pr = sb.pr(&"1".repeat(40), true);
        pr.head_repo_name_with_owner = Some("contributor/fork".into());
        pr.viewer_can_push_head = true;
        let repo = m.ensure_repo("o/r", None).unwrap();
        m.fetch_pr(&repo, &pr).unwrap();
        m.push(&Worktree {
            path: sb.dir.clone(), repo_dir: repo, branch: "pr".into(), remote_head_ref: "refs/pr".into(),
        }, &pr, &"2".repeat(40)).unwrap();
        assert!(m.ensure_repo("attacker.example/o/r", None).is_err());
        let calls = remote.0.lock().unwrap();
        assert_eq!(calls.len(), 5);
        assert!(calls[0].contains("clone --bare --quiet -- https://github.com/o/r.git"));
        assert!(calls[1].contains("https://github.com/o/r.git +refs/heads/main:"));
        assert!(calls[2].contains("https://github.com/contributor/fork.git +refs/heads/feature:"));
        assert!(calls[3].contains("https://github.com/o/r.git +refs/pull/1/head:"));
        assert!(calls[4].contains(&format!("https://github.com/contributor/fork.git {}:refs/heads/feature", "2".repeat(40))));
        assert!(calls[4].contains(&format!("--force-with-lease=refs/heads/feature:{}", "1".repeat(40))));
    }

    /// Isolates git from the user's global config (signing, hooks, identity).
    struct EnvRunner {
        env: HashMap<String, String>,
    }

    impl CommandRunning for EnvRunner {
        fn run(
            &self,
            executable: &str,
            args: &[String],
            cwd: Option<&Path>,
            env: Option<&HashMap<String, String>>,
            stdin: Option<&[u8]>,
        ) -> std::result::Result<ProcessResult, String> {
            let mut merged = self.env.clone();
            if let Some(extra) = env {
                merged.extend(extra.clone());
            }
            ProcessRunner.run(executable, args, cwd, Some(&merged), stdin)
        }
    }

    fn sandbox_env() -> HashMap<String, String> {
        [
            ("GIT_AUTHOR_NAME", "Test"),
            ("GIT_AUTHOR_EMAIL", "t@example.com"),
            ("GIT_COMMITTER_NAME", "Test"),
            ("GIT_COMMITTER_EMAIL", "t@example.com"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    /// Real-git sandbox: an origin repo with `main`, a `feature` branch and `refs/pull/1/head`.
    struct GitSandbox {
        dir: PathBuf,
        origin: PathBuf,
        git_path: String,
        env: HashMap<String, String>,
    }

    impl GitSandbox {
        fn new() -> Self {
            // Canonical so paths compare equal to what git reports (/var → /private/var on macOS).
            let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
            let dir = tmp.join(format!("rb-git-{}", uuid::Uuid::new_v4()));
            let origin = dir.join("origin");
            std::fs::create_dir_all(&origin).unwrap();
            let sb = GitSandbox { dir, origin, git_path: ToolLocator::find("git").expect("git"), env: sandbox_env() };
            let o = sb.origin.clone();
            sb.git(&o, &["init", "-q", "-b", "main"]);
            sb.git(&o, &["config", "receive.denyCurrentBranch", "updateInstead"]);
            sb.write(&o, "a.txt", "one\ntwo\nthree\n");
            sb.git(&o, &["add", "."]);
            sb.git(&o, &["commit", "-q", "-m", "base"]);
            sb.git(&o, &["checkout", "-q", "-b", "feature"]);
            sb.write(&o, "a.txt", "one\nTWO\nthree\n");
            sb.write(&o, "b.txt", "new file\n");
            sb.git(&o, &["add", "."]);
            sb.git(&o, &["commit", "-q", "-m", "feature work"]);
            sb.git(&o, &["update-ref", "refs/pull/1/head", "HEAD"]);
            sb.git(&o, &["checkout", "-q", "main"]);
            sb
        }

        fn git(&self, cwd: &Path, a: &[&str]) -> String {
            let mut full = args!["-C", path_str(cwd)];
            full.extend(a.iter().map(|s| s.to_string()));
            let r = ProcessRunner.check(&self.git_path, &full, None, Some(&self.env), None).unwrap();
            trimmed(&r)
        }

        fn write(&self, cwd: &Path, name: &str, text: &str) {
            std::fs::write(cwd.join(name), text).unwrap();
        }

        fn manager(&self) -> WorktreeManager {
            let o = path_str(&self.origin);
            WorktreeManager::with_options(
                self.dir.join("support"),
                Arc::new(EnvRunner { env: self.env.clone() }),
                Some(self.git_path.clone()),
                Some(Box::new(move |_: &str| o.clone())),
            )
            .unwrap()
        }

        fn pr(&self, head: &str, can_push: bool) -> PRDetail {
            let mut pr = PRDetail::new(PRRef::new("o", "r", 1), "PR", "T", "main", "feature", "", head);
            pr.author = "alice".into();
            pr.head_repo_name_with_owner = Some("o/r".into());
            pr.viewer_login = "me".into();
            pr.viewer_can_push = can_push;
            pr
        }
    }

    impl Drop for GitSandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn text(b: Vec<u8>) -> String {
        String::from_utf8(b).unwrap()
    }

    /// Paths of the files in a `git diff` (from the `diff --git a/x b/x` headers).
    fn diff_paths(diff: &str) -> Vec<String> {
        let mut v: Vec<String> = diff
            .lines()
            .filter_map(|l| l.strip_prefix("diff --git a/"))
            .filter_map(|l| l.split(" b/").next().map(str::to_string))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn managed_clone_and_worktree() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let repo = m.ensure_repo("o/r", None).unwrap();
        assert_eq!(repo, m.managed_repo_dir("o/r"));
        assert!(repo.join("HEAD").exists());
        // Idempotent.
        assert_eq!(m.ensure_repo("o/r", None).unwrap(), repo);

        let head = sb.git(&sb.origin, &["rev-parse", "refs/pull/1/head"]);
        let wt = m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
        assert_eq!(wt.branch, "review-buddy/pr-1");
        assert!(wt.path.ends_with("worktrees/o/r/pr-1"));
        assert_eq!(m.head_sha(&wt).unwrap(), head);
        assert_eq!(sb.git(&wt.path, &["rev-parse", "--abbrev-ref", "HEAD"]), "review-buddy/pr-1");
        assert_eq!(std::fs::read_to_string(wt.path.join("b.txt")).unwrap(), "new file\n");
        assert!(m.local_commits(&wt).unwrap().is_empty());
        assert!(!m.is_dirty(&wt).unwrap());

        // Diff base...head, same as GitHub.
        let diff = text(m.diff(&repo, "refs/review-buddy/base-1", "refs/review-buddy/head-1").unwrap());
        assert_eq!(diff_paths(&diff), vec!["a.txt", "b.txt"]);
        assert!(diff.contains("new file mode"), "{diff}");

        let content = m.file_contents(&repo, &head, "a.txt").unwrap();
        assert_eq!(text(content), "one\nTWO\nthree\n");

        let base = sb.git(&sb.origin, &["rev-parse", "main"]);
        let file_diff = text(m.diff_path(&repo, &base, &head, "a.txt").unwrap());
        assert_eq!(diff_paths(&file_diff), vec!["a.txt"]);
        assert!(file_diff.contains("@@ -2 +2 @@") && file_diff.contains("\n-two\n+TWO\n"), "{file_diff}");

        m.remove_if_clean(&wt, &head).unwrap();
        assert!(!wt.path.exists());
    }

    #[test]
    fn app_commits_a_fix_locally_without_running_hooks() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let head = sb.git(&sb.origin, &["rev-parse", "feature"]);
        let wt = m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
        assert!(m.checkout_contains(&wt, &head).unwrap());
        assert_eq!(m.commit_fix(&wt, &head).unwrap(), None);
        let hook_dir = sb.dir.join("hooks");
        std::fs::create_dir(&hook_dir).unwrap();
        let hook = hook_dir.join("pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nexit 9\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
        sb.git(&wt.path, &["config", "core.hooksPath", hook_dir.to_str().unwrap()]);
        sb.write(&wt.path, "a.txt", "modified by a fix\n");
        assert!(m.pending_fix_changes(&wt).unwrap().contains("+modified by a fix"));
        let commit = m.commit_fix(&wt, &head).unwrap().unwrap();
        assert_eq!(m.head_sha(&wt).unwrap(), commit);
        assert!(m.pending_fix_changes(&wt).unwrap().is_empty());
        assert_eq!(sb.git(&sb.origin, &["rev-parse", "feature"]), head);
        assert!(m.commit_fix(&wt, &head).is_err());
    }

    #[test]
    fn cleanup_preserves_worktrees_with_local_data() {
        for case in ["unstaged", "staged", "untracked", "ignored", "assume-unchanged", "commit", "missing-head"] {
            let sb = GitSandbox::new();
            let m = sb.manager();
            let head = sb.git(&sb.origin, &["rev-parse", "feature"]);
            let wt = m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
            let file = match case {
                "untracked" => "draft.txt",
                "ignored" => {
                    sb.write(&wt.repo_dir, "info/exclude", "draft.txt\n");
                    "draft.txt"
                }
                "assume-unchanged" => {
                    sb.git(&wt.path, &["update-index", "--assume-unchanged", "a.txt"]);
                    "a.txt"
                }
                _ => "a.txt",
            };
            if case != "missing-head" {
                sb.write(&wt.path, file, "keep this\n");
            }
            match case {
                "staged" => { sb.git(&wt.path, &["add", file]); }
                "commit" => {
                    sb.git(&wt.path, &["commit", "-qam", "local fix"]);
                    sb.git(&wt.path, &["update-ref", &wt.remote_head_ref, "HEAD"]);
                }
                _ => {}
            }
            let before = m.head_sha(&wt).unwrap();
            let pr_head = if case == "missing-head" { "unknown-head" } else { &head };
            assert_eq!(m.remove_if_clean(&wt, pr_head).is_err(), case == "missing-head", "{case}");
            assert_eq!(m.head_sha(&wt).unwrap(), before, "{case}");
            if case != "missing-head" {
                assert_eq!(std::fs::read_to_string(wt.path.join(file)).unwrap(), "keep this\n", "{case}");
            }
        }
    }

    #[test]
    fn reopening_a_cleaned_worktree_does_not_reset_its_branch() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let head = sb.git(&sb.origin, &["rev-parse", "feature"]);
        let pr = sb.pr(&head, true);
        let wt = m.ensure_worktree(&pr, None).unwrap();
        m.remove_if_clean(&wt, &head).unwrap();
        assert!(!wt.path.exists());

        let local = sb.git(&wt.repo_dir, &["commit-tree", &format!("{head}^{{tree}}"), "-p", &head, "-m", "unpublished"]);
        sb.git(&wt.repo_dir, &["update-ref", &format!("refs/heads/{}", wt.branch), &local]);
        let wt = m.ensure_worktree(&pr, None).unwrap();
        assert_eq!(m.head_sha(&wt).unwrap(), local);
    }

    #[test]
    #[cfg(unix)]
    fn pinned_blobs_read_symlink_text_on_both_sides() {
        use std::os::unix::fs::symlink;

        let sb = GitSandbox::new();
        let secret = sb.dir.join("local-file");
        std::fs::write(&secret, "must not be read").unwrap();
        let m = sb.manager();

        symlink("old-target", sb.origin.join("link")).unwrap();
        sb.git(&sb.origin, &["add", "link"]);
        sb.git(&sb.origin, &["commit", "-qm", "base link"]);
        let common = sb.git(&sb.origin, &["rev-parse", "HEAD"]);
        sb.git(&sb.origin, &["checkout", "-qB", "feature", &common]);
        std::fs::remove_file(sb.origin.join("link")).unwrap();
        symlink(&secret, sb.origin.join("link")).unwrap();
        sb.git(&sb.origin, &["commit", "-qam", "change link"]);
        let head = sb.git(&sb.origin, &["rev-parse", "HEAD"]);
        sb.git(&sb.origin, &["checkout", "-q", "main"]);
        sb.git(&sb.origin, &["rm", "-q", "link"]);
        sb.git(&sb.origin, &["commit", "-qm", "advance base"]);
        let base = sb.git(&sb.origin, &["rev-parse", "HEAD"]);

        let wt = m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
        assert_eq!(std::fs::read_to_string(wt.path.join("link")).unwrap(), "must not be read");
        let left = m.merge_base(&wt.repo_dir, &base, &head).unwrap();
        assert_eq!(left, common);
        assert_eq!(m.file_contents(&wt.repo_dir, &left, "link").unwrap(), b"old-target");
        assert_eq!(m.file_contents(&wt.repo_dir, &head, "link").unwrap(), path_str(&secret).as_bytes());
    }

    #[test]
    fn ensure_existing_worktree_never_clones() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let head = sb.git(&sb.origin, &["rev-parse", "refs/pull/1/head"]);
        // Nothing on disk yet: None, and no clone was made.
        assert_eq!(m.ensure_existing_worktree(&sb.pr(&head, true), None).unwrap(), None);
        assert!(!m.managed_repo_dir("o/r").exists());
        let wt = m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
        assert_eq!(m.ensure_existing_worktree(&sb.pr(&head, true), None).unwrap(), Some(wt.clone()));
        m.remove_if_clean(&wt, &head).unwrap();
        assert_eq!(m.ensure_existing_worktree(&sb.pr(&head, true), None).unwrap(), None);
    }

    #[test]
    fn local_clone_worktree_lives_inside_git_dir() {
        let sb = GitSandbox::new();
        let clone = sb.dir.join("clone");
        sb.git(&sb.dir, &["clone", "-q", &path_str(&sb.origin), &path_str(&clone)]);
        let m = sb.manager();
        let repo = m.ensure_repo("o/r", Some(&clone)).unwrap();
        assert_eq!(std::fs::canonicalize(&repo).unwrap(), std::fs::canonicalize(clone.join(".git")).unwrap());
        let head = sb.git(&sb.origin, &["rev-parse", "refs/pull/1/head"]);
        let wt = m.ensure_worktree(&sb.pr(&head, true), Some(&clone)).unwrap();
        assert!(path_str(&wt.path).contains(".git/review-buddy-worktrees/pr-1"));
        assert_eq!(m.head_sha(&wt).unwrap(), head);
        // User's working copy untouched.
        assert_eq!(sb.git(&clone, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        // An existing local-clone worktree is found without fetching.
        assert_eq!(m.ensure_existing_worktree(&sb.pr(&head, true), Some(&clone)).unwrap(), Some(wt));
    }

    #[test]
    fn not_a_repo() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let bogus = sb.dir.join("nothing");
        std::fs::create_dir_all(&bogus).unwrap();
        assert_eq!(m.ensure_repo("o/r", Some(&bogus)), Err(WorktreeError::NotAGitRepo(path_str(&bogus))));
        assert_eq!(WorktreeError::NotAGitRepo("/x".into()).to_string(), "/x is not a git repository.");
    }

    #[test]
    fn local_commits_remote_ahead_fast_forward_and_rebase() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let o = sb.origin.clone();
        let mut head = sb.git(&o, &["rev-parse", "refs/pull/1/head"]);
        let wt = m.ensure_worktree(&sb.pr(&head, true), None).unwrap();

        // PR moves on remotely; no local commits → re-ensure fast-forwards.
        sb.git(&o, &["checkout", "-q", "feature"]);
        sb.write(&o, "c.txt", "c\n");
        sb.git(&o, &["add", "."]);
        sb.git(&o, &["commit", "-q", "-m", "remote 2"]);
        head = sb.git(&o, &["rev-parse", "HEAD"]);
        sb.git(&o, &["update-ref", "refs/pull/1/head", &head]);
        m.fetch_pr(&wt.repo_dir, &sb.pr(&head, true)).unwrap();
        assert_eq!(m.remote_ahead(&wt).unwrap(), 1);
        m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
        assert_eq!(m.head_sha(&wt).unwrap(), head);
        assert_eq!(m.remote_ahead(&wt).unwrap(), 0);

        // Local fix commit.
        sb.write(&wt.path, "fix.txt", "fixed\n");
        assert!(m.is_dirty(&wt).unwrap());
        sb.git(&wt.path, &["add", "."]);
        sb.git(&wt.path, &["commit", "-q", "-m", "Fix the thing"]);
        let local = m.local_commits(&wt).unwrap();
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].subject, "Fix the thing");
        assert_eq!(local[0].author, "Test");
        assert!(local[0].date.is_some());
        assert_eq!(local[0].short_sha().len(), 7);
        let show = text(m.commit_diff(&wt, &local[0].sha).unwrap());
        assert_eq!(diff_paths(&show), vec!["fix.txt"]);

        // Remote moves again; re-ensure must NOT fast-forward over local work.
        sb.write(&o, "d.txt", "d\n");
        sb.git(&o, &["add", "."]);
        sb.git(&o, &["commit", "-q", "-m", "remote 3"]);
        head = sb.git(&o, &["rev-parse", "HEAD"]);
        sb.git(&o, &["update-ref", "refs/pull/1/head", &head]);
        sb.git(&o, &["checkout", "-q", "main"]);
        m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
        assert_eq!(m.remote_ahead(&wt).unwrap(), 1);
        assert_eq!(m.local_commits(&wt).unwrap().len(), 1);

        m.rebase_onto_remote(&wt).unwrap();
        assert_eq!(m.remote_ahead(&wt).unwrap(), 0);
        let after = m.local_commits(&wt).unwrap();
        assert!(after.len() == 1 && after[0].subject == "Fix the thing");
        assert!(wt.path.join("d.txt").exists());
    }

    #[test]
    fn refetch_after_push_sees_pushed_head_even_if_pull_ref_lags() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let head = sb.git(&sb.origin, &["rev-parse", "refs/pull/1/head"]);
        let pr = sb.pr(&head, true);
        let wt = m.ensure_worktree(&pr, None).unwrap();
        sb.write(&wt.path, "fix.txt", "fixed\n");
        sb.git(&wt.path, &["add", "."]);
        sb.git(&wt.path, &["commit", "-q", "-m", "Fix"]);
        m.push(&wt, &pr, &m.head_sha(&wt).unwrap()).unwrap();
        // GitHub hasn't moved refs/pull/1/head yet; the branch has the new commit.
        assert_eq!(sb.git(&sb.origin, &["rev-parse", "refs/pull/1/head"]), head);
        m.fetch_pr(&wt.repo_dir, &pr).unwrap();
        assert!(m.local_commits(&wt).unwrap().is_empty());
        assert_eq!(m.remote_ahead(&wt).unwrap(), 0);
    }

    #[test]
    fn fetch_falls_back_to_pull_ref_when_branch_is_gone() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let head = sb.git(&sb.origin, &["rev-parse", "refs/pull/1/head"]);
        sb.git(&sb.origin, &["branch", "-D", "feature"]);
        let wt = m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
        assert_eq!(m.head_sha(&wt).unwrap(), head);
    }

    #[test]
    fn push_updates_branch_and_remote_ref() {
        let sb = GitSandbox::new();
        let m = sb.manager();
        let head = sb.git(&sb.origin, &["rev-parse", "refs/pull/1/head"]);
        let wt = m.ensure_worktree(&sb.pr(&head, true), None).unwrap();
        sb.write(&wt.path, "fix.txt", "fixed\n");
        sb.git(&wt.path, &["add", "."]);
        sb.git(&wt.path, &["commit", "-q", "-m", "fix"]);
        let local = m.head_sha(&wt).unwrap();

        let err = m.push(&wt, &sb.pr(&head, false), &local).unwrap_err();
        assert_eq!(err, WorktreeError::CannotPush("Unknown push destination or missing write access.".into()));
        assert_eq!(sb.git(&sb.origin, &["rev-parse", "feature"]), head);

        m.push(&wt, &sb.pr(&head, true), &local).unwrap();
        assert_eq!(sb.git(&sb.origin, &["rev-parse", "feature"]), local);
        assert!(m.local_commits(&wt).unwrap().is_empty());
    }

    #[test]
    fn push_to_fork_refuses_unconfirmed_commits_and_a_missing_branch() {
        let sb = GitSandbox::new();
        let fork = sb.dir.join("fork.git");
        sb.git(&sb.dir, &["clone", "-q", "--bare", &path_str(&sb.origin), &path_str(&fork)]);
        let base_repo = path_str(&sb.origin);
        let fork_repo = path_str(&fork);
        let m = WorktreeManager::with_options(
            sb.dir.join("managed"),
            Arc::new(EnvRunner { env: sb.env.clone() }),
            Some(sb.git_path.clone()),
            Some(Box::new(move |name| match name {
                "o/r" => base_repo.clone(),
                "alice/fork" => fork_repo.clone(),
                _ => panic!("unexpected push repository"),
            })),
        ).unwrap();
        let head = sb.git(&fork, &["rev-parse", "feature"]);
        let mut pr = sb.pr(&head, false);
        pr.viewer_login = "alice".into();
        pr.head_repo_name_with_owner = Some("alice/fork".into());
        pr.viewer_can_push_head = true;
        let wt = m.ensure_worktree(&pr, None).unwrap();

        sb.write(&wt.path, "fix.txt", "first fix\n");
        sb.git(&wt.path, &["add", "."]);
        sb.git(&wt.path, &["commit", "-q", "-m", "First fix"]);
        let first = m.head_sha(&wt).unwrap();
        assert!(text(m.commit_diff(&wt, &first).unwrap()).contains("+first fix"));
        sb.write(&wt.path, "fix.txt", "second fix\n");
        sb.git(&wt.path, &["add", "."]);
        sb.git(&wt.path, &["commit", "-q", "-m", "Second fix"]);
        let second = m.head_sha(&wt).unwrap();
        assert!(text(m.commit_diff(&wt, &second).unwrap()).contains("+second fix"));
        assert!(m.push(&wt, &pr, &first).unwrap_err().to_string().contains("Local HEAD changed"));
        assert_eq!(sb.git(&fork, &["rev-parse", "feature"]), head);

        sb.git(&fork, &["branch", "-D", "feature"]);
        assert!(m.push(&wt, &pr, &second).is_err());
        assert!(sb.git(&fork, &["branch", "--list", "feature"]).is_empty());
        sb.git(&fork, &["branch", "feature", &head]);

        let mut unknown = pr.clone();
        unknown.head_repo_name_with_owner = None;
        assert!(m.push(&wt, &unknown, &second).is_err());
        let rewrite = format!("url.{}.insteadOf", path_str(&sb.origin));
        sb.git(&wt.path, &["config", &rewrite, &path_str(&fork)]);
        assert!(m.push(&wt, &pr, &second).unwrap_err().to_string().contains("rewrites"));
        sb.git(&wt.path, &["config", "--unset", &rewrite]);
        m.push(&wt, &pr, &second).unwrap();
        assert_eq!(sb.git(&fork, &["rev-parse", "feature"]), second);
        assert_eq!(sb.git(&sb.origin, &["rev-parse", "feature"]), head);
    }

    #[test]
    fn refusal_messages() {
        let mut pr = PRDetail::new(PRRef::new("o", "r", 1), "", "", "main", "f", "", "");
        pr.author = "a".into();
        pr.head_repo_name_with_owner = Some("x/r".into());
        assert!(!pr.can_push_fixes());
        pr.head_repo_name_with_owner = Some("o/r".into());
        assert!(!pr.can_push_fixes());
    }

    #[test]
    fn parse_log() {
        let s = "abc1234567\0Subject here\0Ann\x002026-01-02T03:04:05Z\0d\0s\0a\x002026-01-02T05:04:05+02:00\0";
        let c = WorktreeManager::parse_log(s);
        assert_eq!(c.len(), 2);
        assert!(c[0].sha == "abc1234567" && c[0].subject == "Subject here" && c[0].author == "Ann");
        assert_eq!(c[0].date, c[1].date);
        assert!(c[0].date.is_some());
        assert_eq!(c[0].short_sha(), "abc1234");
        assert_eq!(c[1].short_sha(), "d");
    }
}
