//! Dependency container shared by all stores, and the traits that let tests swap
//! git and claude for fakes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::sync::atomic::{AtomicBool, Ordering};

use review_buddy_core::ai::{self, Action, Effort, Model, Profile, Provider, ProviderAdapter, ProviderError};
use review_buddy_core::git::process::ToolLocator;
use review_buddy_core::git::storage::{StorageCleanupOptions, StorageCleanupReport};
use review_buddy_core::git::worktree::{CommitInfo, Worktree, WorktreeManager};
use review_buddy_core::github::client::{GHTokenProvider, GitHubAPI, GitHubClient};
use review_buddy_core::persistence::{AppSettings, LocalStore};
use review_buddy_core::PRDetail;

use crate::rt::Wake;

pub type GitResult<T> = Result<T, String>;

/// Git operations the stores need; `WorktreeManager` in production, fakes in tests.
pub trait WorktreeProviding: Send + Sync {
    fn ensure_worktree(&self, pr: &PRDetail, local_clone: Option<&Path>) -> GitResult<Worktree>;
    fn fetch_pr(&self, repo_dir: &Path, pr: &PRDetail) -> GitResult<()>;
    fn local_commits(&self, wt: &Worktree) -> GitResult<Vec<CommitInfo>>;
    fn commits_between(&self, wt: &Worktree, from: &str, to: &str) -> GitResult<Vec<CommitInfo>>;
    fn remote_ahead(&self, wt: &Worktree) -> GitResult<usize>;
    fn rebase_onto_remote(&self, wt: &Worktree) -> GitResult<()>;
    fn push(&self, wt: &Worktree, pr: &PRDetail, confirmed_sha: &str) -> GitResult<()>;
    fn diff(&self, repo_dir: &Path, base: &str, head: &str) -> GitResult<Vec<u8>>;
    fn diff_path(&self, repo_dir: &Path, from: &str, to: &str, path: &str) -> GitResult<Vec<u8>>;
    fn merge_base(&self, repo_dir: &Path, base: &str, head: &str) -> GitResult<String>;
    fn file_contents(&self, repo_dir: &Path, sha: &str, path: &str) -> GitResult<Vec<u8>>;
    fn pending_fix_changes(&self, wt: &Worktree) -> GitResult<String>;
    fn checkout_contains(&self, wt: &Worktree, head: &str) -> GitResult<bool>;
    fn commit_fix(&self, wt: &Worktree, before: &str) -> GitResult<Option<String>>;
    fn head_sha(&self, wt: &Worktree) -> GitResult<String>;
    fn commit_diff(&self, wt: &Worktree, sha: &str) -> GitResult<Vec<u8>>;
    /// The PR's worktree if it already exists on disk (never clones or fetches).
    fn ensure_existing_worktree(&self, pr: &PRDetail, local_clone: Option<&Path>) -> GitResult<Option<Worktree>>;
    fn remove_if_clean(&self, wt: &Worktree, pr_head: &str) -> GitResult<()>;
    fn clean_up_storage(
        &self,
        _options: &StorageCleanupOptions,
        _is_active: &(dyn Fn(&Path) -> bool + Sync),
    ) -> GitResult<StorageCleanupReport> {
        Err("Storage cleanup is unavailable without Git.".into())
    }
}

fn s<T, E: std::fmt::Display>(r: Result<T, E>) -> GitResult<T> {
    r.map_err(|e| e.to_string())
}

impl WorktreeProviding for WorktreeManager {
    fn ensure_worktree(&self, pr: &PRDetail, local_clone: Option<&Path>) -> GitResult<Worktree> {
        s(WorktreeManager::ensure_worktree(self, pr, local_clone))
    }
    fn fetch_pr(&self, repo_dir: &Path, pr: &PRDetail) -> GitResult<()> {
        s(WorktreeManager::fetch_pr(self, repo_dir, pr))
    }
    fn local_commits(&self, wt: &Worktree) -> GitResult<Vec<CommitInfo>> {
        s(WorktreeManager::local_commits(self, wt))
    }
    fn commits_between(&self, wt: &Worktree, from: &str, to: &str) -> GitResult<Vec<CommitInfo>> {
        s(WorktreeManager::commits_between(self, wt, from, to))
    }
    fn remote_ahead(&self, wt: &Worktree) -> GitResult<usize> {
        s(WorktreeManager::remote_ahead(self, wt))
    }
    fn rebase_onto_remote(&self, wt: &Worktree) -> GitResult<()> {
        s(WorktreeManager::rebase_onto_remote(self, wt))
    }
    fn push(&self, wt: &Worktree, pr: &PRDetail, confirmed_sha: &str) -> GitResult<()> {
        s(WorktreeManager::push(self, wt, pr, confirmed_sha))
    }
    fn diff(&self, repo_dir: &Path, base: &str, head: &str) -> GitResult<Vec<u8>> {
        s(WorktreeManager::diff(self, repo_dir, base, head))
    }
    fn diff_path(&self, repo_dir: &Path, from: &str, to: &str, path: &str) -> GitResult<Vec<u8>> {
        s(WorktreeManager::diff_path(self, repo_dir, from, to, path))
    }
    fn merge_base(&self, repo_dir: &Path, base: &str, head: &str) -> GitResult<String> {
        s(WorktreeManager::merge_base(self, repo_dir, base, head))
    }
    fn file_contents(&self, repo_dir: &Path, sha: &str, path: &str) -> GitResult<Vec<u8>> {
        s(WorktreeManager::file_contents(self, repo_dir, sha, path))
    }
    fn pending_fix_changes(&self, wt: &Worktree) -> GitResult<String> {
        s(WorktreeManager::pending_fix_changes(self, wt))
    }
    fn checkout_contains(&self, wt: &Worktree, head: &str) -> GitResult<bool> {
        s(WorktreeManager::checkout_contains(self, wt, head))
    }
    fn commit_fix(&self, wt: &Worktree, before: &str) -> GitResult<Option<String>> {
        s(WorktreeManager::commit_fix(self, wt, before))
    }
    fn head_sha(&self, wt: &Worktree) -> GitResult<String> {
        s(WorktreeManager::head_sha(self, wt))
    }
    fn commit_diff(&self, wt: &Worktree, sha: &str) -> GitResult<Vec<u8>> {
        s(WorktreeManager::commit_diff(self, wt, sha))
    }
    fn ensure_existing_worktree(&self, pr: &PRDetail, local_clone: Option<&Path>) -> GitResult<Option<Worktree>> {
        s(WorktreeManager::ensure_existing_worktree(self, pr, local_clone))
    }
    fn remove_if_clean(&self, wt: &Worktree, pr_head: &str) -> GitResult<()> {
        s(WorktreeManager::remove_if_clean(self, wt, pr_head))
    }
    fn clean_up_storage(
        &self,
        options: &StorageCleanupOptions,
        is_active: &(dyn Fn(&Path) -> bool + Sync),
    ) -> GitResult<StorageCleanupReport> {
        Ok(WorktreeManager::clean_up_storage(self, options, is_active))
    }
}

#[derive(Clone)]
pub enum Catalog {
    Loading,
    Loaded(Vec<Model>),
    Failed(ProviderError),
}

pub struct Services {
    pub github: Arc<dyn GitHubAPI>,
    pub store: Arc<LocalStore>,
    settings: Arc<RwLock<AppSettings>>,
    settings_write: Arc<SettingsWrite>,
    pub worktrees: Option<Arc<dyn WorktreeProviding>>,
    pub adapters: HashMap<Provider, Arc<dyn ProviderAdapter>>,
    catalogs: Arc<RwLock<HashMap<(Provider, PathBuf), Catalog>>>,
    capabilities: Arc<RwLock<HashMap<(Provider, Action), Option<Result<(), ProviderError>>>>>,
}

#[derive(Default)]
struct SettingsWrite {
    pending: AtomicBool,
    lock: Mutex<()>,
}

impl SettingsWrite {
    fn flush(&self, store: &LocalStore, settings: &RwLock<AppSettings>) -> std::io::Result<()> {
        let _write = self.lock.lock().unwrap();
        if !self.pending.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        let snapshot = settings.read().unwrap().clone();
        let result = store.save_settings(&snapshot);
        if result.is_err() {
            self.pending.store(true, Ordering::Release);
        }
        result
    }
}

impl Services {
    pub fn new(
        github: Arc<dyn GitHubAPI>,
        store: Arc<LocalStore>,
        settings: AppSettings,
        worktrees: Option<Arc<dyn WorktreeProviding>>,
        claude_path: Option<String>,
    ) -> Self {
        Services {
            github,
            store,
            settings: Arc::new(RwLock::new(settings)),
            settings_write: Arc::default(),
            worktrees,
            adapters: claude_path.into_iter().map(|path| {
                (Provider::Claude, Arc::new(ai::claude::Adapter::new(path)) as Arc<dyn ProviderAdapter>)
            }).collect(),
            catalogs: Arc::default(),
            capabilities: Arc::default(),
        }
    }

    pub fn live() -> Self {
        let store = Arc::new(LocalStore::default());
        let settings = store.load_settings();
        let auth = Arc::new(GHTokenProvider::default());
        let worktrees = WorktreeManager::new(store.root().to_path_buf())
            .ok()
            .map(|w| w.with_github_auth(auth.clone()))
            .map(|w| Arc::new(w) as Arc<dyn WorktreeProviding>);
        let mut services = Services::new(Arc::new(GitHubClient::with_tokens(auth)), store, settings, worktrees, ToolLocator::find("claude"));
        if let Some(path) = ToolLocator::find("codex") {
            services.adapters.insert(Provider::Codex, Arc::new(ai::codex::Adapter::new(path)));
        }
        if let Some(path) = ToolLocator::find("opencode") {
            services.adapters.insert(Provider::OpenCode, Arc::new(ai::opencode::Adapter::new(path)));
        }
        if let Some(path) = ToolLocator::find("agy") {
            services.adapters.insert(Provider::Antigravity, Arc::new(ai::antigravity::Adapter::new(path)));
        }
        services
    }

    pub fn settings(&self) -> AppSettings {
        self.settings.read().unwrap().clone()
    }

    /// Changes settings and saves them in the background.
    pub fn update_settings(&self, f: impl FnOnce(&mut AppSettings)) {
        f(&mut self.settings.write().unwrap());
        self.save_settings();
    }

    fn save_settings(&self) {
        self.settings_write.pending.store(true, Ordering::Release);
        let store = self.store.clone();
        let settings = self.settings.clone();
        let write = self.settings_write.clone();
        std::thread::spawn(move || {
            let _ = write.flush(&store, &settings);
        });
    }

    pub fn flush_settings(&self) -> std::io::Result<()> {
        self.settings_write.flush(&self.store, &self.settings)
    }

    pub fn local_clone(&self, name_with_owner: &str) -> Option<PathBuf> {
        self.settings.read().unwrap().local_clone(name_with_owner)
    }

    pub fn catalog(&self, provider: Provider, cwd: &Path) -> Option<Catalog> {
        self.catalogs.read().unwrap().get(&(provider, cwd.to_path_buf())).cloned()
    }

    pub fn refresh_catalog(&self, wake: &Wake, provider: Provider, cwd: &Path) {
        let key = (provider, cwd.to_path_buf());
        let Some(adapter) = self.adapters.get(&provider).cloned() else { return };
        {
            let mut catalogs = self.catalogs.write().unwrap();
            if matches!(catalogs.get(&key), Some(Catalog::Loading)) {
                return;
            }
            catalogs.insert(key.clone(), Catalog::Loading);
        }
        let catalogs = self.catalogs.clone();
        let wake = wake.clone();
        std::thread::spawn(move || {
            let state = match adapter.catalog(&key.1) {
                Ok(models) => Catalog::Loaded(models),
                Err(e) => Catalog::Failed(e),
            };
            catalogs.write().unwrap().insert(key, state);
            wake.signal();
        });
    }

    pub fn adapter(&self, provider: Provider) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        self.adapters.get(&provider).cloned().ok_or(ProviderError::NotInstalled)
    }

    pub fn check_action(&self, provider: Provider, action: Action) -> Result<(), ProviderError> {
        let result = self.adapter(provider)?.supports(action);
        self.capabilities.write().unwrap().insert((provider, action), Some(result.clone()));
        result
    }

    /// Capability probes can start a local service. Never run one on the UI thread.
    pub fn action_error(&self, wake: &Wake, provider: Provider, action: Action, refresh: bool) -> Option<ProviderError> {
        let adapter = match self.adapter(provider) {
            Ok(adapter) => adapter,
            Err(error) => return Some(error),
        };
        let key = (provider, action);
        {
            let mut capabilities = self.capabilities.write().unwrap();
            if let Some(status) = capabilities.get(&key) {
                if status.is_none() || !refresh {
                    return status.as_ref().and_then(|r| r.as_ref().err()).cloned();
                }
            }
            capabilities.insert(key, None);
        }
        let capabilities = self.capabilities.clone();
        let wake = wake.clone();
        std::thread::spawn(move || {
            let status = adapter.supports(action);
            capabilities.write().unwrap().insert(key, Some(status));
            wake.signal();
        });
        None
    }

    pub fn validate_selection(&self, profile: &Profile, cwd: &Path) -> Result<(), ProviderError> {
        if profile.model.is_none() && profile.effort.is_none() {
            return Ok(());
        }
        let Catalog::Loaded(models) = self.catalog(profile.provider, cwd)
            .or_else(|| self.catalog(profile.provider, &std::env::temp_dir())).unwrap_or(Catalog::Loading) else {
            // An existing CLI configuration can still be resolved by the provider itself.
            return Ok(());
        };
        let id = profile.model.as_deref().unwrap_or("default");
        let model = models.iter().find(|m| m.id == id).ok_or_else(||
            ProviderError::Unsupported("The selected model is no longer available. Choose another model or the provider default.".into()))?;
        if let Some(level) = &profile.effort {
            if !matches!(&model.effort, Effort::Levels(levels) if levels.contains(level)) {
                return Err(ProviderError::Unsupported("The selected effort is no longer supported. Choose another effort or the provider default.".into()));
            }
        }
        Ok(())
    }
}
