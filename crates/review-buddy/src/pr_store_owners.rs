use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use review_buddy_core::codeowners::CodeOwners;
use review_buddy_core::{DiffSet, FileStatus};

use super::{with_pr, PRStore};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerFilter {
    Owner(String),
    Unowned,
}

#[derive(Default)]
pub struct OwnerMatches {
    pub choices: BTreeMap<String, String>,
    by_path: HashMap<String, HashSet<String>>,
}

impl OwnerMatches {
    fn new(rules: &CodeOwners, diff: &DiffSet) -> Self {
        let mut matches = Self::default();
        for file in &diff.files {
            let path = file.path();
            let old_owners = if file.status == FileStatus::Renamed && file.old_path != path {
                rules.owners_for(&file.old_path)
            } else {
                &[]
            };
            for owner in rules.owners_for(path).iter().chain(old_owners) {
                let id = owner.to_lowercase();
                let label = matches
                    .choices
                    .entry(id.clone())
                    .or_insert_with(|| owner.clone());
                if *owner < *label {
                    label.clone_from(owner);
                }
                matches
                    .by_path
                    .entry(path.to_owned())
                    .or_default()
                    .insert(id);
            }
        }
        matches
    }

    fn includes(&self, path: &str, filter: &OwnerFilter) -> bool {
        let owners = self.by_path.get(path);
        match filter {
            OwnerFilter::Owner(id) => owners.is_some_and(|o| o.contains(id)),
            OwnerFilter::Unowned => owners.is_none(),
        }
    }
}

#[derive(Default)]
pub enum OwnerLookup {
    #[default]
    Idle,
    Loading(Arc<()>),
    Ready(Arc<CodeOwners>, OwnerMatches),
    Missing,
    Failed(String),
}

impl PRStore {
    pub fn request_codeowners(&mut self) {
        if matches!(
            self.owner_lookup,
            OwnerLookup::Idle | OwnerLookup::Failed(_)
        ) {
            self.load_codeowners(None);
        }
    }

    // Called only when a new diff is installed. A Review first reorder can reuse path-based matches.
    pub(super) fn owners_for_new_diff(&mut self, previous: Option<&DiffSet>) {
        let base = self
            .detail
            .as_ref()
            .map(|d| (d.pr_ref.name_with_owner(), d.base_oid.clone()));
        if self.owner_base != base {
            let requested = !matches!(self.owner_lookup, OwnerLookup::Idle);
            self.owner_base = base;
            self.owner_lookup = OwnerLookup::Idle;
            if requested {
                self.request_codeowners();
            }
        } else if let OwnerLookup::Ready(rules, _) = &self.owner_lookup {
            if !previous
                .zip(self.diff.as_deref())
                .is_some_and(|(a, b)| same_changed_paths(a, b))
            {
                self.load_codeowners(Some(rules.clone()));
            }
        }
        self.update_owner_visibility();
    }

    fn load_codeowners(&mut self, cached: Option<Arc<CodeOwners>>) {
        let (Some(detail), Some(diff)) = (self.detail.clone(), self.diff.clone()) else {
            return;
        };
        let token = Arc::new(());
        self.owner_lookup = OwnerLookup::Loading(token.clone());
        let github = self.services.github.clone();
        let pr = self.pr_ref.clone();
        self.spawner.spawn(move || {
            let result = match cached {
                Some(rules) => Ok(Some(rules)),
                None => CodeOwners::fetch(github.as_ref(), &detail).map(|r| r.map(Arc::new)),
            };
            let loaded = match result {
                Ok(Some(rules)) => {
                    let matches = OwnerMatches::new(&rules, &diff);
                    OwnerLookup::Ready(rules, matches)
                }
                Ok(None) => OwnerLookup::Missing,
                Err(e) => OwnerLookup::Failed(e.to_string()),
            };
            with_pr(&pr, move |s| {
                if !matches!(&s.owner_lookup, OwnerLookup::Loading(current) if Arc::ptr_eq(current, &token)) {
                    return;
                }
                if let OwnerLookup::Ready(rules, _) = &loaded {
                    if !s.diff.as_deref().is_some_and(|d| std::ptr::eq(d, diff.as_ref()) || same_changed_paths(d, &diff)) {
                        s.load_codeowners(Some(rules.clone()));
                        return;
                    }
                }
                s.owner_lookup = loaded;
                s.apply_owner_filter();
            })
        });
    }

    pub fn set_owner_filter(&mut self, filter: Option<OwnerFilter>) {
        if self.owner_filter != filter {
            self.owner_filter = filter;
            self.show_overview = false;
            self.apply_owner_filter();
        }
    }

    pub fn owner_filter_label(&self) -> Option<&str> {
        match self.owner_filter.as_ref()? {
            OwnerFilter::Unowned => Some("Unowned"),
            OwnerFilter::Owner(id) => Some(match &self.owner_lookup {
                OwnerLookup::Ready(_, matches) => {
                    matches.choices.get(id).map_or(id.as_str(), String::as_str)
                }
                _ => id,
            }),
        }
    }

    fn apply_owner_filter(&mut self) {
        let rows_in_file = self
            .layout
            .as_ref()
            .and_then(|l| l.file_header_row(self.current_file))
            .map(|start| self.top_visible_row.saturating_sub(start));
        if !self.update_owner_visibility() {
            return;
        }
        self.focused_thread_id = None;
        self.rebuild_layout(true);
        if let Some(l) = &self.layout {
            let range = l
                .file_header_row(self.current_file)
                .map(|_| l.row_range_for_file(self.current_file));
            match range.zip(rows_in_file) {
                Some((range, offset)) => {
                    self.report_top_row((range.start + offset).min(range.end - 1))
                }
                None => {
                    self.report_top_row(0);
                    self.pending_scroll = Some(0);
                }
            }
        }
    }

    pub(super) fn update_owner_visibility(&mut self) -> bool {
        if let Some(OwnerFilter::Owner(id)) = &self.owner_filter {
            if matches!(self.owner_lookup, OwnerLookup::Missing)
                || matches!(&self.owner_lookup, OwnerLookup::Ready(_, m) if !m.choices.contains_key(id))
            {
                self.owner_filter = None;
            }
        }
        let hidden = match &self.owner_filter {
            None => HashSet::new(),
            Some(filter) => self
                .files()
                .iter()
                .enumerate()
                .filter(|(_, file)| {
                    match &self.owner_lookup {
                        OwnerLookup::Ready(_, matches) => !matches.includes(file.path(), filter),
                        OwnerLookup::Missing => false, // Only Unowned can still be active.
                        _ => true, // Don't describe files as unowned until the lookup succeeds.
                    }
                })
                .map(|(i, _)| i)
                .collect(),
        };
        if self.options.hidden_files == hidden {
            return false;
        }
        self.options.hidden_files = hidden;
        self.owner_filter_version += 1;
        if self
            .selection
            .as_ref()
            .is_some_and(|s| self.options.hidden_files.contains(&s.file))
        {
            self.selection = None;
        }
        true
    }
}

fn same_changed_paths(a: &DiffSet, b: &DiffSet) -> bool {
    a.files.len() == b.files.len()
        && b.files.iter().all(|f| {
            a.file_index(f.path()).is_some_and(|i| {
                let prior = &a.files[i];
                (prior.status, &prior.old_path, &prior.new_path)
                    == (f.status, &f.old_path, &f.new_path)
            })
        })
}
