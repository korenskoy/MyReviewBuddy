//! State and actions for one open pull request.
//!
//! Async flows from the Swift app become: do the blocking part on a worker thread
//! (`Env` carries everything a worker needs), then post a job that applies the result
//! to this store on the UI thread. A load generation guards against stale results.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use review_buddy_core::ai::{self, Cancellation, Failure, ProfileChoice, RunStamp, SessionOutput};
use review_buddy_core::diff::layout::{
    DiffLayout, DiffLayoutOptions, DiffViewMode, InlineBlockKind, InlineBlockRef, RowKind,
};
use review_buddy_core::diff::parser::UnifiedDiffParser;
use review_buddy_core::diff::split::{SplitAligner, SplitPair};
use review_buddy_core::git::worktree::{CommitInfo, Worktree};
use review_buddy_core::github::client::{GitHubAPI, GitHubError, MergeResult};
use review_buddy_core::highlight::lexer::{DiffHighlighter, SyntaxToken};
use review_buddy_core::persistence::{CachedAiResult, PendingReview, PRLocalState, ReviewDraft};
pub use review_buddy_core::persistence::ReviewDraftKind as ComposerKind;
use review_buddy_core::review::keybindings::ReviewAction;
use review_buddy_core::support::perf::Perf;
use review_buddy_core::*;

use crate::discuss::DiscussController;
use crate::file_tree::FileTreeBuilder;
use crate::rt::{job, Job, Spawner};
use crate::services::{Services, WorktreeProviding};

#[path = "pr_store_owners.rs"]
mod owners;
pub use owners::{OwnerFilter, OwnerLookup};

// MARK: - Small types

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffSelection {
    pub file: usize,
    pub path: String,
    pub side: DiffSide,
    /// Line where the drag started; `end` follows the mouse.
    pub start: i64,
    pub end: i64,
    /// Byte offsets on the `start` / `end` lines for a text selection made by dragging in
    /// the code; None when whole lines are selected (gutter, keyboard).
    pub start_column: Option<usize>,
    pub end_column: Option<usize>,
}

impl DiffSelection {
    /// Comments and discussions still anchor on whole lines: GitHub has no character ranges.
    pub fn anchor(&self) -> CodeAnchor {
        CodeAnchor::new(self.path.clone(), self.side, self.start, self.end)
    }
    pub fn contains(&self, side: DiffSide, line: i64) -> bool {
        side == self.side && line >= self.start.min(self.end) && line <= self.start.max(self.end)
    }
    pub fn is_partial(&self) -> bool {
        self.start_column.is_some() && self.end_column.is_some()
    }
    /// Selected bytes on `line`, or None for a whole-line selection. The upper bound is
    /// `usize::MAX` when the selection continues past the end of the line.
    pub fn column_range(&self, line: i64) -> Option<std::ops::Range<usize>> {
        let (sc, ec) = (self.start_column?, self.end_column?);
        let (lo, lo_col, hi, hi_col) =
            if (self.start, sc) <= (self.end, ec) { (self.start, sc, self.end, ec) } else { (self.end, ec, self.start, sc) };
        if line < lo || line > hi {
            return None;
        }
        let a = if line == lo { lo_col } else { 0 };
        let b = if line == hi { hi_col } else { usize::MAX };
        Some(a..a.max(b))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composer {
    pub id: String,
    pub kind: ComposerKind,
    pub text: String,
    pub revision: Option<ReviewRevision>,
    pub is_submitting: bool,
    pub error: Option<String>,
    /// Lines under the anchor, used for "Insert suggestion" and previews.
    pub anchor_lines: Vec<String>,
    /// Set when the draft came from an AI finding or Discuss conversation.
    pub origin: Option<String>,
    /// Ask the view to focus the text box once.
    pub wants_focus: bool,
}

impl Composer {
    pub fn new(kind: ComposerKind, text: impl Into<String>) -> Self {
        Composer {
            id: new_id(),
            kind,
            text: text.into(),
            revision: None,
            is_submitting: false,
            error: None,
            anchor_lines: vec![],
            origin: None,
            wants_focus: true,
        }
    }
    pub fn anchor(&self) -> Option<&CodeAnchor> {
        match &self.kind {
            ComposerKind::NewThread(a) => Some(a),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    Idle,
    Loading(String),
    Loaded,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum TaskState {
    #[default]
    Idle,
    Running(String),
    Failed(String),
    AiFailed(Failure),
    Cancelled,
}

impl TaskState {
    pub fn is_running(&self) -> bool {
        matches!(self, TaskState::Running(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum WorktreeState {
    #[default]
    Idle,
    Preparing,
    Cleaning,
    Ready(Worktree),
    Failed(String),
}

impl WorktreeState {
    pub fn worktree(&self) -> Option<&Worktree> {
        match self {
            WorktreeState::Ready(w) => Some(w),
            _ => None,
        }
    }
}

/// The PR's worktree, shared with worker threads so concurrent requests for it
/// (summary, Discuss, large-diff load) prepare it once.
#[derive(Default)]
pub struct WorktreeCell {
    state: Mutex<WorktreeState>,
    cv: Condvar,
}

impl WorktreeCell {
    pub fn state(&self) -> WorktreeState {
        self.state.lock().unwrap().clone()
    }
    pub fn set(&self, s: WorktreeState) {
        *self.state.lock().unwrap() = s;
        self.cv.notify_all();
    }
    fn clean_if_idle(&self, clean: impl FnOnce()) {
        let mut state = self.state.lock().unwrap();
        if *state != WorktreeState::Idle {
            return;
        }
        *state = WorktreeState::Cleaning;
        drop(state);
        clean();
        self.set(WorktreeState::Idle);
    }
    /// Returns the ready worktree, waits for one being prepared, or prepares it with `make`.
    /// The bool is true when this call created it.
    pub fn ensure(&self, make: impl FnOnce() -> Result<Worktree, String>) -> Result<(Worktree, bool), String> {
        let mut g = self.state.lock().unwrap();
        loop {
            match &*g {
                WorktreeState::Ready(w) => return Ok((w.clone(), false)),
                WorktreeState::Preparing | WorktreeState::Cleaning => g = self.cv.wait(g).unwrap(),
                _ => break,
            }
        }
        *g = WorktreeState::Preparing;
        drop(g);
        let r = make();
        let mut g = self.state.lock().unwrap();
        *g = match &r {
            Ok(w) => WorktreeState::Ready(w.clone()),
            Err(e) => WorktreeState::Failed(e.clone()),
        };
        drop(g);
        self.cv.notify_all();
        r.map(|w| (w, true))
    }
}

/// Syntax tokens per file, highlighted on first draw (big files on a worker thread).
#[derive(Default)]
pub struct HighlightCache {
    tokens: Vec<Option<Arc<Vec<Vec<SyntaxToken>>>>>,
    pending: HashSet<usize>,
    generation: u64,
}

const BACKGROUND_HIGHLIGHT_LINES: usize = 4000;

/// Everything a worker thread needs to act for this PR.
#[derive(Clone)]
pub struct Env {
    pub pr_ref: PRRef,
    pub github: Arc<dyn GitHubAPI>,
    pub worktrees: Option<Arc<dyn WorktreeProviding>>,
    pub wt: Arc<WorktreeCell>,
    pub spawner: Spawner,
    pub local_clone: Option<PathBuf>,
    pub generation: Arc<AtomicU64>,
}

impl Env {
    fn verify_revision(&self, revision: &ReviewRevision) -> Result<(), GitHubError> {
        if self.github.revision(&self.pr_ref)? != *revision {
            return Err(GitHubError::StaleRevision);
        }
        Ok(())
    }

    /// Prepares (or reuses) the PR's worktree. When this call created it, the store
    /// refreshes its git state and remaps Discuss anchors.
    pub fn ensure_worktree(&self, detail: &PRDetail) -> Result<Worktree, String> {
        let w = self.worktrees.clone().ok_or_else(|| "git was not found".to_string())?;
        let clone = self.local_clone.clone();
        let r = self.wt.ensure(|| w.ensure_worktree(detail, clone.as_deref()));
        self.spawner.repaint();
        match r {
            Ok((wt, created)) => {
                if created {
                    self.spawner.post(with_pr(&self.pr_ref, |s| {
                        s.refresh_git_state(false);
                        s.remap_discuss_threads();
                    }));
                }
                Ok(wt)
            }
            Err(e) => Err(e),
        }
    }

    pub fn post(&self, f: impl FnOnce(&mut PRStore) + Send + 'static) {
        self.spawner.post(with_pr(&self.pr_ref, f));
    }
}

/// A job that runs `f` on the store for `r`, if it is still open.
pub fn with_pr(r: &PRRef, f: impl FnOnce(&mut PRStore) + Send + 'static) -> Job {
    let r = r.clone();
    job(move |app| {
        if let Some(s) = app.prs.get_mut(&r) {
            f(s);
        }
    })
}

/// Splits file text into lines the way the diff numbers them: a final newline ends the
/// last line rather than starting an empty one. "\r\n" endings lose their "\r".
pub fn split_lines(data: &[u8]) -> Vec<String> {
    let mut lines: Vec<String> = data
        .split(|&b| b == b'\n')
        .map(|l| String::from_utf8_lossy(l.strip_suffix(b"\r").unwrap_or(l)).into_owned())
        .collect();
    if lines.last().map(|s| s.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines
}

// MARK: - Store

pub struct PRStore {
    pub pr_ref: PRRef,
    pub services: Arc<Services>,
    pub spawner: Spawner,

    // Loaded data
    pub detail: Option<PRDetail>,
    pub diff: Option<Arc<DiffSet>>,
    pub layout: Option<DiffLayout>,
    pub layout_version: u64,
    pub load_state: LoadState,
    pub diff_source: String,

    // View state
    pub options: DiffLayoutOptions,
    pub selection: Option<DiffSelection>,
    /// Last file reported by the canvas. Use `current_diff_file` to target a command.
    pub current_file: usize,
    pub file_filter: String,
    pub owner_filter: Option<OwnerFilter>,
    pub owner_lookup: OwnerLookup,
    owner_base: Option<(String, String)>,
    pub owner_filter_version: u64,
    /// The Summary screen is showing instead of the diff. Every jump to code switches back.
    pub show_overview: bool,
    /// The user's "Review first" list; None follows the AI summary's reading order.
    pub custom_review_order: Option<Vec<String>>,
    pub banner: Option<String>,
    /// Written by the diff canvas every frame.
    pub top_visible_row: usize,
    /// Consumed by the diff canvas: scroll so this row is at the top.
    pub pending_scroll: Option<usize>,
    /// Asks the canvas to take keyboard focus.
    pub wants_focus: bool,

    // Review
    pub threads: HashMap<String, ReviewThread>,
    pub open_thread_count_by_path: HashMap<String, usize>,
    pub composers: HashMap<String, Composer>,
    pub pending_review_id: Option<String>,
    pending_review: Option<PendingReview>,
    pub viewed: HashSet<String>,
    pub review_body: String,
    pub conversation_comment: String,
    review_body_revision: Option<ReviewRevision>,
    pub review_event: Option<ReviewEvent>,
    pub submit_state: TaskState,

    // AI
    pub discuss_threads: HashMap<String, DiscussThread>,
    pub controllers: HashMap<String, DiscussController>,
    pub active_discuss_id: Option<String>,
    pub findings: HashMap<String, AIFinding>,
    /// PR head the current findings were produced for.
    pub findings_head_sha: Option<String>,
    pub findings_run: Option<RunStamp>,
    pub findings_created_at: Option<Date>,
    pub ai_cache: Vec<CachedAiResult>,
    pub ai_overrides: HashMap<ai::Action, ProfileChoice>,
    pub auto_ai_attempted: HashSet<(ai::Action, String, String)>,
    pub ai_cancellations: HashMap<ai::Action, Cancellation>,
    /// The review thread last reached with ]/[ — target of `r` (reply).
    pub focused_thread_id: Option<String>,
    pub summary: Option<AISummary>,
    pub summary_state: TaskState,
    pub pre_review_state: TaskState,
    pub fix_requests: Vec<FixRequest>,

    // Git
    pub wt: Arc<WorktreeCell>,
    pub local_commits: Vec<CommitInfo>,
    pub remote_ahead: usize,
    /// PR head on GitHub as of the last update check; differs from `detail.head_oid` once pushed to.
    pub remote_revision: Option<ReviewRevision>,
    last_update_check: Option<Instant>,
    pub push_state: TaskState,
    pub push_review: Option<PushReview>,
    pub push_sent: bool,
    pub checkout_updating: bool,

    pub highlights: HighlightCache,
    /// Side-by-side pairing for every file, computed off the UI thread after load.
    pub split_pairs: Option<Arc<Vec<Vec<SplitPair>>>>,
    pub file_content_cache: HashMap<String, Vec<String>>,
    file_content_loads: HashSet<String>,
    /// Expand requests waiting for a file's content.
    pending_expands: Vec<(usize, Expand)>,
    generation: Arc<AtomicU64>,
}

pub struct PushReview {
    pub revision: ReviewRevision,
    pub repository: String,
    pub branch: String,
    pub sha: String,
    pub commits: Vec<CommitInfo>,
    pub patches: HashMap<String, Option<Result<String, String>>>,
}

#[derive(Clone, Copy, Debug)]
enum Expand {
    Above { hunk: usize, by: i64 },
    Below { by: i64 },
}

impl PRStore {
    pub fn new(pr_ref: PRRef, services: Arc<Services>, spawner: Spawner) -> Self {
        let settings = services.settings();
        let mut options = DiffLayoutOptions::with_mode(settings.view_mode);
        options.large_file_threshold = settings.large_file_threshold.max(1) as usize;
        options.show_expand_footer = true;
        PRStore {
            pr_ref,
            services,
            spawner: spawner.tracked(),
            detail: None,
            diff: None,
            layout: None,
            layout_version: 0,
            load_state: LoadState::Idle,
            diff_source: String::new(),
            options,
            selection: None,
            current_file: 0,
            file_filter: String::new(),
            owner_filter: None,
            owner_lookup: OwnerLookup::Idle,
            owner_base: None,
            owner_filter_version: 0,
            show_overview: false,
            custom_review_order: None,
            banner: None,
            top_visible_row: 0,
            pending_scroll: None,
            wants_focus: false,
            threads: HashMap::new(),
            open_thread_count_by_path: HashMap::new(),
            composers: HashMap::new(),
            pending_review_id: None,
            pending_review: None,
            viewed: HashSet::new(),
            review_body: String::new(),
            conversation_comment: String::new(),
            review_body_revision: None,
            review_event: None,
            submit_state: TaskState::Idle,
            discuss_threads: HashMap::new(),
            controllers: HashMap::new(),
            active_discuss_id: None,
            findings: HashMap::new(),
            findings_head_sha: None,
            findings_run: None,
            findings_created_at: None,
            ai_cache: vec![],
            ai_overrides: HashMap::new(),
            auto_ai_attempted: HashSet::new(),
            ai_cancellations: HashMap::new(),
            focused_thread_id: None,
            summary: None,
            summary_state: TaskState::Idle,
            pre_review_state: TaskState::Idle,
            fix_requests: vec![],
            wt: Arc::new(WorktreeCell::default()),
            local_commits: vec![],
            remote_ahead: 0,
            remote_revision: None,
            last_update_check: None,
            push_state: TaskState::Idle,
            push_review: None,
            push_sent: false,
            checkout_updating: false,
            highlights: HighlightCache::default(),
            split_pairs: None,
            file_content_cache: HashMap::new(),
            file_content_loads: HashSet::new(),
            pending_expands: vec![],
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn env(&self) -> Env {
        Env {
            pr_ref: self.pr_ref.clone(),
            github: self.services.github.clone(),
            worktrees: self.services.worktrees.clone(),
            wt: self.wt.clone(),
            spawner: self.spawner.clone(),
            local_clone: self.services.local_clone(&self.pr_ref.name_with_owner()),
            generation: self.generation.clone(),
        }
    }

    pub fn worktree_state(&self) -> WorktreeState {
        self.wt.state()
    }

    pub fn worktree(&self) -> Option<Worktree> {
        self.wt.state().worktree().cloned()
    }

    pub fn files(&self) -> &[FileDiff] {
        self.diff.as_ref().map(|d| d.files.as_slice()).unwrap_or(&[])
    }

    // MARK: - Loading

    /// Loads (or reloads) the PR. Overlapping calls are fine: only the latest applies
    /// its results, so a slow earlier response can't overwrite a newer diff.
    pub fn load(&mut self) {
        self.load_then(|_| {});
    }

    /// `load`, then `then` once the new diff is installed (or the load failed).
    pub fn load_then(&mut self, then: impl FnOnce(&mut PRStore) + Send + 'static) {
        if self.review_mutation_running() {
            self.banner = Some("Wait for the review action to finish before refreshing.".into());
            return;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.load_state = LoadState::Loading("Loading pull request…".into());
        if generation == 1 {
            let local = self.services.store.load(&self.pr_ref);
            self.custom_review_order = local.review_order.clone();
            self.apply_local(local);
        }
        let env = self.env();
        let start = Instant::now();
        let then: Box<dyn FnOnce(&mut PRStore) + Send> = Box::new(then);
        let then = Arc::new(Mutex::new(Some(then)));
        let run_then = move |s: &mut PRStore| {
            if let Some(f) = then.lock().unwrap().take() {
                f(s);
            }
        };
        self.spawner.spawn(move || {
            let superseded = || env.generation.load(Ordering::SeqCst) != generation;
            let fail = |e: String| -> Job {
                let run_then = run_then.clone();
                with_pr(&env.pr_ref, move |s| {
                    if s.generation.load(Ordering::SeqCst) == generation {
                        s.load_state = LoadState::Failed(e);
                        run_then(s);
                    }
                })
            };
            let detail = match env.github.pull_request(&env.pr_ref) {
                Ok(detail) => detail,
                Err(e) => return fail(e.to_string()),
            };
            let mut source = "GitHub API";
            let parse = |data| Perf::shared().measure("diff.parse", || UnifiedDiffParser::parse_bytes(data));
            let parsed = match env.github.diff(&detail) {
                Ok(data) => Some(parse(data)),
                Err(GitHubError::DiffTooLarge) => None,
                Err(e) => return fail(e.to_string()),
            };
            let parsed = if let Some(diff) = parsed.filter(|diff| diff_matches(diff, &detail)) {
                diff
            } else {
                if superseded() {
                    return job(|_| {});
                }
                env.post(move |s| {
                    if s.generation.load(Ordering::SeqCst) == generation {
                        s.load_state = LoadState::Loading("Preparing the exact diff with Git…".into());
                    }
                });
                let w = match &env.worktrees {
                    Some(w) => w,
                    None => return fail("Git is required to load the complete diff.".into()),
                };
                let wt = match env.ensure_worktree(&detail) {
                    Ok(wt) => wt,
                    Err(e) => return fail(e),
                };
                if let Err(e) = w.fetch_pr(&wt.repo_dir, &detail) {
                    return fail(e);
                }
                source = "local git";
                match w.diff(&wt.repo_dir, &detail.base_oid, &detail.head_oid) {
                    Ok(data) => parse(data),
                    Err(e) => return fail(format!("Could not load the exact PR revision. Refresh to retry. {e}")),
                }
            };
            if !diff_matches(&parsed, &detail) {
                return fail("The diff is incomplete for this PR revision. Refresh to retry.".into());
            }
            if let Err(e) = env.verify_revision(&detail.revision()) {
                return fail(e.to_string());
            }
            let diff = Arc::new(parsed);
            let pairs: Vec<Vec<SplitPair>> = diff.files.iter().map(SplitAligner::align_file).collect();
            with_pr(&env.pr_ref, move |s| {
                if s.generation.load(Ordering::SeqCst) != generation {
                    return;
                }
                s.apply_detail(detail);
                s.diff_source = source.into();
                s.install_diff(diff);
                s.split_pairs = Some(Arc::new(pairs));
                s.apply_file_order();
                Perf::shared().record("pr.load.total", start.elapsed().as_secs_f64() * 1000.0);
                s.load_state = LoadState::Loaded;
                s.remap_discuss_threads();
                s.clean_up_worktree_if_closed();
                s.auto_run_ai();
                s.run_next_queued_fix();
                run_then(s);
            })
        });
    }

    fn apply_detail(&mut self, detail: PRDetail) {
        self.remote_revision = None;
        self.pending_review_id = detail.pending_review_id.clone();
        if self.pending_review.as_ref().map(|p| &p.id) != self.pending_review_id.as_ref() {
            self.pending_review = None;
        }
        self.set_threads(detail.threads.iter().map(|t| (t.id.clone(), t.clone())).collect());
        self.viewed = detail.files.iter().filter(|f| f.viewed == ViewedState::Viewed).map(|f| f.path.clone()).collect();
        self.detail = Some(detail);
    }

    /// Installs a diff directly (synthetic mode, tests) with an optional detail.
    pub fn install(&mut self, diff: DiffSet, detail: Option<PRDetail>) {
        if let Some(d) = detail {
            self.apply_detail(d);
        }
        self.install_diff(Arc::new(diff));
        self.load_state = LoadState::Loaded;
    }

    fn install_diff(&mut self, diff: Arc<DiffSet>) {
        // Everything keyed by file/hunk index or holding file text belongs to the old diff.
        self.layout = None;
        self.split_pairs = None;
        self.file_content_cache.clear();
        self.file_content_loads.clear();
        self.pending_expands.clear();
        self.options.expanded_above.clear();
        self.options.expanded_below.clear();
        self.options.below_complete.clear();
        self.options.force_loaded.clear();
        self.selection = None;
        self.reset_highlights(diff.files.len());
        // Viewed files start collapsed, like GitHub.
        self.options.collapsed =
            (0..diff.files.len()).filter(|&i| self.viewed.contains(diff.files[i].path())).collect();
        let previous = self.diff.replace(diff);
        self.owners_for_new_diff(previous.as_deref());
        self.rebuild_layout(false);
        self.report_top_row(0);
        self.load_state = LoadState::Loaded;
    }

    pub fn apply_local(&mut self, local: PRLocalState) {
        self.discuss_threads = local.discuss_threads.into_iter().map(|t| (t.id.clone(), t)).collect();
        self.summary = local.summary;
        self.ai_cache = local.ai_cache;
        self.findings_run = local.pre_review.as_ref().and_then(|p| p.run.clone());
        self.findings_created_at = local.pre_review.as_ref().and_then(|p| p.created_at);
        self.findings_head_sha = local.pre_review.as_ref().and_then(|p| p.head_sha.clone());
        self.findings = local.pre_review.map(|p| p.findings).unwrap_or_default().into_iter().map(|f| (f.id.clone(), f)).collect();
        self.fix_requests = local.fix_requests;
        self.pending_review = local.pending_review;
        self.review_body = local.review_body;
        self.conversation_comment = local.conversation_comment;
        for (id, input) in local.discuss_inputs {
            if self.discuss_threads.contains_key(&id) {
                self.controller(&id).input = input;
            }
        }
        self.review_body_revision = local.review_body_revision;
        self.review_event = local.review_event;
        self.composers = local.review_drafts.into_iter().map(|d| {
            let c = Composer {
                id: d.id, kind: d.kind, text: d.text, revision: d.revision,
                is_submitting: false, error: None, anchor_lines: d.anchor_lines,
                origin: d.origin, wants_focus: false,
            };
            (c.id.clone(), c)
        }).collect();
    }

    /// Reloads the PR from GitHub and brings the local checkout up to date with it.
    pub fn refresh(&mut self) {
        // Rows are renumbered by the new diff: come back to the same file, same distance in.
        let anchor = self.layout.as_ref().and_then(|l| {
            let top = self.top_visible_row;
            if top >= l.row_count() {
                return None;
            }
            let f = l.file_index_for_row(top);
            self.files().get(f).map(|fd| (fd.path().to_string(), top - l.file_start_row[f]))
        });
        self.load_then(move |s| {
            if let (Some((path, off)), Some(l), Some(d)) = (anchor, s.layout.as_ref(), s.diff.as_ref()) {
                if let Some(f) = d.file_index(&path) {
                    let r = l.row_range_for_file(f);
                    if !r.is_empty() {
                        s.pending_scroll = Some((r.start + off).min(r.end - 1));
                    }
                }
            }
            s.refresh_git_state(true);
        });
    }

    /// New commits on GitHub that this view (diff, checkout) doesn't have yet.
    pub fn is_outdated(&self) -> bool {
        self.remote_revision.as_ref().zip(self.detail.as_ref())
            .is_some_and(|(remote, detail)| *remote != detail.revision())
    }

    /// Polls GitHub's PR head (cheap) so the UI can offer a refresh; at most every 30 s unless forced.
    pub fn check_for_updates(&mut self, force: bool) {
        if self.load_state != LoadState::Loaded || self.detail.is_none() {
            return;
        }
        if !force && self.last_update_check.map(|t| t.elapsed() < Duration::from_secs(30)).unwrap_or(false) {
            return;
        }
        self.last_update_check = Some(Instant::now());
        let env = self.env();
        let generation = env.generation.load(Ordering::SeqCst);
        self.spawner.spawn(move || {
            let revision = env.github.revision(&env.pr_ref);
            with_pr(&env.pr_ref, move |s| {
                if s.generation.load(Ordering::SeqCst) == generation {
                    if let Ok(revision) = revision {
                        s.remote_revision = Some(revision);
                    }
                }
            })
        });
    }

    pub fn set_threads(&mut self, threads: HashMap<String, ReviewThread>) {
        self.threads = threads;
        self.recompute_thread_counts();
    }

    pub fn recompute_thread_counts(&mut self) {
        let mut counts = HashMap::new();
        for t in self.threads.values().filter(|t| !t.is_resolved) {
            *counts.entry(t.path.clone()).or_insert(0) += 1;
        }
        self.open_thread_count_by_path = counts;
    }

    // MARK: - Layout

    pub fn blocks_by_file(&self) -> HashMap<usize, Vec<InlineBlockRef>> {
        let mut out: HashMap<usize, Vec<InlineBlockRef>> = HashMap::new();
        let Some(diff) = &self.diff else { return out };
        let mut add = |path: &str, b: InlineBlockRef| {
            if let Some(f) = diff.file_index(path) {
                out.entry(f).or_default().push(b);
            }
        };
        let mut threads: Vec<&ReviewThread> = self.threads.values().collect();
        threads.sort_by(|a, b| {
            let ka = a.comments.first().map(|c| c.created_at);
            let kb = b.comments.first().map(|c| c.created_at);
            ka.cmp(&kb).then(a.id.cmp(&b.id))
        });
        for t in threads {
            // Outdated threads have no current line; -1 sends them to the end of the file.
            let line = if t.is_outdated { -1 } else { t.line.unwrap_or(-1) };
            add(&t.path, InlineBlockRef::new(t.id.clone(), InlineBlockKind::ReviewThread, t.side, line));
        }
        let mut findings: Vec<&AIFinding> = self.findings.values().filter(|f| f.state == FindingState::Open).collect();
        findings.sort_by(|a, b| (a.severity, &a.path, a.start_line).cmp(&(b.severity, &b.path, b.start_line)));
        for f in findings {
            add(&f.path, InlineBlockRef::new(f.id.clone(), InlineBlockKind::Finding, f.side, f.end_line));
        }
        let mut ds: Vec<&DiscussThread> = self.discuss_threads.values().collect();
        ds.sort_by_key(|d| d.created_at);
        for d in ds {
            let line = if d.status == DiscussStatus::Outdated { -1 } else { d.anchor.end_line };
            add(&d.anchor.path, InlineBlockRef::new(d.id.clone(), InlineBlockKind::Discuss, d.anchor.side, line));
        }
        let mut cs: Vec<&Composer> = self.composers.values().collect();
        cs.sort_by(|a, b| a.id.cmp(&b.id));
        for c in cs {
            if let Some(a) = c.anchor().filter(|_| !self.draft_is_stale(c)) {
                add(&a.path, InlineBlockRef::new(c.id.clone(), InlineBlockKind::Composer, a.side, a.end_line));
            }
        }
        out
    }

    pub fn rebuild_layout(&mut self, _preserve_scroll: bool) {
        let Some(diff) = self.diff.clone() else { return };
        if let Some(l) = &self.layout {
            if l.options.mode == DiffViewMode::Split && !l.split_pairs.is_empty() {
                self.split_pairs = Some(l.split_pairs.clone());
            }
        }
        let reuse = self.split_pairs.clone().filter(|p| p.len() == diff.files.len());
        let blocks = self.blocks_by_file();
        let options = self.options.clone();
        self.layout = Some(Perf::shared().measure("layout.build", || DiffLayout::with_blocks(diff, options, &blocks, reuse)));
        self.layout_version += 1;
    }

    pub fn set_mode(&mut self, mode: DiffViewMode) {
        if self.options.mode == mode {
            return;
        }
        self.options.mode = mode;
        self.services.update_settings(|s| s.view_mode = mode);
        self.rebuild_layout(true);
    }

    pub fn view_mode(&self) -> DiffViewMode {
        self.options.mode
    }

    pub fn apply_settings(&mut self) {
        let s = self.services.settings();
        self.options.large_file_threshold = s.large_file_threshold.max(1) as usize;
        self.options.mode = s.view_mode;
        self.rebuild_layout(true);
    }

    pub fn toggle_mode(&mut self) {
        let m = if self.options.mode == DiffViewMode::Split { DiffViewMode::Unified } else { DiffViewMode::Split };
        self.set_mode(m);
    }

    pub fn toggle_collapsed(&mut self, file: usize) {
        if !self.options.collapsed.remove(&file) {
            self.options.collapsed.insert(file);
        }
        self.rebuild_layout(true);
    }

    pub fn force_load(&mut self, file: usize) {
        self.options.force_loaded.insert(file);
        self.options.collapsed.remove(&file);
        self.rebuild_layout(true);
    }

    pub fn report_top_row(&mut self, row: usize) {
        self.top_visible_row = row;
        if let Some(l) = &self.layout {
            if row < l.row_count() {
                self.current_file = l.file_index_for_row(row);
            }
        }
    }

    pub fn current_diff_file(&self) -> Option<usize> {
        if self.show_overview {
            return None;
        }
        self.layout.as_ref()?.file_header_row(self.current_file)?;
        Some(self.current_file)
    }

    // MARK: - Viewed

    pub fn is_viewed(&self, file: usize) -> bool {
        self.files().get(file).map(|f| self.viewed.contains(f.path())).unwrap_or(false)
    }

    pub fn toggle_viewed(&mut self, file: usize) {
        let Some(path) = self.files().get(file).map(|f| f.path().to_string()) else { return };
        let now_viewed = !self.viewed.contains(&path);
        if now_viewed {
            self.viewed.insert(path.clone());
            self.options.collapsed.insert(file);
        } else {
            self.viewed.remove(&path);
            self.options.collapsed.remove(&file);
        }
        self.rebuild_layout(true);
        if now_viewed {
            if let Some(start) = self.layout.as_ref().and_then(|l| l.file_header_row(file)) {
                if start < self.top_visible_row {
                    self.pending_scroll = Some(start);
                }
            }
        }
        let Some(pr_id) = self.detail.as_ref().map(|d| d.node_id.clone()) else { return };
        let env = self.env();
        self.spawner.spawn(move || {
            let r = env.github.set_viewed(&pr_id, &path, now_viewed);
            with_pr(&env.pr_ref, move |s| {
                if let Err(e) = r {
                    if now_viewed {
                        s.viewed.remove(&path);
                    } else {
                        s.viewed.insert(path);
                    }
                    s.banner = Some(format!("Couldn't update viewed state: {e}"));
                }
            })
        });
    }

    pub fn viewed_count(&self) -> usize {
        self.files().iter().filter(|f| self.viewed.contains(f.path())).count()
    }

    // MARK: - Expand context

    /// Lines between hunk `hunk` and whatever is shown above it that are still hidden.
    pub fn hidden_above(&self, file: usize, hunk: usize) -> i64 {
        let Some(f) = self.files().get(file) else { return 0 };
        let Some(h) = f.hunks.get(hunk) else { return 0 };
        let prev_end = if hunk > 0 { f.hunks[hunk - 1].new_end() as i64 } else { 1 };
        let expanded = self.options.expanded_above.get(&DiffLayoutOptions::key(file, hunk)).copied().unwrap_or(0);
        (h.new_first() as i64 - expanded - prev_end).max(0)
    }

    pub fn can_expand_above(&self, file: usize, hunk: usize) -> bool {
        self.hidden_above(file, hunk) > 0
    }

    pub fn can_expand_below(&self, file: usize) -> bool {
        let Some(f) = self.files().get(file) else { return false };
        !f.hunks.is_empty() && f.status != FileStatus::Deleted && self.hidden_below(file) != Some(0)
    }

    /// The end of the file is unknown until its contents have been read.
    pub fn hidden_below(&self, file: usize) -> Option<i64> {
        let f = self.files().get(file)?;
        let last = f.hunks.last()?;
        let lines = self.file_content_cache.get(f.path())?;
        let shown = i64::from(last.new_end()) - 1
            + self.options.expanded_below.get(&file).copied().unwrap_or(0);
        Some((lines.len() as i64 - shown).max(0))
    }

    #[cfg(feature = "gpui-ui")]
    pub fn is_expanding(&self, file: usize, hunk: Option<usize>) -> bool {
        self.pending_expands.iter().any(|(index, request)| {
            *index == file && match request {
                Expand::Above { hunk: target, .. } => hunk == Some(*target),
                Expand::Below { .. } => hunk.is_none(),
            }
        })
    }

    pub fn expand_above(&mut self, file: usize, hunk: usize, by: i64) {
        if self.diff.is_none() || !self.can_expand_above(file, hunk) {
            return;
        }
        self.request_expand(file, Expand::Above { hunk, by });
    }

    pub fn expand_below(&mut self, file: usize, by: i64) {
        if self.diff.is_none() || !self.can_expand_below(file) {
            return;
        }
        self.request_expand(file, Expand::Below { by });
    }

    fn request_expand(&mut self, file: usize, e: Expand) {
        let Some(path) = self.files().get(file).map(|f| f.path().to_string()) else { return };
        if self.file_content_cache.contains_key(&path) {
            self.apply_expand(file, e);
        } else {
            self.pending_expands.push((file, e));
            self.ensure_file_content(file);
        }
    }

    fn apply_expand(&mut self, file: usize, e: Expand) {
        match e {
            Expand::Above { hunk, by } => {
                // Re-check: a second click may have closed the gap already.
                let more = by.min(self.hidden_above(file, hunk));
                if more <= 0 {
                    return;
                }
                *self.options.expanded_above.entry(DiffLayoutOptions::key(file, hunk)).or_insert(0) += more;
            }
            Expand::Below { by } => {
                let Some(hidden) = self.hidden_below(file) else { return };
                let more = by.min(hidden);
                if more <= 0 {
                    return;
                }
                *self.options.expanded_below.entry(file).or_insert(0) += more;
                self.sync_below_complete(file);
            }
        }
        self.rebuild_layout(true);
    }

    /// Marks `file` as having nothing left to expand below (its footer is dropped).
    fn sync_below_complete(&mut self, file: usize) -> bool {
        self.hidden_below(file) == Some(0) && self.options.below_complete.insert(file)
    }

    /// Loads the head version of `file` (checkout first, then GitHub) for expanded context.
    pub fn ensure_file_content(&mut self, file: usize) {
        let (Some(detail), Some(diff)) = (self.detail.clone(), self.diff.clone()) else { return };
        let Some(f) = diff.files.get(file) else { return };
        let path = f.path().to_string();
        let new_path = f.new_path.clone();
        if self.file_content_cache.contains_key(&path) {
            return;
        }
        let key = format!("{}:{}:{}:{path}", self.generation.load(Ordering::SeqCst), detail.base_oid, detail.head_oid);
        if !self.file_content_loads.insert(key.clone()) {
            return;
        }
        let env = self.env();
        let wt = self.worktree();
        self.spawner.spawn(move || {
            let mut lines = None;
            if let (Some(wt), Some(w)) = (&wt, &env.worktrees) {
                if let Ok(d) = w.file_contents(&wt.repo_dir, &detail.head_oid, &new_path) {
                    lines = Some(split_lines(&d));
                }
            }
            let mut error = None;
            if lines.is_none() {
                // No checkout, or it doesn't have this commit yet (pushed since the last fetch).
                let owner: Vec<String> = detail
                    .head_repo_name_with_owner
                    .clone()
                    .map(|s| s.split('/').map(str::to_string).collect())
                    .filter(|v: &Vec<String>| v.len() == 2)
                    .unwrap_or_else(|| vec![env.pr_ref.owner.clone(), env.pr_ref.repo.clone()]);
                match env.github.file_contents(&owner[0], &owner[1], &new_path, &detail.head_oid) {
                    Ok(d) => lines = Some(split_lines(&d)),
                    Err(e) => error = Some(e.to_string()),
                }
            }
            with_pr(&env.pr_ref, move |s| {
                if !s.file_content_loads.remove(&key)
                    || s.detail.as_ref().is_none_or(|d| d.revision() != detail.revision())
                {
                    return;
                }
                let Some(file) = s.diff.as_ref().and_then(|d| d.file_index(&path)) else { return };
                if let Some(e) = error {
                    s.banner = Some(format!("Couldn't load {path}: {e}"));
                }
                let Some(lines) = lines else {
                    s.pending_expands.retain(|(f, _)| *f != file);
                    return;
                };
                s.file_content_cache.insert(path, lines);
                let pending: Vec<_> = s.pending_expands.iter().filter(|(f, _)| *f == file).map(|(_, e)| *e).collect();
                s.pending_expands.retain(|(f, _)| *f != file);
                for e in pending {
                    s.apply_expand(file, e);
                }
                if s.sync_below_complete(file) {
                    s.rebuild_layout(true);
                }
                s.layout_version += 1;
            })
        });
    }

    // MARK: - Highlighting

    fn reset_highlights(&mut self, files: usize) {
        let g = self.highlights.generation + 1;
        self.highlights = HighlightCache { tokens: vec![None; files], pending: HashSet::new(), generation: g };
    }

    /// Tokens for `file`, highlighting small files now and big ones in the background.
    pub fn tokens(&mut self, file: usize) -> Option<Arc<Vec<Vec<SyntaxToken>>>> {
        let diff = self.diff.clone()?;
        if let Some(Some(t)) = self.highlights.tokens.get(file) {
            return Some(t.clone());
        }
        let f = diff.files.get(file)?;
        if f.lines.len() <= BACKGROUND_HIGHLIGHT_LINES {
            let t = Arc::new(DiffHighlighter::highlight(f, &diff));
            if file < self.highlights.tokens.len() {
                self.highlights.tokens[file] = Some(t.clone());
            }
            return Some(t);
        }
        if self.highlights.pending.insert(file) {
            let generation = self.highlights.generation;
            let r = self.pr_ref.clone();
            self.spawner.spawn(move || {
                let t = Arc::new(DiffHighlighter::highlight(&diff.files[file], &diff));
                with_pr(&r, move |s| {
                    if s.highlights.generation == generation && file < s.highlights.tokens.len() {
                        s.highlights.tokens[file] = Some(t);
                        s.highlights.pending.remove(&file);
                    }
                })
            });
        }
        None
    }

    // MARK: - Selection

    /// `column` makes it a character selection (drag in the code); None selects whole lines.
    pub fn select(&mut self, file: usize, side: DiffSide, line: i64, extend: bool, column: Option<usize>) {
        if file >= self.files().len() || line <= 0 {
            return;
        }
        if extend {
            if let Some(s) = &mut self.selection {
                if s.file == file && s.side == side {
                    s.end = line;
                    if s.start_column.is_some() {
                        s.end_column = Some(column.unwrap_or(usize::MAX));
                    }
                    return;
                }
            }
        }
        let path = self.files()[file].path().to_string();
        self.selection = Some(DiffSelection { file, path, side, start: line, end: line, start_column: column, end_column: column });
    }

    /// A click in the code that didn't drag: nothing is selected.
    pub fn is_empty_text_selection(&self) -> bool {
        match &self.selection {
            Some(s) => s.is_partial() && s.start == s.end && s.start_column == s.end_column,
            None => false,
        }
    }

    /// The selected text: whole lines, or just the dragged-over characters.
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.selection.as_ref()?;
        let a = sel.anchor();
        let texts = self.lines_for(&a);
        if !sel.is_partial() || texts.len() as i64 != a.end_line - a.start_line + 1 {
            return Some(texts.join("\n"));
        }
        let parts: Vec<String> = (a.start_line..=a.end_line)
            .zip(texts.iter())
            .map(|(n, t)| match sel.column_range(n) {
                None => t.clone(),
                Some(r) => {
                    let lo = floor_char(t, r.start.min(t.len()));
                    let hi = floor_char(t, r.end.min(t.len()));
                    t[lo..hi.max(lo)].to_string()
                }
            })
            .collect();
        Some(parts.join("\n"))
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    /// Text of the lines in an anchor, from the diff (and expanded context).
    pub fn lines_for(&self, anchor: &CodeAnchor) -> Vec<String> {
        let Some(diff) = &self.diff else { return vec![] };
        let Some(fi) = diff.file_index(&anchor.path) else { return vec![] };
        let f = &diff.files[fi];
        let mut by_line = BTreeMap::new();
        for l in f.lines.iter().filter(|l| l.kind != LineKind::NoNewline) {
            let n = l.line_number(anchor.side) as i64;
            let on_side = if anchor.side == DiffSide::Right { l.kind != LineKind::Deletion } else { l.kind != LineKind::Addition };
            if n >= anchor.start_line && n <= anchor.end_line && on_side {
                by_line.insert(n, diff.text_of(l).to_string());
            }
        }
        if anchor.side == DiffSide::Right {
            if let Some(content) = self.file_content_cache.get(&anchor.path) {
                for n in anchor.start_line.max(1)..=anchor.end_line.min(content.len() as i64) {
                    by_line.entry(n).or_insert_with(|| content[n as usize - 1].clone());
                }
            }
        }
        by_line.into_values().collect()
    }

    // MARK: - Comments

    pub fn start_comment(&mut self, anchor: Option<CodeAnchor>, text: &str, origin: Option<&str>) {
        self.start_comment_at(anchor, text, origin, self.detail.as_ref().map(PRDetail::revision));
    }

    pub fn start_comment_at(&mut self, anchor: Option<CodeAnchor>, text: &str, origin: Option<&str>, revision: Option<ReviewRevision>) {
        let Some(anchor) = anchor.or_else(|| self.selection.as_ref().map(|s| s.anchor())) else { return };
        // Reuse an open composer on the same anchor.
        if let Some(existing) = self.composers.values_mut().find(|c| c.anchor() == Some(&anchor)
            && c.revision == revision && !c.is_submitting && (text.is_empty() || c.text.is_empty() || c.text == text))
        {
            if existing.text.is_empty() && !text.is_empty() {
                existing.text = text.to_string();
                existing.origin = origin.map(str::to_string);
            }
            existing.wants_focus = true;
            self.persist();
            return;
        }
        let mut c = Composer::new(ComposerKind::NewThread(anchor.clone()), text);
        c.revision = revision;
        if !self.draft_is_stale(&c) {
            c.anchor_lines = self.lines_for(&anchor);
        }
        c.origin = origin.map(str::to_string);
        self.composers.insert(c.id.clone(), c);
        self.persist();
        self.selection = None;
        self.rebuild_layout(true);
    }

    /// `r`: reply to the focused thread (reached with ]/[), else the first thread on screen.
    pub fn reply_to_focused_thread(&mut self) {
        if let Some(id) = self.focused_thread_id.clone() {
            if self.threads.contains_key(&id) {
                self.start_reply(&id);
                return;
            }
        }
        let Some(l) = &self.layout else { return };
        let found = l.rows.iter().skip(self.top_visible_row).find_map(|r| {
            if r.kind != RowKind::Block {
                return None;
            }
            let b = &l.blocks[r.a as usize];
            (b.kind == InlineBlockKind::ReviewThread).then(|| b.id.clone())
        });
        if let Some(id) = found {
            self.start_reply(&id);
        }
    }

    pub fn start_reply(&mut self, thread_id: &str) {
        if self.composer_for_reply(thread_id).is_some() {
            return;
        }
        let mut c = Composer::new(ComposerKind::Reply { thread_id: thread_id.into() }, "");
        c.revision = self.detail.as_ref().map(PRDetail::revision);
        self.composers.insert(c.id.clone(), c);
        self.persist();
        self.rebuild_layout(true);
    }

    pub fn start_edit(&mut self, thread_id: &str, comment: &ReviewComment) {
        let mut c = Composer::new(
            ComposerKind::Edit { thread_id: thread_id.into(), comment_id: comment.id.clone() },
            comment.body.clone(),
        );
        c.revision = self.detail.as_ref().map(PRDetail::revision);
        self.composers.insert(c.id.clone(), c);
        self.persist();
        self.rebuild_layout(true);
    }

    pub fn composer_for_reply(&self, thread_id: &str) -> Option<&Composer> {
        self.composers.values().find(|c| !self.draft_is_stale(c) && matches!(&c.kind, ComposerKind::Reply { thread_id: t } if t == thread_id))
    }

    pub fn composer_for_edit(&self, comment_id: &str) -> Option<&Composer> {
        self.composers.values().find(|c| !self.draft_is_stale(c) && matches!(&c.kind, ComposerKind::Edit { comment_id: x, .. } if x == comment_id))
    }

    pub fn update_composer(&mut self, id: &str, text: String) {
        if let Some(c) = self.composers.get_mut(id) {
            c.text = text;
            self.persist();
        }
    }

    pub fn cancel_composer(&mut self, id: &str) {
        if self.composers.get(id).is_some_and(|c| c.is_submitting) {
            return;
        }
        self.composers.remove(id);
        self.persist();
        self.rebuild_layout(true);
    }

    pub fn draft_is_stale(&self, c: &Composer) -> bool {
        match (&c.revision, &self.detail) {
            (Some(revision), Some(detail)) => *revision != detail.revision(),
            (None, None) => false, // Synthetic diff without a GitHub PR.
            _ => true,
        }
    }

    pub fn detached_draft(&self, c: &Composer) -> bool {
        self.draft_is_stale(c) || match &c.kind {
            ComposerKind::NewThread(a) => self.diff.as_ref().is_none_or(|d| d.file_index(&a.path).is_none()),
            ComposerKind::Reply { thread_id } => !self.threads.contains_key(thread_id),
            ComposerKind::Edit { thread_id, comment_id } => self.threads.get(thread_id)
                .is_none_or(|t| !t.comments.iter().any(|c| c.id == *comment_id)),
        }
    }

    pub fn review_mutation_running(&self) -> bool {
        self.submit_state.is_running() || self.composers.values().any(|c| c.is_submitting)
    }

    fn pending_review_is_stale(&self, revision: &ReviewRevision) -> bool {
        self.pending_review_id.as_ref().is_some_and(|id| {
            self.pending_review.as_ref().is_none_or(|p| p.id != *id || p.revision != *revision)
        })
    }

    fn review_revision_ready(&self) -> bool {
        self.load_state == LoadState::Loaded && self.diff.is_some() && self.detail.is_some() && !self.is_outdated()
    }

    /// Posts the composer. `single` publishes it right away instead of adding it to the
    /// pending review (only offered while there is no pending review, as on GitHub).
    pub fn submit_composer(&mut self, id: &str, single: bool) {
        let Some(detail) = self.detail.clone() else { return };
        if self.review_mutation_running() {
            return;
        }
        let revision = detail.revision();
        let ready = self.review_revision_ready();
        let pending_stale = self.pending_review_is_stale(&revision);
        let Some(c) = self.composers.get(id) else { return };
        if c.text.trim().is_empty() {
            return;
        }
        let has_location = !self.detached_draft(c);
        let c = self.composers.get_mut(id).unwrap();
        if !ready || !has_location || c.revision.as_ref() != Some(&revision)
            || (pending_stale && (!single || matches!(c.kind, ComposerKind::Edit { .. })))
        {
            c.error = Some("This draft or pending review is from an older or unknown revision. Refresh before publishing.".into());
            return;
        }
        c.is_submitting = true;
        c.error = None;
        let c = c.clone();
        let pending = self.pending_review_id.clone();
        let first_db_id = match &c.kind {
            ComposerKind::Reply { thread_id } => {
                self.threads.get(thread_id).and_then(|t| t.comments.first()).and_then(|c| c.database_id)
            }
            _ => None,
        };
        let env = self.env();
        let id = id.to_string();
        self.spawner.spawn(move || {
            let gh = &env.github;
            let mut created_review = None;
            let mut ensure_review = || -> Result<String, GitHubError> {
                let id = match pending.clone() {
                    Some(id) => id,
                    None => {
                        let id = gh.start_review(&detail.node_id, &revision.head_oid)?;
                        created_review = Some(PendingReview { id: id.clone(), revision: revision.clone() });
                        id
                    }
                };
                env.verify_revision(&revision)?;
                Ok(id)
            };
            enum Done {
                Published,
                Thread(ReviewThread),
                Reply(String, ReviewComment),
                Edited(String, ReviewComment),
            }
            let r: Result<Done, GitHubError> = (|| {
                env.verify_revision(&revision)?;
                match &c.kind {
                    ComposerKind::NewThread(anchor) if single => {
                        gh.add_single_comment(&env.pr_ref, &detail.head_oid, anchor, &c.text)?;
                        Ok(Done::Published)
                    }
                    ComposerKind::Reply { thread_id } if single => match first_db_id {
                        Some(db) => {
                            gh.reply_single(&env.pr_ref, thread_id, db, &c.text)?;
                            Ok(Done::Published)
                        }
                        // No REST id (shouldn't happen for GitHub data): a reply outside a review.
                        None => Ok(Done::Reply(thread_id.clone(), gh.reply(thread_id, None, &c.text)?)),
                    },
                    ComposerKind::NewThread(anchor) => {
                        let review = ensure_review()?;
                        let t = gh.add_thread(&detail.node_id, &review, anchor, &c.text)?;
                        Ok(Done::Thread(t))
                    }
                    ComposerKind::Reply { thread_id } => {
                        let review = ensure_review()?;
                        let comment = gh.reply(thread_id, Some(&review), &c.text)?;
                        Ok(Done::Reply(thread_id.clone(), comment))
                    }
                    ComposerKind::Edit { thread_id, comment_id } => {
                        Ok(Done::Edited(thread_id.clone(), gh.update_comment(comment_id, &c.text)?))
                    }
                }
            })();
            with_pr(&env.pr_ref, move |s| {
                if let Some(review) = created_review {
                    s.pending_review_id = Some(review.id.clone());
                    s.pending_review = Some(review);
                }
                match r {
                    Ok(done) => {
                        s.composers.remove(&id);
                        match done {
                            Done::Published => s.reload_after_single_comment(),
                            Done::Thread(t) => {
                                s.threads.insert(t.id.clone(), t);
                                s.recompute_thread_counts();
                            }
                            Done::Reply(tid, comment) => {
                                if let Some(t) = s.threads.get_mut(&tid) {
                                    t.comments.push(comment);
                                }
                            }
                            Done::Edited(tid, updated) => {
                                if let Some(t) = s.threads.get_mut(&tid) {
                                    if let Some(c) = t.comments.iter_mut().find(|c| c.id == updated.id) {
                                        *c = updated;
                                    }
                                }
                            }
                        }
                        s.rebuild_layout(true);
                    }
                    Err(e) => {
                        if let Some(c) = s.composers.get_mut(&id) {
                            c.is_submitting = false;
                            c.error = Some(e.to_string());
                        }
                    }
                }
                s.persist();
            })
        });
    }

    fn reload_after_single_comment(&mut self) {
        let env = self.env();
        let generation = self.generation.load(Ordering::SeqCst);
        self.spawner.spawn(move || {
            let r = env.github.pull_request(&env.pr_ref);
            with_pr(&env.pr_ref, move |s| match r {
                Ok(d) if s.generation.load(Ordering::SeqCst) == generation => {
                    s.apply_reloaded_threads(d);
                    s.rebuild_layout(true);
                }
                Ok(_) => {}
                Err(e) => s.banner = Some(format!("Comment published. Couldn't refresh comments: {e}. Use Refresh to reload.")),
            })
        });
    }

    /// Applies a fresh fetch after a single comment: its thread, and the conversation.
    fn apply_reloaded_threads(&mut self, d: PRDetail) {
        if self.detail.as_ref().is_none_or(|current| current.revision() != d.revision()) {
            self.remote_revision = Some(d.revision());
            return;
        }
        self.set_threads(d.threads.iter().map(|t| (t.id.clone(), t.clone())).collect());
        if let Some(det) = &mut self.detail {
            det.threads = d.threads.clone();
        }
        self.apply_conversation(&d);
    }

    fn apply_conversation(&mut self, d: &PRDetail) {
        if let Some(det) = &mut self.detail {
            if let Some(c) = &d.conversation {
                det.conversation = Some(c.clone());
            }
            if let Some(s) = &d.status {
                det.status = Some(s.clone());
            }
        }
    }

    pub fn delete_comment(&mut self, thread_id: &str, comment_id: &str) {
        let env = self.env();
        let (tid, cid) = (thread_id.to_string(), comment_id.to_string());
        self.spawner.spawn(move || {
            let r = env.github.delete_comment(&cid);
            with_pr(&env.pr_ref, move |s| match r {
                Ok(()) => {
                    let empty = if let Some(t) = s.threads.get_mut(&tid) {
                        t.comments.retain(|c| c.id != cid);
                        t.comments.is_empty()
                    } else {
                        false
                    };
                    if empty {
                        s.threads.remove(&tid);
                    }
                    s.recompute_thread_counts();
                    s.rebuild_layout(true);
                }
                Err(e) => s.banner = Some(format!("Couldn't delete comment: {e}")),
            })
        });
    }

    pub fn set_resolved(&mut self, thread_id: &str, resolved: bool) {
        let before = self.threads.get(thread_id).map(|t| t.is_resolved);
        if let Some(t) = self.threads.get_mut(thread_id) {
            t.is_resolved = resolved;
        }
        self.recompute_thread_counts();
        self.layout_version += 1;
        let env = self.env();
        let tid = thread_id.to_string();
        self.spawner.spawn(move || {
            let r = env.github.set_resolved(&tid, resolved);
            with_pr(&env.pr_ref, move |s| {
                match r {
                    Ok(v) => {
                        if let Some(t) = s.threads.get_mut(&tid) {
                            t.is_resolved = v;
                        }
                    }
                    Err(e) => {
                        if let Some(t) = s.threads.get_mut(&tid) {
                            t.is_resolved = before.unwrap_or(!resolved);
                        }
                        s.banner = Some(format!("Couldn't update thread: {e}"));
                    }
                }
                s.recompute_thread_counts();
                s.layout_version += 1;
            })
        });
    }

    pub fn pending_comment_count(&self) -> usize {
        self.threads.values().map(|t| t.comments.iter().filter(|c| c.is_pending).count()).sum()
    }

    pub fn update_review_body(&mut self, body: String) {
        if self.review_body.is_empty() || body.is_empty() {
            self.review_body_revision = self.detail.as_ref().map(PRDetail::revision);
        }
        self.review_body = body;
        self.persist();
    }

    pub fn review_publish_problem(&self) -> Option<&'static str> {
        let Some(detail) = self.detail.as_ref().filter(|_| self.review_revision_ready()) else {
            return Some("Refresh the pull request before submitting a review.");
        };
        let revision = detail.revision();
        if self.pending_review_is_stale(&revision) {
            return Some("The pending review belongs to an older or unknown revision. Copy its text before discarding it.");
        }
        if !self.review_body.is_empty() && self.review_body_revision.as_ref() != Some(&revision) {
            return Some("The review text belongs to an older revision. Copy it into a new review after checking the diff.");
        }
        None
    }

    /// Submits the pending review; `done(true)` on success.
    pub fn submit_review(&mut self, event: ReviewEvent, done: impl FnOnce(&mut PRStore, bool) + Send + 'static) {
        if self.review_mutation_running() {
            done(self, false);
            return;
        }
        if let Some(problem) = self.review_publish_problem() {
            self.submit_state = TaskState::Failed(problem.into());
            done(self, false);
            return;
        }
        let detail = self.detail.clone().unwrap();
        let revision = detail.revision();
        self.submit_state = TaskState::Running("Submitting…".into());
        let pending = self.pending_review_id.clone();
        let body = self.review_body.clone();
        let env = self.env();
        self.spawner.spawn(move || {
            let mut created_review = None;
            let r = (|| {
                env.verify_revision(&revision)?;
                let id = match pending {
                    Some(id) => id,
                    None => {
                        let id = env.github.start_review(&detail.node_id, &revision.head_oid)?;
                        created_review = Some(PendingReview { id: id.clone(), revision: revision.clone() });
                        env.verify_revision(&revision)?;
                        id
                    }
                };
                env.github.submit_review(&id, event, &body)
            })();
            // Show the review in the Summary's history and update the review status.
            let fresh = if r.is_ok() { env.github.pull_request(&env.pr_ref).ok() } else { None };
            with_pr(&env.pr_ref, move |s| match r {
                Ok(()) => {
                    s.pending_review_id = None;
                    s.pending_review = None;
                    s.review_body.clear();
                    s.review_body_revision = None;
                    s.review_event = None;
                    for t in s.threads.values_mut() {
                        for c in &mut t.comments {
                            c.is_pending = false;
                        }
                    }
                    s.submit_state = TaskState::Idle;
                    s.banner = Some(if event == ReviewEvent::Approve { "Approved ✓" } else { "Review submitted" }.into());
                    if let Some(d) = fresh {
                        s.apply_conversation(&d);
                    }
                    s.layout_version += 1;
                    s.persist();
                    done(s, true);
                }
                Err(e) => {
                    if let Some(review) = created_review {
                        s.pending_review_id = Some(review.id.clone());
                        s.pending_review = Some(review);
                        s.persist();
                    }
                    s.submit_state = TaskState::Failed(e.to_string());
                    done(s, false);
                }
            })
        });
    }

    pub fn discard_pending_review(&mut self) {
        if self.review_mutation_running() {
            return;
        }
        let Some(id) = self.pending_review_id.clone() else { return };
        self.submit_state = TaskState::Running("Discarding…".into());
        let env = self.env();
        self.spawner.spawn(move || {
            let r = env.github.delete_review(&id);
            with_pr(&env.pr_ref, move |s| match r {
                Ok(()) => {
                    s.pending_review_id = None;
                    s.pending_review = None;
                    s.submit_state = TaskState::Idle;
                    s.threads.retain(|_, t| !t.is_pending());
                    for t in s.threads.values_mut() {
                        t.comments.retain(|c| !c.is_pending);
                    }
                    s.recompute_thread_counts();
                    s.rebuild_layout(true);
                    s.persist();
                }
                Err(e) => s.submit_state = TaskState::Failed(format!("Couldn't discard review: {e}")),
            })
        });
    }

    // MARK: - Navigation

    pub fn navigate(&mut self, action: ReviewAction) {
        let Some(l) = &self.layout else { return };
        if l.rows.is_empty() {
            return;
        }
        let top = self.top_visible_row;
        let rows = &l.rows;
        let target: Option<usize> = match action {
            ReviewAction::NextFile => {
                let f = l.file_index_for_row(top);
                let end = l.row_range_for_file(f).end;
                (end < rows.len()).then_some(end)
            }
            ReviewAction::PreviousFile => {
                let f = l.file_index_for_row(top);
                let start = l.file_start_row[f];
                if top > start { Some(start) } else { start.checked_sub(1).map(|row| l.file_start_row[l.file_index_for_row(row)]) }
            }
            ReviewAction::NextHunk => (top + 1..rows.len()).find(|&i| rows[i].kind == RowKind::HunkHeader),
            ReviewAction::PreviousHunk => (0..top.min(rows.len())).rev().find(|&i| rows[i].kind == RowKind::HunkHeader),
            ReviewAction::NextThread | ReviewAction::PreviousThread => {
                let t = if action == ReviewAction::NextThread {
                    (top + 4..rows.len()).find(|&i| rows[i].kind == RowKind::Block)
                } else {
                    (0..(top + 3).min(rows.len())).rev().find(|&i| rows[i].kind == RowKind::Block)
                };
                if let Some(r) = t {
                    let b = &l.blocks[rows[r].a as usize];
                    self.focused_thread_id = (b.kind == InlineBlockKind::ReviewThread).then(|| b.id.clone());
                }
                t.map(|r| r.saturating_sub(3))
            }
            _ => None,
        };
        if let Some(r) = target {
            self.pending_scroll = Some(r);
        }
    }

    // MARK: - Review order

    /// Files shown first, in order: the user's list, else the AI reading order. Only paths in the diff.
    pub fn review_order(&self) -> Vec<String> {
        let wanted: Vec<String> = match &self.custom_review_order {
            Some(o) => o.clone(),
            None => self.summary.as_ref().map(|s| s.reading_order.iter().map(|r| r.path.clone()).collect()).unwrap_or_default(),
        };
        let mut seen = HashSet::new();
        wanted
            .into_iter()
            .filter(|p| self.diff.as_ref().map(|d| d.file_index(p).is_some()).unwrap_or(false) && seen.insert(p.clone()))
            .collect()
    }

    pub fn review_first_count(&self) -> usize {
        self.review_order().len()
    }

    pub fn add_to_review_order(&mut self, path: &str) {
        let mut o: Vec<String> = self.review_order().into_iter().filter(|p| p != path).collect();
        o.push(path.into());
        self.set_review_order(o);
    }

    pub fn remove_from_review_order(&mut self, path: &str) {
        let o = self.review_order().into_iter().filter(|p| p != path).collect();
        self.set_review_order(o);
    }

    pub fn move_in_review_order(&mut self, path: &str, delta: i64) {
        let mut o = self.review_order();
        let Some(i) = o.iter().position(|p| p == path) else { return };
        let j = (i as i64 + delta).clamp(0, o.len() as i64 - 1) as usize;
        if i == j {
            return;
        }
        let p = o.remove(i);
        o.insert(j, p);
        self.set_review_order(o);
    }

    /// Back to the AI summary's reading order.
    pub fn reset_review_order(&mut self) {
        self.custom_review_order = None;
        self.persist();
        self.apply_file_order();
    }

    fn set_review_order(&mut self, paths: Vec<String>) {
        self.custom_review_order = Some(paths);
        self.persist();
        self.apply_file_order();
    }

    /// Reorders the diff's files to `review_order` + tree order. Index-keyed view state
    /// (collapsed, expanded context, split pairs) moves with its file.
    pub fn apply_file_order(&mut self) {
        let Some(old) = self.diff.clone() else { return };
        let paths: Vec<String> = old.files.iter().map(|f| f.path().to_string()).collect();
        let priority: Vec<usize> = self.review_order().iter().filter_map(|p| old.file_index(p)).collect();
        let order = FileTreeBuilder::display_order(&paths, &priority);
        if order.iter().copied().eq(0..paths.len()) || order.len() != paths.len() {
            return;
        }
        let mut new_index = vec![0usize; order.len()];
        for (n, &o) in order.iter().enumerate() {
            new_index[o] = n;
        }
        // Stay on the file being read; from the very top, show the new first files.
        let top_path = if self.current_file > 0 { self.files().get(self.current_file).map(|f| f.path().to_string()) } else { None };

        self.options.collapsed = self.options.collapsed.iter().map(|&i| new_index[i]).collect();
        self.options.force_loaded = self.options.force_loaded.iter().map(|&i| new_index[i]).collect();
        self.options.expanded_below = self.options.expanded_below.iter().map(|(&k, &v)| (new_index[k], v)).collect();
        self.options.below_complete = self.options.below_complete.iter().map(|&i| new_index[i]).collect();
        for (file, _) in &mut self.pending_expands {
            *file = new_index[*file];
        }
        self.options.expanded_above = self
            .options
            .expanded_above
            .iter()
            .map(|(&k, &v)| (DiffLayoutOptions::key(new_index[(k >> 32) as usize], (k & 0xFFFF_FFFF) as usize), v))
            .collect();
        self.split_pairs = self
            .split_pairs
            .take()
            .filter(|p| p.len() == order.len())
            .map(|p| Arc::new(order.iter().map(|&o| p[o].clone()).collect()));
        // File-keyed caches move too.
        let old_tokens = std::mem::take(&mut self.highlights.tokens);
        self.highlights.generation += 1;
        self.highlights.pending.clear();
        self.highlights.tokens = order.iter().map(|&o| old_tokens.get(o).cloned().flatten()).collect();
        self.selection = None;
        let new = Arc::new(DiffSet::new(old.buffer.clone(), order.iter().map(|&o| old.files[o].clone()).collect()));
        self.diff = Some(new.clone());
        self.update_owner_visibility();
        self.layout = None; // its split pairs are in the old order
        self.rebuild_layout(false);
        let row = top_path
            .and_then(|p| new.file_index(&p))
            .and_then(|f| self.layout.as_ref().and_then(|l| l.file_header_row(f)))
            .unwrap_or(0);
        self.report_top_row(row);
        self.pending_scroll = Some(row);
    }

    // MARK: - Conversation, merge, close

    pub fn update_conversation_comment(&mut self, body: String) {
        if self.conversation_comment != body {
            self.conversation_comment = body;
            self.persist();
        }
    }

    /// Posts a PR comment (GitHub's Conversation tab). `done` gets an error message on failure.
    pub fn add_conversation_comment(&mut self, body: &str, done: impl FnOnce(&mut PRStore, Option<String>) + Send + 'static) {
        let text = body.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(d) = self.detail.clone().filter(|_| self.review_revision_ready()) else {
            done(self, Some(GitHubError::StaleRevision.to_string()));
            return;
        };
        let draft = body.to_owned();
        let env = self.env();
        self.spawner.spawn(move || {
            let r = env.verify_revision(&d.revision()).and_then(|_| env.github.add_comment(&d.node_id, &text));
            with_pr(&env.pr_ref, move |s| match r {
                Ok(c) => {
                    if let Some(det) = &mut s.detail {
                        det.conversation.get_or_insert_with(Default::default).comments.push(c);
                    }
                    if s.conversation_comment == draft {
                        s.update_conversation_comment(String::new());
                    }
                    done(s, None);
                }
                Err(e) => done(s, Some(e.to_string())),
            })
        });
    }

    /// Merges the PR on GitHub, then reloads it.
    pub fn merge_pull_request(
        &mut self,
        method: MergeMethod,
        bypass_rules: bool,
        done: impl FnOnce(&mut PRStore, Option<String>) + Send + 'static,
    ) {
        let Some(d) = self.detail.clone().filter(|_| self.review_revision_ready()) else {
            done(self, Some(GitHubError::StaleRevision.to_string()));
            return;
        };
        let env = self.env();
        self.spawner.spawn(move || {
            let r = env.verify_revision(&d.revision()).and_then(|_| {
                env.github.merge_pull_request(&env.pr_ref, &d.node_id, method, &d.head_oid, bypass_rules)
            });
            with_pr(&env.pr_ref, move |s| match r {
                Ok(m) => {
                    match m {
                        MergeResult::Merged => {}
                        MergeResult::Enqueued => s.banner = Some("Added to the merge queue".into()),
                        MergeResult::Pending => {
                            s.banner = Some(format!("GitHub is still merging #{}; refresh in a moment", s.pr_ref.number))
                        }
                    }
                    s.refresh();
                    done(s, None);
                }
                Err(e) => done(s, Some(e.to_string())),
            })
        });
    }

    /// Closes or reopens the PR on GitHub, then reloads it.
    pub fn set_closed(&mut self, closed: bool, done: impl FnOnce(&mut PRStore, Option<String>) + Send + 'static) {
        let Some(d) = self.detail.clone() else { return };
        let env = self.env();
        self.spawner.spawn(move || {
            let r = env.github.set_pull_request_closed(&d.node_id, closed);
            with_pr(&env.pr_ref, move |s| match r {
                Ok(()) => {
                    s.refresh();
                    done(s, None);
                }
                Err(e) => done(s, Some(e.to_string())),
            })
        });
    }

    // MARK: - Scrolling

    pub fn scroll_to_file(&mut self, file: usize) {
        self.show_overview = false;
        self.reveal_filtered_file(file);
        if let Some(r) = self.layout.as_ref().and_then(|l| l.file_header_row(file)) {
            self.pending_scroll = Some(r);
        }
    }

    pub fn scroll_to_block(&mut self, id: &str) {
        self.show_overview = false;
        if self.owner_filter.is_some() && self.layout.as_ref().is_some_and(|l| !l.blocks.iter().any(|b| b.id == id)) {
            if let Some((file, _)) = self.blocks_by_file().into_iter().find(|(_, blocks)| blocks.iter().any(|b| b.id == id)) {
                self.reveal_filtered_file(file);
            }
        }
        let Some(l) = &self.layout else { return };
        let Some(bi) = l.blocks.iter().position(|b| b.id == id) else { return };
        if let Some(r) = l.rows.iter().position(|r| r.kind == RowKind::Block && r.a == bi as i32) {
            self.pending_scroll = Some(r.saturating_sub(4));
        }
    }

    pub fn scroll_to_anchor(&mut self, anchor: &CodeAnchor) {
        self.show_overview = false;
        let Some(f) = self.diff.as_ref().and_then(|d| d.file_index(&anchor.path)) else { return };
        self.reveal_filtered_file(f);
        if self.options.collapsed.remove(&f) {
            self.rebuild_layout(true);
        }
        let Some(l) = &self.layout else { return };
        if let Some(r) = l.row(f, anchor.side, anchor.start_line).or_else(|| l.file_header_row(f)) {
            self.pending_scroll = Some(r.saturating_sub(4));
        }
    }

    fn reveal_filtered_file(&mut self, file: usize) {
        if self.options.hidden_files.contains(&file) {
            self.set_owner_filter(None);
        }
    }

    // MARK: - Worktree

    /// Prepares the checkout in the background; `then` runs with the result.
    pub fn ensure_worktree_then(&mut self, then: impl FnOnce(&mut PRStore, Result<Worktree, String>) + Send + 'static) {
        if let Some(wt) = self.worktree() {
            then(self, Ok(wt));
            return;
        }
        // Failures are delivered as a job, not synchronously: callers run inside
        // `with_controller`, where a nested `with_controller` would find no controller.
        let Some(detail) = self.detail.clone() else {
            let e = GitHubError::NotFound.to_string();
            self.spawner.post(with_pr(&self.pr_ref, move |s| then(s, Err(e))));
            return;
        };
        if self.services.worktrees.is_none() {
            self.spawner.post(with_pr(&self.pr_ref, move |s| then(s, Err("git was not found".into()))));
            return;
        }
        let env = self.env();
        self.spawner.spawn(move || {
            let r = env.ensure_worktree(&detail);
            with_pr(&env.pr_ref, move |s| then(s, r))
        });
    }

    /// Spec §5.1: when the PR is merged or closed, its worktree is removed unless it
    /// holds local changes or commits, or Git cannot verify that it is disposable.
    pub fn clean_up_worktree_if_closed(&mut self) {
        let Some(detail) = self.detail.clone() else { return };
        if detail.state != "MERGED" && detail.state != "CLOSED" {
            return;
        }
        let Some(w) = self.services.worktrees.clone() else { return };
        // Never pull the checkout out from under a Claude run that is preparing/using it.
        if self.worktree_state() != WorktreeState::Idle {
            return;
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let env = self.env();
        self.spawner.spawn(move || {
            env.wt.clean_if_idle(|| {
                if let Ok(Some(wt)) = w.ensure_existing_worktree(&detail, env.local_clone.as_deref()) {
                    if env.generation.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let _ = w.remove_if_clean(&wt, &detail.head_oid);
                }
            });
            job(|_| {})
        });
    }

    /// Fetches the PR into the checkout. With `update_checkout`, also fast-forwards it to the
    /// new head when that loses nothing (no local fix commits, no uncommitted changes).
    pub fn refresh_git_state(&mut self, update_checkout: bool) {
        self.refresh_git_state_then(update_checkout, |_| {});
    }

    pub fn refresh_git_state_then(&mut self, update_checkout: bool, then: impl FnOnce(&mut PRStore) + Send + 'static) {
        let (Some(wt), Some(w)) = (self.worktree(), self.services.worktrees.clone()) else {
            then(self);
            return;
        };
        let detail = self.detail.clone();
        let update_checkout = update_checkout && detail.is_some() && !self.checkout_updating
            && !self.is_fix_running("") && !self.push_state.is_running();
        if update_checkout {
            self.checkout_updating = true;
        }
        let env = self.env();
        self.spawner.spawn(move || {
            if let Some(d) = &detail {
                if update_checkout {
                    let _ = w.ensure_worktree(d, env.local_clone.as_deref());
                } else {
                    let _ = w.fetch_pr(&wt.repo_dir, d);
                }
            }
            let commits = w.local_commits(&wt).unwrap_or_default();
            let ahead = w.remote_ahead(&wt).unwrap_or(0);
            with_pr(&env.pr_ref, move |s| {
                if update_checkout {
                    s.checkout_updating = false;
                }
                s.local_commits = commits;
                s.remote_ahead = ahead;
                then(s);
                s.run_next_queued_fix();
            })
        });
    }

    pub fn prepare_push_review(&mut self) {
        if self.push_state.is_running() {
            return;
        }
        self.push_review = None;
        self.push_sent = false;
        let (Some(wt), Some(w), Some(detail)) = (self.worktree(), self.services.worktrees.clone(), self.detail.clone()) else {
            self.push_state = TaskState::Failed("No local checkout to review.".into());
            return;
        };
        if let Some(reason) = self.push_disabled_reason() {
            self.push_state = TaskState::Failed(reason);
            return;
        }
        self.push_state = TaskState::Running("Reading local commits…".into());
        let env = self.env();
        self.spawner.spawn(move || {
            let r = (|| {
                let sha = w.head_sha(&wt)?;
                let commits = w.commits_between(&wt, &detail.head_oid, &sha)?;
                if commits.first().is_none_or(|c| c.sha != sha) {
                    return Err("No local commits to push.".into());
                }
                Ok(PushReview {
                    revision: detail.revision(), repository: detail.head_repo_name_with_owner.unwrap(),
                    branch: detail.head_ref_name, sha, commits, patches: HashMap::new(),
                })
            })();
            with_pr(&env.pr_ref, move |s| {
                match r {
                    Ok(plan) => {
                        s.push_review = Some(plan);
                        s.push_state = TaskState::Idle;
                    }
                    Err(e) => s.push_state = TaskState::Failed(e),
                }
                s.run_next_queued_fix();
            })
        });
    }

    pub fn request_commit_patch(&mut self, sha: String) {
        let (Some(wt), Some(w), Some(plan)) = (self.worktree(), self.services.worktrees.clone(), &mut self.push_review) else { return };
        if plan.patches.contains_key(&sha) || !plan.commits.iter().any(|c| c.sha == sha) {
            return;
        }
        plan.patches.insert(sha.clone(), None);
        let env = self.env();
        self.spawner.spawn(move || {
            let r = w.commit_diff(&wt, &sha).map(|p| String::from_utf8_lossy(&p).into_owned());
            with_pr(&env.pr_ref, move |s| {
                if let Some(p) = s.push_review.as_mut().and_then(|p| p.patches.get_mut(&sha)) {
                    *p = Some(r);
                }
            })
        });
    }

    pub fn push(&mut self, done: impl FnOnce(&mut PRStore, bool) + Send + 'static) {
        let (Some(wt), Some(w), Some(plan)) = (self.worktree(), self.services.worktrees.clone(), self.push_review.take()) else {
            done(self, false);
            return;
        };
        if let Some(reason) = self.push_disabled_reason() {
            self.push_state = TaskState::Failed(reason);
            done(self, false);
            return;
        }
        self.push_state = TaskState::Running("Pushing the confirmed commit…".into());
        let env = self.env();
        self.spawner.spawn(move || {
            let r = (|| {
                let detail = env.github.pull_request(&env.pr_ref).map_err(String::from)?;
                if detail.revision() != plan.revision || detail.head_repo_name_with_owner.as_deref() != Some(&plan.repository)
                    || detail.head_ref_name != plan.branch || !detail.can_push_fixes()
                {
                    return Err("The PR destination, revision or permissions changed. Refresh and review the commits again.".into());
                }
                if w.head_sha(&wt)? != plan.sha {
                    return Err("Local HEAD changed. Review the commits again before pushing.".into());
                }
                w.push(&wt, &detail, &plan.sha)
            })();
            with_pr(&env.pr_ref, move |s| {
                match r {
                    Ok(()) => {
                        s.push_sent = true;
                        s.push_state = TaskState::Idle;
                        let n = plan.commits.len();
                        s.banner = Some(format!("Pushed {n} commit{} to {}:{}", if n == 1 { "" } else { "s" }, plan.repository, plan.branch));
                        s.refresh();
                        done(s, true);
                    }
                    Err(e) => {
                        s.push_state = TaskState::Failed(e);
                        done(s, false);
                    }
                }
                s.run_next_queued_fix();
            })
        });
    }

    pub fn rebase_onto_remote(&mut self) {
        let (Some(wt), Some(w)) = (self.worktree(), self.services.worktrees.clone()) else { return };
        if self.checkout_updating || self.is_fix_running("") || self.push_state.is_running() {
            self.banner = Some("Wait for the current checkout operation before rebasing.".into());
            return;
        }
        self.checkout_updating = true;
        let env = self.env();
        self.spawner.spawn(move || {
            let r = w.rebase_onto_remote(&wt);
            with_pr(&env.pr_ref, move |s| {
                s.checkout_updating = false;
                match r {
                    Ok(()) => s.refresh_git_state(false),
                    Err(e) => s.banner = Some(format!("Rebase failed (aborted): {e}")),
                }
                s.run_next_queued_fix();
            })
        });
    }

    pub fn can_push(&self) -> bool {
        self.push_disabled_reason().is_none()
    }

    pub fn push_disabled_reason(&self) -> Option<String> {
        let Some(d) = &self.detail else { return Some("Not loaded".into()) };
        if !d.can_push_fixes() {
            return Some("Unknown push destination or missing write access to the PR branch.".into());
        }
        if !self.review_revision_ready() {
            return Some("Refresh the pull request before reviewing a push.".into());
        }
        if self.checkout_updating || self.is_fix_running("") || self.review_mutation_running() {
            return Some("Wait for the current checkout or review operation.".into());
        }
        None
    }

    // MARK: - Persistence

    pub fn is_busy(&self) -> bool {
        self.spawner.is_busy() || !self.ai_cancellations.is_empty()
            || self.controllers.values().any(|c| c.is_running() || c.draft_state.is_running())
    }

    pub fn save_review_draft(&self) -> Result<(), String> {
        if let (_, Some(e)) = self.services.store.write_status(&self.pr_ref) {
            return Err(e);
        }
        self.persist();
        self.services.store.flush_pr(&self.pr_ref);
        self.services.store.write_status(&self.pr_ref).1.map_or(Ok(()), Err)
    }

    pub fn persist(&self) {
        let mut ds: Vec<DiscussThread> = self.discuss_threads.values().cloned().collect();
        ds.sort_by_key(|d| d.created_at);
        let mut findings: Vec<AIFinding> = self.findings.values().cloned().collect();
        findings.sort_by(|a, b| a.id.cmp(&b.id));
        let state = PRLocalState {
            discuss_threads: ds,
            fix_requests: self.fix_requests.clone(),
            summary: self.summary.clone(),
            pre_review: (self.findings_head_sha.is_some() || !findings.is_empty()).then(|| PreReviewResult {
                findings,
                head_sha: self.findings_head_sha.clone(),
                run: self.findings_run.clone(),
                created_at: self.findings_created_at,
            }),
            ai_cache: self.ai_cache.clone(),
            last_seen_head: self.detail.as_ref().map(|d| d.head_oid.clone()),
            review_order: self.custom_review_order.clone(),
            review_drafts: self.composers.values().map(|c| ReviewDraft {
                id: c.id.clone(), kind: c.kind.clone(), text: c.text.clone(), revision: c.revision.clone(),
                anchor_lines: c.anchor_lines.clone(), origin: c.origin.clone(),
            }).collect(),
            review_body: self.review_body.clone(),
            conversation_comment: self.conversation_comment.clone(),
            discuss_inputs: self.controllers.iter().filter(|(_, c)| !c.input.is_empty())
                .map(|(id, c)| (id.clone(), c.input.clone())).collect(),
            review_body_revision: self.review_body_revision.clone(),
            review_event: self.review_event,
            pending_review: self.pending_review.clone(),
        };
        self.services.store.save(&self.pr_ref, state);
    }

    pub fn update_discuss_thread(&mut self, t: DiscussThread) {
        self.discuss_threads.insert(t.id.clone(), t);
        self.persist();
    }

    pub fn findings_are_outdated(&self) -> bool {
        self.detail.as_ref().is_some_and(|d| match &self.findings_run {
            Some(run) => !run.key.matches_revision(d),
            None => self.findings_head_sha.as_ref().is_some_and(|h| *h != d.head_oid) || !self.findings.is_empty(),
        })
    }

    /// Routes a Claude session's output to its Discuss controller.
    pub fn handle_session_output(&mut self, thread_id: &str, token: &str, out: SessionOutput) {
        let Some(mut c) = self.controllers.remove(thread_id) else { return };
        c.handle(self, token, out);
        self.controllers.insert(thread_id.to_string(), c);
        self.run_next_queued_fix();
    }
}

/// Integrity check for incomplete API responses. The compare request pins the content.
pub fn diff_matches(diff: &DiffSet, detail: &PRDetail) -> bool {
    if diff.files.len() as i64 != detail.changed_files {
        return false;
    }
    if detail.files.len() as i64 != detail.changed_files {
        return true;
    }
    let a: HashSet<&str> = diff.files.iter().map(|f| f.path()).collect();
    let b: HashSet<&str> = detail.files.iter().map(|f| f.path.as_str()).collect();
    a == b
}

pub fn floor_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}
