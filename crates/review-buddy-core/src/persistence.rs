//! JSON-file persistence under the data dir (`~/Library/Application Support/ReviewBuddy`
//! on macOS). File names, JSON keys and date format match the Swift app so existing files
//! keep loading. PR state writes are atomic, debounced and coalesced on a background thread.

use crate::ai::{Action, Profile, ProfileChoice, SavedProfile};
use crate::diff::layout::DiffViewMode;
use crate::git::storage::{
    DEFAULT_STORAGE_REPO_LIMIT_BYTES, DEFAULT_STORAGE_RETENTION_DAYS, MAX_STORAGE_REPO_LIMIT_BYTES,
    MAX_STORAGE_RETENTION_DAYS, MIN_STORAGE_REPO_LIMIT_BYTES, MIN_STORAGE_RETENTION_DAYS,
};
use crate::highlight::theme::{ImportedTheme, ThemeChoice, MAX_IMPORTED_THEMES};
use crate::language::{AiResponseLanguage, InterfaceLanguage, Language};
use crate::models::{AISummary, CodeAnchor, DiscussThread, FixRequest, FixStatus, PRRef, PreReviewResult, ReviewEvent, ReviewRevision};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Default delay before a PR state save hits the disk.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(400);

pub const CODE_SIZE_RANGE: std::ops::RangeInclusive<f64> = 9.0..=24.0;
pub const CODE_LINE_HEIGHT_RANGE: std::ops::RangeInclusive<f64> = 1.2..=2.5;

/// Preferred widths in logical points. None keeps the window's default for a panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SidebarWidths {
    pub inbox: Option<u16>,
    pub files: Option<u16>,
    pub discuss: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub interface_language: InterfaceLanguage,
    pub ai_response_language: AiResponseLanguage,
    pub pinned_repos: Vec<String>,
    /// `owner/repo` → path of the user's local clone.
    pub repo_clones: HashMap<String, String>,
    pub view_mode: DiffViewMode,
    pub sidebar_widths: SidebarWidths,
    pub auto_summarize: bool,
    /// Run the AI pre-review automatically when a PR has at most this many changed lines (0 = never).
    pub auto_pre_review_max_lines: i64,
    pub claude_model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_profile: Option<ProfileChoice>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub ai_actions: HashMap<Action, ProfileChoice>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ai_profiles: Vec<SavedProfile>,
    pub notify_on_review_requests: bool,
    pub large_file_threshold: i64,
    pub font_size: f64,
    /// None uses the same system font (or bundled fallback) as older versions.
    pub code_font_face: Option<String>,
    pub code_font_style: Option<String>,
    pub code_line_height: f64,
    pub diff_theme: ThemeChoice,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub imported_diff_themes: Vec<ImportedTheme>,
    pub hide_whitespace: bool,
    /// Remove expired managed checkouts in the background.
    pub storage_auto_cleanup: bool,
    /// Days an unused managed checkout is kept before automatic cleanup.
    pub storage_retention_days: u32,
    /// Size limit for the managed `repos/` cache.
    pub storage_repo_limit_bytes: u64,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            interface_language: InterfaceLanguage::default(),
            ai_response_language: AiResponseLanguage::default(),
            pinned_repos: Vec::new(),
            repo_clones: HashMap::new(),
            view_mode: DiffViewMode::Unified,
            sidebar_widths: SidebarWidths::default(),
            auto_summarize: false,
            auto_pre_review_max_lines: 0,
            claude_model: String::new(),
            ai_profile: None,
            ai_actions: HashMap::new(),
            ai_profiles: Vec::new(),
            notify_on_review_requests: true,
            large_file_threshold: 2000,
            font_size: 12.0,
            code_font_face: None,
            code_font_style: None,
            code_line_height: 1.65,
            diff_theme: ThemeChoice::Default,
            imported_diff_themes: Vec::new(),
            hide_whitespace: false,
            storage_auto_cleanup: true,
            storage_retention_days: DEFAULT_STORAGE_RETENTION_DAYS,
            storage_repo_limit_bytes: DEFAULT_STORAGE_REPO_LIMIT_BYTES,
        }
    }
}

impl AppSettings {
    pub fn resolved_ai_language(&self) -> Option<Language> {
        self.ai_response_language.resolve(self.interface_language)
    }

    pub fn code_size(&self) -> f64 {
        bounded_number(self.font_size, CODE_SIZE_RANGE, 12.0)
    }

    pub fn code_spacing(&self) -> f64 {
        bounded_number(self.code_line_height, CODE_LINE_HEIGHT_RANGE, 1.65)
    }

    pub fn global_ai_profile(&self) -> Profile {
        self.ai_profile.as_ref().and_then(|choice| self.resolve_ai_profile(choice)).cloned().unwrap_or_else(|| {
            let legacy_model = self.claude_model.trim();
            Profile { model: (!legacy_model.is_empty()).then(|| legacy_model.to_string()), ..Profile::default() }
        })
    }

    pub fn profile(&self, action: Action, invocation: Option<&ProfileChoice>) -> Profile {
        invocation.and_then(|choice| self.resolve_ai_profile(choice))
            .or_else(|| self.ai_actions.get(&action).and_then(|choice| self.resolve_ai_profile(choice)))
            .cloned()
            .unwrap_or_else(|| self.global_ai_profile())
    }

    pub fn resolve_ai_profile<'a>(&'a self, choice: &'a ProfileChoice) -> Option<&'a Profile> {
        match choice {
            ProfileChoice::Saved(id) => self.saved_ai_profile(id).map(|p| &p.profile),
            ProfileChoice::Custom(profile) => Some(profile),
        }
    }

    pub fn saved_ai_profile(&self, id: &str) -> Option<&SavedProfile> {
        self.ai_profiles.iter().find(|p| p.id == id)
    }

    pub fn add_ai_profile(&mut self, name: String, profile: Profile) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.ai_profiles.push(SavedProfile { id: id.clone(), name, profile });
        id
    }

    pub fn remove_ai_profile(&mut self, id: &str) {
        let references = |choice: &ProfileChoice| matches!(choice, ProfileChoice::Saved(other) if other == id);
        let Some(profile) = self.saved_ai_profile(id).map(|entry| entry.profile.clone()) else { return };
        // Keep the configured defaults working when the preset they refer to is removed.
        if self.ai_profile.as_ref().is_some_and(references) {
            self.ai_profile = Some(profile.clone().into());
        }
        for choice in self.ai_actions.values_mut().filter(|choice| references(choice)) {
            *choice = profile.clone().into();
        }
        self.ai_profiles.retain(|entry| entry.id != id);
    }

    pub fn local_clone(&self, name_with_owner: &str) -> Option<PathBuf> {
        self.repo_clones.get(name_with_owner).map(PathBuf::from)
    }

    /// Tolerant decoding so new settings never wipe old ones: each field that is missing or
    /// malformed falls back to its default on its own. Fails only when `v` isn't an object.
    pub fn from_value(v: &Value) -> Option<AppSettings> {
        let obj = v.as_object()?;
        fn field<T: DeserializeOwned>(obj: &Map<String, Value>, key: &str, default: T) -> T {
            obj.get(key).and_then(|v| T::deserialize(v).ok()).unwrap_or(default)
        }
        let d = AppSettings::default();
        Some(AppSettings {
            interface_language: field(obj, "interfaceLanguage", d.interface_language),
            ai_response_language: field(obj, "aiResponseLanguage", d.ai_response_language),
            pinned_repos: field(obj, "pinnedRepos", d.pinned_repos),
            repo_clones: field(obj, "repoClones", d.repo_clones),
            view_mode: field(obj, "viewMode", d.view_mode),
            sidebar_widths: field(obj, "sidebarWidths", d.sidebar_widths),
            auto_summarize: field(obj, "autoSummarize", d.auto_summarize),
            auto_pre_review_max_lines: field(obj, "autoPreReviewMaxLines", d.auto_pre_review_max_lines),
            claude_model: field(obj, "claudeModel", d.claude_model),
            ai_profile: field(obj, "aiProfile", d.ai_profile),
            ai_actions: field(obj, "aiActions", d.ai_actions),
            ai_profiles: field(obj, "aiProfiles", d.ai_profiles),
            notify_on_review_requests: field(obj, "notifyOnReviewRequests", d.notify_on_review_requests),
            large_file_threshold: field(obj, "largeFileThreshold", d.large_file_threshold),
            font_size: bounded_number(field(obj, "fontSize", d.font_size), CODE_SIZE_RANGE, d.font_size),
            code_font_face: field::<Option<String>>(obj, "codeFontFace", None).filter(|s| !s.trim().is_empty()),
            code_font_style: field::<Option<String>>(obj, "codeFontStyle", None).filter(|s| !s.trim().is_empty()),
            code_line_height: bounded_number(field(obj, "codeLineHeight", d.code_line_height), CODE_LINE_HEIGHT_RANGE, d.code_line_height),
            diff_theme: field(obj, "diffTheme", d.diff_theme),
            imported_diff_themes: field::<Vec<ImportedTheme>>(obj, "importedDiffThemes", Vec::new())
                .into_iter().take(MAX_IMPORTED_THEMES).collect(),
            hide_whitespace: field(obj, "hideWhitespace", d.hide_whitespace),
            storage_auto_cleanup: field(obj, "storageAutoCleanup", d.storage_auto_cleanup),
            storage_retention_days: field(obj, "storageRetentionDays", d.storage_retention_days)
                .clamp(MIN_STORAGE_RETENTION_DAYS, MAX_STORAGE_RETENTION_DAYS),
            storage_repo_limit_bytes: field(
                obj,
                "storageRepoLimitBytes",
                d.storage_repo_limit_bytes,
            )
            .clamp(MIN_STORAGE_REPO_LIMIT_BYTES, MAX_STORAGE_REPO_LIMIT_BYTES),
        })
    }
}

fn bounded_number(value: f64, range: std::ops::RangeInclusive<f64>, default: f64) -> f64 {
    if value.is_finite() { value.clamp(*range.start(), *range.end()) } else { default }
}

impl<'de> Deserialize<'de> for AppSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(deserializer)?;
        AppSettings::from_value(&v).ok_or_else(|| serde::de::Error::custom("settings must be a JSON object"))
    }
}

/// Everything Review Buddy remembers about one PR.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PRLocalState {
    pub discuss_threads: Vec<DiscussThread>,
    pub fix_requests: Vec<FixRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<AISummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_review: Option<PreReviewResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ai_cache: Vec<CachedAiResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_head: Option<String>,
    /// Files the user chose to review first, in order; `None` follows the AI reading order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_order: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review_drafts: Vec<ReviewDraft>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub review_body: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub conversation_comment: String,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub discuss_inputs: HashMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_body_revision: Option<ReviewRevision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_event: Option<ReviewEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_review: Option<PendingReview>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewDraftKind {
    NewThread(CodeAnchor),
    Reply { thread_id: String },
    Edit { thread_id: String, comment_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewDraft {
    pub id: String,
    pub kind: ReviewDraftKind,
    pub text: String,
    pub revision: Option<ReviewRevision>,
    pub anchor_lines: Vec<String>,
    pub origin: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingReview {
    pub id: String,
    pub revision: ReviewRevision,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CachedAiResult {
    Summary(AISummary),
    PreReview(PreReviewResult),
}

impl CachedAiResult {
    pub fn run(&self) -> Option<&crate::ai::RunStamp> {
        match self {
            Self::Summary(r) => r.run.as_ref(),
            Self::PreReview(r) => r.run.as_ref(),
        }
    }
}

#[derive(Default)]
struct State {
    cache: HashMap<String, PRLocalState>,
    /// storage key → when its debounced write is due.
    pending: HashMap<String, (Instant, u64)>,
    version: u64,
    errors: HashMap<String, String>,
    shutdown: bool,
}

struct Shared {
    root: PathBuf,
    state: Mutex<State>,
    wake: Condvar,
    /// Held while snapshotting and writing PR files, so an older snapshot can never land
    /// on disk after a newer one.
    write_lock: Mutex<()>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pr_path(&self, key: &str) -> PathBuf {
        self.root.join("prs").join(format!("{key}.json"))
    }

    /// Writes the pending entries due by `now` (all of them when `None`).
    fn write_pending(&self, now: Option<Instant>, only: Option<&str>) {
        let _w = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let batch: Vec<_> = {
            let st = self.lock();
            st.pending.iter().filter(|(key, (due, _))| only.is_none_or(|k| k == key.as_str()) && now.is_none_or(|n| *due <= n))
                .map(|(key, (_, version))| (key.clone(), *version, st.cache[key].clone()))
                .collect()
        };
        for (key, version, state) in batch {
            let result = encode_sorted(&state).and_then(|data| write_atomic(&self.pr_path(&key), &data));
            let mut st = self.lock();
            let still_current = st.pending[&key].1 == version;
            match result {
                Ok(()) if still_current => {
                    st.pending.remove(&key);
                    st.errors.remove(&key);
                    st.cache.remove(&key);
                }
                Ok(()) => {}
                Err(e) => {
                    st.errors.insert(key.clone(), e.to_string());
                    if still_current {
                        st.pending.insert(key, (Instant::now() + Duration::from_secs(2), version));
                    }
                }
            }
        }
    }

    fn run_writer(self: Arc<Self>) {
        loop {
            {
                let mut st = self.lock();
                loop {
                    if st.shutdown {
                        return;
                    }
                    let now = Instant::now();
                    match st.pending.values().map(|(due, _)| *due).min() {
                        Some(due) if due <= now => break,
                        Some(due) => st = self.wake.wait_timeout(st, due - now).unwrap_or_else(|e| e.into_inner()).0,
                        None => st = self.wake.wait(st).unwrap_or_else(|e| e.into_inner()),
                    }
                }
            }
            self.write_pending(Some(Instant::now()), None);
        }
    }
}

/// JSON-file persistence. Thread-safe: share it through an `Arc`. PR state is cached in
/// memory; saves are debounced and written by a background thread. Dropping the store
/// flushes pending writes.
pub struct LocalStore {
    shared: Arc<Shared>,
}

impl Default for LocalStore {
    fn default() -> Self {
        LocalStore::new(LocalStore::default_root())
    }
}

impl LocalStore {
    pub fn default_root() -> PathBuf {
        dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("ReviewBuddy")
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let _ = std::fs::create_dir_all(root.join("prs"));
        let shared = Arc::new(Shared {
            root,
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            write_lock: Mutex::new(()),
        });
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("local-store-writer".into())
            .spawn(move || worker.run_writer())
            .expect("spawn local store writer thread");
        LocalStore { shared }
    }

    pub fn root(&self) -> &Path {
        &self.shared.root
    }

    fn settings_path(&self) -> PathBuf {
        self.shared.root.join("settings.json")
    }

    /// Settings from disk; defaults when the file is missing or unreadable.
    pub fn load_settings(&self) -> AppSettings {
        std::fs::read(self.settings_path())
            .ok()
            .and_then(|d| serde_json::from_slice::<Value>(&d).ok())
            .and_then(|v| AppSettings::from_value(&v))
            .unwrap_or_default()
    }

    /// Writes settings now (atomically).
    pub fn save_settings(&self, s: &AppSettings) -> io::Result<()> {
        write_atomic(&self.settings_path(), &encode_sorted(s)?)
    }

    /// The PR’s pending state, or its last saved copy.
    pub fn load(&self, pr: &PRRef) -> PRLocalState {
        let _w = self.shared.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.load_local(&pr.storage_key())
    }

    fn load_local(&self, key: &str) -> PRLocalState {
        if let Some(c) = self.shared.lock().cache.get(key) {
            return c.clone();
        }
        let mut from_disk = std::fs::read(self.shared.pr_path(key))
            .ok()
            .and_then(|d| serde_json::from_slice::<PRLocalState>(&d).ok())
            .unwrap_or_default();
        for fix in &mut from_disk.fix_requests {
            if fix.status == FixStatus::Running {
                fix.status = FixStatus::Failed;
                fix.error = Some("Interrupted".into());
            }
        }
        // A save may have landed while reading; it wins.
        self.shared.lock().cache.get(key).cloned().unwrap_or(from_disk)
    }

    /// Saves after [`DEFAULT_DEBOUNCE`], coalescing bursts (e.g. streaming transcript updates).
    pub fn save(&self, pr: &PRRef, state: PRLocalState) {
        self.save_with_debounce(pr, state, DEFAULT_DEBOUNCE);
    }

    pub fn save_with_debounce(&self, pr: &PRRef, state: PRLocalState, debounce: Duration) {
        let key = pr.storage_key();
        let mut st = self.shared.lock();
        st.cache.insert(key.clone(), state);
        st.version += 1;
        let version = st.version;
        st.pending.insert(key, (Instant::now() + debounce, version));
        drop(st);
        self.shared.wake.notify_all();
    }

    /// Loads, mutates and saves (debounced) the PR's state.
    pub fn update(&self, pr: &PRRef, body: impl FnOnce(&mut PRLocalState)) {
        let _w = self.shared.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let key = pr.storage_key();
        let mut s = self.load_local(&key);
        let mut st = self.shared.lock();
        // Re-read under the lock so concurrent updates don't lose each other's changes.
        if let Some(c) = st.cache.get(&key) {
            s = c.clone();
        }
        body(&mut s);
        st.cache.insert(key.clone(), s);
        st.version += 1;
        let version = st.version;
        st.pending.insert(key, (Instant::now() + DEFAULT_DEBOUNCE, version));
        drop(st);
        self.shared.wake.notify_all();
    }

    /// Writes every pending save now.
    pub fn flush(&self) {
        self.shared.write_pending(None, None);
    }

    pub fn flush_pr(&self, pr: &PRRef) {
        self.shared.write_pending(None, Some(&pr.storage_key()));
    }

    pub fn write_status(&self, pr: &PRRef) -> (bool, Option<String>) {
        let st = self.shared.lock();
        let key = pr.storage_key();
        (st.pending.contains_key(&key), st.errors.get(&key).cloned())
    }

    pub fn write_error(&self) -> Option<String> {
        self.shared.lock().errors.values().next().cloned()
    }

    pub fn retry(&self, pr: &PRRef) {
        if let Some((due, _)) = self.shared.lock().pending.get_mut(&pr.storage_key()) {
            *due = Instant::now();
        }
        self.shared.wake.notify_all();
    }
}

impl Drop for LocalStore {
    fn drop(&mut self) {
        self.flush();
        self.shared.lock().shutdown = true;
        self.shared.wake.notify_all();
    }
}

/// JSON with object keys sorted at every level, like Swift's `.sortedKeys`.
fn encode_sorted<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let v = serde_json::to_value(value).map_err(io::Error::other)?;
    serde_json::to_vec(&sort_keys(v)).map_err(io::Error::other)
}

fn sort_keys(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut entries: Vec<(String, Value)> = m.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().map(|(k, v)| (k, sort_keys(v))).collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(sort_keys).collect()),
        other => other,
    }
}

/// Writes to a temp file next to `path`, then renames it into place.
fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let res = (|| {
        let mut file = std::fs::OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new() -> Self {
            TempRoot(std::env::temp_dir().join(format!("rb-store-{}", uuid::Uuid::new_v4())))
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn summary(s: &str) -> AISummary {
        serde_json::from_value(serde_json::json!({ "summary": s, "readingOrder": [], "risks": [] })).unwrap()
    }

    #[test]
    fn settings_round_trip() {
        let root = TempRoot::new();
        let store = LocalStore::new(&root.0);
        assert_eq!(store.load_settings(), AppSettings::default());
        let s = AppSettings {
            interface_language: InterfaceLanguage::Russian,
            ai_response_language: AiResponseLanguage::English,
            pinned_repos: vec!["o/r".into()],
            repo_clones: HashMap::from([("o/r".into(), "/code/r".into())]),
            view_mode: DiffViewMode::Split,
            claude_model: "opus".into(),
            font_size: 15.5,
            code_font_face: Some("Menlo".into()),
            code_font_style: Some("Bold Italic".into()),
            code_line_height: 1.8,
            storage_auto_cleanup: false,
            storage_retention_days: 14,
            storage_repo_limit_bytes: 2 * 1024 * 1024 * 1024,
            ..Default::default()
        };
        store.save_settings(&s).unwrap();
        assert_eq!(LocalStore::new(&root.0).load_settings(), s);
        assert_eq!(s.local_clone("o/r"), Some(PathBuf::from("/code/r")));
        assert_eq!(s.local_clone("x/y"), None);

        // camelCase keys, sorted.
        let text = std::fs::read_to_string(root.0.join("settings.json")).unwrap();
        assert!(
            text.starts_with(r#"{"aiResponseLanguage":"english","autoPreReviewMaxLines":0,"autoSummarize":false,"claudeModel":"opus","#),
            "{text}"
        );
        assert!(text.contains(r#""viewMode":"split""#));
        assert!(text.contains(r#""interfaceLanguage":"russian""#));
    }

    #[test]
    fn failed_write_preserves_the_latest_snapshot_and_can_retry() {
        let root = TempRoot::new();
        let store = LocalStore::new(&root.0);
        let pr = PRRef::new("o", "r", 1);
        let dir = root.0.join("prs");
        std::fs::remove_dir(&dir).unwrap();
        std::fs::write(&dir, "not a directory").unwrap();

        store.save(&pr, PRLocalState { review_body: "first".into(), ..Default::default() });
        store.flush();
        let (pending, error) = store.write_status(&pr);
        assert!(pending && error.is_some());
        assert_eq!(store.load(&pr).review_body, "first");
        store.update(&pr, |s| s.review_body = "latest".into());

        std::fs::remove_file(dir).unwrap();
        store.retry(&pr);
        let deadline = Instant::now() + Duration::from_secs(2);
        while store.write_status(&pr).0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(store.write_status(&pr), (false, None));
        assert_eq!(LocalStore::new(&root.0).load(&pr).review_body, "latest");
    }

    #[test]
    fn tolerant_settings_decoding() {
        let root = TempRoot::new();
        let store = LocalStore::new(&root.0);
        let path = root.0.join("settings.json");
        std::fs::write(&path, r#"{"pinnedRepos":["a/b"],"viewMode":"bogus","fontSize":"big","interfaceLanguage":"unknown","aiResponseLanguage":[],"futureKey":1}"#).unwrap();
        let s = store.load_settings();
        assert_eq!(s.pinned_repos, vec!["a/b".to_string()]);
        assert_eq!(s.view_mode, DiffViewMode::Unified);
        assert_eq!(s.font_size, 12.0);
        assert_eq!(s.large_file_threshold, 2000);
        assert_eq!(s.interface_language, InterfaceLanguage::System);
        assert_eq!(s.ai_response_language, AiResponseLanguage::Automatic);
        assert!(s.notify_on_review_requests);
        // Through serde too.
        let s2: AppSettings = serde_json::from_str(r#"{"hideWhitespace":true,"fontSize":14}"#).unwrap();
        assert!(s2.hide_whitespace && s2.font_size == 14.0);
        assert_eq!((s2.code_font_face, s2.code_font_style, s2.code_line_height), (None, None, 1.65));
        let clamped: AppSettings = serde_json::from_str(r#"{"storageAutoCleanup":false,"storageRetentionDays":0,"storageRepoLimitBytes":1}"#).unwrap();
        assert!(!clamped.storage_auto_cleanup);
        assert_eq!(clamped.storage_retention_days, MIN_STORAGE_RETENTION_DAYS);
        assert_eq!(clamped.storage_repo_limit_bytes, MIN_STORAGE_REPO_LIMIT_BYTES);
        let defaults: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(defaults.storage_auto_cleanup);
        assert_eq!(defaults.storage_retention_days, DEFAULT_STORAGE_RETENTION_DAYS);
        assert_eq!(defaults.storage_repo_limit_bytes, DEFAULT_STORAGE_REPO_LIMIT_BYTES);
        let s3: AppSettings = serde_json::from_str(r#"{"fontSize":999,"codeFontFace":[],"codeFontStyle":" ","codeLineHeight":-4}"#).unwrap();
        assert_eq!((s3.code_size(), s3.code_spacing()), (24.0, 1.2));
        assert!(s3.code_font_face.is_none() && s3.code_font_style.is_none());
        let s4: AppSettings = serde_json::from_str(r#"{"codeLineHeight":"large","codeFontFace":"Unknown","codeFontStyle":1}"#).unwrap();
        assert_eq!(s4.code_font_face.as_deref(), Some("Unknown"));
        assert!(s4.code_font_style.is_none());
        assert_eq!(s4.code_spacing(), 1.65);
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(store.load_settings(), AppSettings::default());
        std::fs::write(&path, "[1,2]").unwrap();
        assert_eq!(store.load_settings(), AppSettings::default());
    }

    #[test]
    fn pr_state_debounce_flush_and_update() {
        let root = TempRoot::new();
        let pr = PRRef::new("o", "r", 7);
        let file = root.0.join("prs/o__r__7.json");
        let store = LocalStore::new(&root.0);
        assert_eq!(store.load(&pr), PRLocalState::default());

        let st = PRLocalState { last_seen_head: Some("abc".into()), ..Default::default() };
        store.save_with_debounce(&pr, st, Duration::from_secs(30));
        assert_eq!(store.load(&pr).last_seen_head.as_deref(), Some("abc"), "cache serves unsaved state");
        assert!(!file.exists(), "write is debounced");
        store.flush();
        assert!(file.exists());
        assert_eq!(LocalStore::new(&root.0).load(&pr).last_seen_head.as_deref(), Some("abc"));
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, r#"{"discussThreads":[],"fixRequests":[],"lastSeenHead":"abc"}"#);

        store.update(&pr, |s| s.summary = Some(summary("S")));
        assert_eq!(store.load(&pr).summary.map(|s| s.summary).as_deref(), Some("S"));
        assert_eq!(store.load(&pr).last_seen_head.as_deref(), Some("abc"));
        // Default debounce eventually writes.
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(LocalStore::new(&root.0).load(&pr).summary.map(|s| s.summary).as_deref(), Some("S"));
    }

    #[test]
    fn coalesces_bursts() {
        let root = TempRoot::new();
        let pr = PRRef::new("o", "r", 8);
        let store = LocalStore::new(&root.0);
        for i in 0..50 {
            let st = PRLocalState { last_seen_head: Some(format!("h{i}")), ..Default::default() };
            store.save_with_debounce(&pr, st, Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(LocalStore::new(&root.0).load(&pr).last_seen_head.as_deref(), Some("h49"));
    }

    #[test]
    fn drop_flushes_and_store_is_shareable() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<LocalStore>();
        let root = TempRoot::new();
        let pr = PRRef::new("o", "r", 9);
        let store = Arc::new(LocalStore::new(&root.0));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let store = Arc::clone(&store);
                let pr = pr.clone();
                std::thread::spawn(move || {
                    store.update(&pr, |s| s.review_order.get_or_insert_with(Vec::new).push(format!("f{i}")))
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        drop(store);
        let loaded = LocalStore::new(&root.0).load(&pr);
        assert_eq!(loaded.review_order.map(|o| o.len()), Some(8));
    }

    #[test]
    fn loads_swift_written_state() {
        let root = TempRoot::new();
        std::fs::create_dir_all(root.0.join("prs")).unwrap();
        std::fs::write(
            root.0.join("prs/o__r__3.json"),
            r#"{"discussThreads":[],"fixRequests":[],"lastSeenHead":"h","reviewOrder":["a.swift"],"summary":{"readingOrder":[],"risks":[],"summary":"S"}}"#,
        )
        .unwrap();
        let s = LocalStore::new(&root.0).load(&PRRef::new("o", "r", 3));
        assert_eq!(s.review_order, Some(vec!["a.swift".to_string()]));
        assert_eq!(s.summary.map(|s| s.summary).as_deref(), Some("S"));
    }
}
