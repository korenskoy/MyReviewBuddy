//! Background storage sizing and cleanup state driven by [`AppState`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use review_buddy_core::git::storage::{
    managed_repo_path, managed_worktree_path, StorageActive, StorageCleanupOptions,
    StorageCleanupReport, StorageUsage,
};

use crate::{app::AppState, rt::job};

pub const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanupTrigger {
    Launch,
    PrClosed,
    Manual,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageCleanupOutcome {
    pub trigger: CleanupTrigger,
    pub report: StorageCleanupReport,
}

#[derive(Clone, Debug, Default)]
pub struct StorageState {
    pub usage: Option<StorageUsage>,
    pub usage_loading: bool,
    pub usage_generation: u64,
    pub cleanup_running: bool,
    pub last_cleanup: Option<StorageCleanupOutcome>,
    pub cleanup_error: Option<String>,
}

impl AppState {
    pub(crate) fn sync_storage_active(&self) {
        let root = self.services.store.root();
        let mut active = StorageActive::default();

        // A PR mapped to a local clone can still hold its previous managed checkout.
        for pr in self.prs.keys() {
            let name = pr.name_with_owner();
            if let Some(path) = managed_repo_path(root, &name) {
                active.repos.insert(path);
            }
            if let Some(path) = managed_worktree_path(root, &name, pr.number) {
                active.worktrees.insert(path);
            }
        }

        *self
            .storage_active
            .write()
            .unwrap_or_else(|error| error.into_inner()) = active;
    }

    pub fn refresh_storage_usage(&mut self) {
        self.storage.usage_generation = self.storage.usage_generation.wrapping_add(1);
        let generation = self.storage.usage_generation;
        let root = self.services.store.root().to_path_buf();
        self.storage.usage_loading = true;
        self.spawner.spawn(move || {
            let usage = review_buddy_core::git::storage::storage_usage(&root);
            job(move |app: &mut AppState| {
                if app.storage.usage_generation == generation {
                    app.storage.usage = Some(usage);
                    app.storage.usage_loading = false;
                }
            })
        });
    }

    /// Starts a non-blocking cleanup. Manual cleanup ignores the retention age
    /// but keeps every safety check; automatic cleanup respects the saved settings.
    pub fn start_storage_cleanup(&mut self, trigger: CleanupTrigger) {
        let settings = self.services.settings();
        if trigger != CleanupTrigger::Manual && !settings.storage_auto_cleanup {
            return;
        }
        if self.storage.cleanup_running {
            return;
        }
        let Some(worktrees) = self.services.worktrees.clone() else {
            if trigger == CleanupTrigger::Manual {
                self.storage.cleanup_error = Some("Storage cleanup requires Git.".into());
            }
            return;
        };
        self.sync_storage_active();
        let active = Arc::clone(&self.storage_active);
        let days = u64::from(settings.storage_retention_days.max(1));
        let retention = Duration::from_secs(days.saturating_mul(SECONDS_PER_DAY));
        let options = if trigger == CleanupTrigger::Manual {
            StorageCleanupOptions::manual(retention, settings.storage_repo_limit_bytes)
        } else {
            StorageCleanupOptions::automatic(retention, settings.storage_repo_limit_bytes)
        };
        self.storage.cleanup_running = true;
        self.storage.cleanup_error = None;
        self.storage.last_cleanup = None;
        self.spawner.spawn(move || {
            let result = worktrees.clean_up_storage(&options, &|path: &Path| {
                active
                    .read()
                    .unwrap_or_else(|error| error.into_inner())
                    .contains(path)
            });
            job(move |app: &mut AppState| {
                app.storage.cleanup_running = false;
                match result {
                    Ok(report) => {
                        app.storage.last_cleanup = Some(StorageCleanupOutcome { trigger, report });
                    }
                    Err(error) => {
                        app.storage.cleanup_error = Some(error);
                    }
                }
                app.refresh_storage_usage();
            })
        });
    }
}

/// Non-blocking launch cleanup; safe to call before the window exists.
/// Disabled in tests so a test can never touch a real user data directory.
pub fn start_on_launch(state: &mut AppState) {
    if cfg!(test) {
        return;
    }
    state.start_storage_cleanup(CleanupTrigger::Launch);
}
