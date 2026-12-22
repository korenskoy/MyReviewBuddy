//! The store-logic parts of `Tests/ReviewBuddyUITests/CanvasTests.swift`: highlight
//! cache, file tree builder, inbox and app model.

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use review_buddy_core::diff::parser::UnifiedDiffParser;
use review_buddy_core::persistence::AppSettings;
use review_buddy_core::support::synthetic::{Shape, SyntheticDiff};
use review_buddy_core::{CodeAnchor, DiffSide, PRRef, PRSummary};

use super::support::*;
use crate::app::AppState;
use crate::file_tree::FileTreeBuilder;
use crate::pr_store::LoadState;

fn p(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

// MARK: - Highlight cache (RendererTests)

#[test]
fn highlight_cache_sync_for_small_files() {
    let mut h = Harness::new();
    let d = UnifiedDiffParser::parse(&SyntheticDiff::make(Shape::new(2, 1, 12)));
    let n = d.files[0].lines.len();
    h.s().install(d, None);
    h.drain();
    let t = h.s().tokens(0).expect("small files highlight now");
    assert_eq!(t.len(), n);
    assert!(h.s().tokens(1).is_some());
    // Small files are never queued for background work.
    assert!(h.take_jobs().is_empty());
}

#[test]
fn highlight_cache_async_for_large_files() {
    let mut h = Harness::new();
    let d = UnifiedDiffParser::parse(&SyntheticDiff::make(Shape::new(1, 220, 20)));
    let n = d.files[0].lines.len();
    assert!(n > 4000);
    h.s().install(d, None);
    h.drain();
    assert!(h.s().tokens(0).is_none());
    assert!(h.s().tokens(0).is_none()); // requested once
    h.drain();
    assert_eq!(h.s().tokens(0).map(|t| t.len()), Some(n));
}

// MARK: - File tree

#[test]
fn display_order_matches_tree() {
    // Folders first, then files, case-insensitive — and "Feature10" before "Feature2".
    let paths = p(&["b/x.go", "a.go", "a/z.go", "B.go", "f/Feature2/y.go", "f/Feature10/y.go"]);
    assert_eq!(FileTreeBuilder::display_order(&paths, &[]), [2, 0, 5, 4, 1, 3]);
    assert_eq!(FileTreeBuilder::display_order(&paths, &[3, 1]), [3, 1, 2, 0, 5, 4]);
    let rows = FileTreeBuilder::rows(&paths, "", &HashSet::new(), &[3], &HashSet::new()).0;
    assert!(rows[0].is_section && rows[1].file_index == Some(3) && rows[1].rank == Some(1));
    assert_eq!(rows[2].name, "All files");
    assert!(!rows[3..].iter().any(|r| r.file_index == Some(3))); // listed once
}

#[test]
fn compression_and_ordering() {
    let paths = p(&["src/app/main.go", "src/app/main_test.go", "src/app/a/x.go", "README.md", "docs/guide/intro.md"]);
    let rows = FileTreeBuilder::rows(&paths, "", &HashSet::new(), &[], &HashSet::new()).0;
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["docs/guide", "intro.md", "src/app", "a", "x.go", "main.go", "main_test.go", "README.md"]);
    assert_eq!(rows.iter().map(|r| r.depth).collect::<Vec<_>>(), [0, 1, 0, 1, 2, 1, 1, 0]);
    assert_eq!(rows.iter().find(|r| r.name == "main.go").unwrap().file_index, Some(0));
    assert_eq!(rows.iter().filter(|r| r.is_folder).count(), 3);
}

#[test]
fn filter_and_collapse() {
    let paths = p(&["src/a.go", "src/b.go", "lib/c.go"]);
    let names = |rows: Vec<crate::file_tree::FileTreeRow>| rows.into_iter().map(|r| r.name).collect::<Vec<_>>();
    assert_eq!(names(FileTreeBuilder::rows(&paths, "B.GO", &HashSet::new(), &[], &HashSet::new()).0), ["src", "b.go"]);
    let collapsed = HashSet::from(["src/".to_string()]);
    assert_eq!(names(FileTreeBuilder::rows(&paths, "", &collapsed, &[], &HashSet::new()).0), ["lib", "c.go", "src"]);
    assert!(FileTreeBuilder::rows(&paths, "zzz", &HashSet::new(), &[], &HashSet::new()).0.is_empty());
}

// MARK: - Inbox and app (InboxAndAppTests)

#[test]
fn inbox_sections_and_refresh() {
    let settings = AppSettings { pinned_repos: vec!["o/r".into()], ..Default::default() };
    let mut h = Harness::with(Opts { settings, ..Default::default() });
    let ids: Vec<String> = h.app.inbox.sections.iter().map(|s| s.id.clone()).collect();
    assert_eq!(ids, ["reviewRequested", "mine", "repo:o/r"]);
    assert!(h.app.inbox.sections[2].query.contains("repo:o/r"));
    h.app.refresh_inbox();
    h.drain();
    assert!(h.app.inbox.sections.iter().all(|s| s.items.len() == 1 && !s.is_loading && s.error.is_none()));
    assert!(h.app.inbox.last_refresh.is_some());
    h.services.update_settings(|s| s.pinned_repos.clear());
    h.app.pinned_repos_changed();
    assert_eq!(h.app.inbox.sections.len(), 2);
    assert_eq!(h.app.inbox.sections[0].items.len(), 1); // items kept across rebuilds
    h.drain();
}

#[test]
fn inbox_per_section_errors() {
    let mut h = Harness::with(Opts {
        flaky: true,
        configure: Some(Box::new(|f| f.fail_search.store(true, Ordering::SeqCst))),
        ..Default::default()
    });
    h.app.refresh_inbox();
    h.drain();
    let secs = &h.app.inbox.sections;
    assert!(secs[0].error.is_none() && secs[0].items.len() == 1);
    assert_eq!(secs[1].error.as_deref(), Some("search failed"));
}

/// A harness whose `AppState` opens the PR itself (no pre-installed store).
fn empty_app() -> Harness {
    let mut h = Harness::new();
    h.app.prs.clear();
    h.app.current = None;
    h
}

#[test]
fn app_model_caches_stores() {
    let mut h = empty_app();
    h.app.open(pr_ref());
    h.drain();
    assert_eq!(h.app.current_pr().unwrap().load_state, LoadState::Loaded);
    h.app.current_pr_mut().unwrap().banner = Some("marker".into());
    h.app.open(pr_ref());
    h.drain();
    assert_eq!(h.app.prs.len(), 1);
    assert_eq!(h.app.current_pr().unwrap().banner.as_deref(), Some("marker")); // same store
    assert!(!h.app.open_url("not a url"));
    assert_eq!(h.app.current, Some(pr_ref()));
}

#[test]
fn cache_evicts_the_least_recently_opened_and_restores_its_draft() {
    let mut h = empty_app();
    let pr = |n| PRRef::new("demo", "synthetic", n);
    for n in 1..=6 {
        h.app.open(pr(n));
        h.drain();
    }
    let s = h.app.pr_mut(&pr(2)).unwrap();
    s.review_body = "review draft".into();
    s.conversation_comment = "conversation draft".into();
    let anchor = CodeAnchor { path: s.files()[0].path().into(), side: DiffSide::Right, start_line: 1, end_line: 1 };
    s.start_comment(Some(anchor.clone()), "line draft", None);
    h.app.open(pr(1));
    h.drain();
    let evicted_spawner = h.app.prs[&pr(2)].spawner.clone();
    h.app.open(pr(7));
    h.drain();
    assert_eq!(h.app.prs.len(), 6);
    assert!(h.app.prs.contains_key(&pr(1)));
    assert!(!h.app.prs.contains_key(&pr(2)));
    h.app.open(pr(2));
    evicted_spawner.post(Box::new(move |app| app.current_pr_mut().unwrap().review_body = "late result".into()));
    h.drain();
    let s = h.app.current_pr().unwrap();
    assert_eq!(s.review_body, "review draft");
    assert_eq!(s.conversation_comment, "conversation draft");
    let c = s.composers.values().next().unwrap();
    assert_eq!(c.anchor(), Some(&anchor));
    assert_eq!(c.text, "line draft");
    assert_eq!(h.app.prs.len(), 6);
}

#[test]
fn cache_defers_eviction_until_busy_jobs_are_applied() {
    let mut h = empty_app();
    let pr = |n| PRRef::new("demo", "synthetic", n);
    for n in 1..=8 {
        h.app.open(pr(n));
    }
    assert_eq!(h.app.prs.len(), 8);
    h.drain();
    h.app.trim_pr_cache();
    assert_eq!(h.app.prs.len(), 6);
    assert!(!h.app.prs.contains_key(&pr(1)) && !h.app.prs.contains_key(&pr(2)));
    assert!(h.app.prs.contains_key(&pr(3)) && h.app.current == Some(pr(8)));
}

#[test]
fn cache_keeps_a_draft_if_the_disk_write_fails() {
    let mut h = empty_app();
    let pr = |n| PRRef::new("demo", "synthetic", n);
    for n in 1..=6 {
        h.app.open(pr(n));
        h.drain();
    }
    let first = pr(1);
    h.app.pr_mut(&first).unwrap().review_body = "keep me".into();
    let path = h.services.store.root().join("prs");
    let saved = path.with_extension("saved");
    if path.exists() {
        std::fs::rename(&path, &saved).unwrap();
    }
    std::fs::write(&path, "not a directory").unwrap();
    h.app.open(pr(7));
    h.drain();
    assert_eq!(h.app.prs[&first].review_body, "keep me");
    assert!(h.app.cache_error.is_some());
    std::fs::remove_file(&path).unwrap();
    if saved.exists() {
        std::fs::rename(saved, path).unwrap();
    }
    h.services.store.flush_pr(&first);
    h.app.trim_pr_cache();
    assert_eq!(h.app.prs.len(), 6);
    assert!(!h.app.prs.contains_key(&first));
}

#[test]
fn open_by_url_parses() {
    let mut h = empty_app();
    assert!(h.app.open_url("https://github.com/demo/synthetic/pull/1/files"));
    h.drain();
    assert_eq!(h.app.current, Some(pr_ref()));
}


// MARK: - Storage cleanup integration

#[test]
fn launch_cleanup_is_disabled_in_tests() {
    let mut h = Harness::new();
    crate::storage::start_on_launch(&mut h.app);
    h.drain();
    assert_eq!(h.worktrees.count("cleanUpStorage"), 0);
    assert!(!h.app.storage.cleanup_running);
}

#[test]
fn cache_eviction_schedules_cleanup_and_skips_busy() {
    let mut h = empty_app();
    let pr = |n| PRRef::new("demo", "synthetic", n);
    for n in 1..=6 {
        h.app.open(pr(n));
        h.drain();
    }
    assert_eq!(h.worktrees.count("cleanUpStorage"), 0);
    h.app.open(pr(7)); // evicts pr(1)
    h.drain();
    assert_eq!(h.worktrees.count("cleanUpStorage"), 1);

    // A busy entry is skipped by cache trimming even when the cache is over its limit.
    let busy = pr(2);
    h.app.pr_mut(&busy).unwrap().spawner.spawn(|| Box::new(|_: &mut AppState| {}));
    h.app.pr_mut(&busy).unwrap().review_body = "draft".into();
    h.app.open(pr(8));
    assert!(h.app.prs.contains_key(&busy), "busy PR must stay cached");
    h.drain();
    assert!(h.app.prs.contains_key(&busy), "busy PR must survive the deferred trim");
    assert!(h.worktrees.count("cleanUpStorage") >= 2);
}

#[test]
fn auto_cleanup_setting_off_skips_background_cleanup() {
    let mut h = Harness::new();
    h.app.update_settings(|s| s.storage_auto_cleanup = false);
    h.app.start_storage_cleanup(crate::storage::CleanupTrigger::Launch);
    h.drain();
    assert_eq!(h.worktrees.count("cleanUpStorage"), 0);
    // Manual cleanup still runs when automatic cleanup is disabled.
    h.app.start_storage_cleanup(crate::storage::CleanupTrigger::Manual);
    h.drain();
    assert_eq!(h.worktrees.count("cleanUpStorage"), 1);
    assert_eq!(
        h.app.storage.last_cleanup.as_ref().map(|o| o.trigger),
        Some(crate::storage::CleanupTrigger::Manual)
    );
    assert!(!h.app.storage.cleanup_running);
}

#[test]
fn storage_active_set_tracks_open_prs_and_repo_clones() {
    use review_buddy_core::git::storage::{managed_repo_path, managed_worktree_path};
    let mut h = Harness::new();
    h.app.sync_storage_active();
    let root = h.services.store.root().to_path_buf();
    let repo = managed_repo_path(&root, "demo/synthetic").unwrap();
    let wt = managed_worktree_path(&root, "demo/synthetic", 1).unwrap();
    {
        let active = h.app.storage_active.read().unwrap();
        assert!(active.repos.contains(&repo));
        assert!(active.worktrees.contains(&wt));
    }
    #[cfg(target_os = "macos")]
    {
        // Different owner/repo casing resolves to the same managed path on macOS.
        let active = h.app.storage_active.read().unwrap();
        let upper_repo = managed_repo_path(&root, "DEMO/SYNTHETIC").unwrap();
        let upper_wt = managed_worktree_path(&root, "DEMO/SYNTHETIC", 1).unwrap();
        assert!(active.contains(&upper_repo));
        assert!(active.contains(&upper_wt));
    }
    // Mapping an open PR to a local clone must not unprotect a prepared managed copy.
    h.app.update_settings(|s| {
        s.repo_clones.insert("demo/synthetic".into(), "/tmp/local-clone".into());
    });
    {
        let active = h.app.storage_active.read().unwrap();
        assert!(active.repos.contains(&repo));
        assert!(active.worktrees.contains(&wt));
    }
    h.app.update_settings(|s| {
        s.repo_clones.remove("demo/synthetic");
    });
    {
        let active = h.app.storage_active.read().unwrap();
        assert!(active.repos.contains(&repo));
        assert!(active.worktrees.contains(&wt));
    }
}


// MARK: - Inbox search

fn summary(number: u64, title: &str, branch: Option<&str>) -> PRSummary {
    PRSummary {
        pr_ref: PRRef::new("o", "r", number),
        title: title.into(),
        head_ref_name: branch.map(str::to_owned),
        author: "a".into(),
        author_avatar_url: None,
        updated_at: chrono::Utc::now(),
        is_draft: false,
        additions: 0,
        deletions: 0,
        checks: Default::default(),
        review_decision: Default::default(),
        comment_count: 0,
    }
}

fn section(id: &str, title: &str, items: Vec<PRSummary>) -> crate::app::Section {
    crate::app::Section {
        id: id.into(),
        title: title.into(),
        query: String::new(),
        items,
        error: None,
        is_loading: false,
    }
}

#[test]
fn inbox_filter_matches_number_title_and_branch_case_insensitively() {
    use crate::app::InboxFilter;
    let one = summary(123, "Fix login crash", Some("Feature/LOGIN-Flow"));
    let two = summary(456, "Update docs", Some("chore/docs"));
    let three = summary(789, "123 cleanup", None);

    for empty in ["", "   "] {
        let filter = InboxFilter::new(empty);
        assert!(filter.is_empty());
        assert!(filter.matches(&one));
        assert!(filter.matches(&two));
        assert!(filter.matches(&three));
    }
    assert!(InboxFilter::new("123").matches(&one));
    assert!(InboxFilter::new("#123").matches(&one));
    assert!(InboxFilter::new(" #12 ").matches(&one));
    assert!(InboxFilter::new("123").matches(&three), "number substring in title");
    assert!(InboxFilter::new("LOGIN").matches(&one));
    assert!(InboxFilter::new("feature/login").matches(&one));
    assert!(InboxFilter::new("FIX LOGIN").matches(&one));
    assert!(InboxFilter::new("456").matches(&two));
    assert!(InboxFilter::new("#45").matches(&two));
    assert!(InboxFilter::new("DOCS").matches(&two));
    assert!(!InboxFilter::new("123").matches(&two));
    assert!(!InboxFilter::new("feature").matches(&three));

    let sections = vec![
        section("reviewRequested", "Review requested", vec![one.clone(), two.clone()]),
        section("mine", "Mine", vec![three.clone()]),
        section("repo:o/r", "o/r", vec![]),
    ];
    let docs = InboxFilter::new(" docs ");
    let visible = docs.section_matches(&sections[0]);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].0, 1, "original item index is preserved");
    assert_eq!(visible[0].1.pr_ref.number, 456);
    assert!(docs.section_matches(&sections[1]).is_empty());
    assert_eq!(docs.display(), "docs");

    let none = InboxFilter::new("zzzz");
    assert!(none.section_matches(&sections[0]).is_empty());
    assert!(none.section_matches(&sections[1]).is_empty());
    let empty = InboxFilter::new("");
    assert_eq!(empty.section_matches(&sections[0]).len(), 2);
    assert_eq!(empty.section_matches(&sections[2]).len(), 0);
    assert_eq!(empty.section_matches(&sections[0])[0].0, 0);
    assert_eq!(empty.section_matches(&sections[0])[0].1.pr_ref.number, 123);
}

#[test]
fn inbox_summaries_carry_source_branch_without_extra_requests() {
    let settings = AppSettings { pinned_repos: vec!["o/r".into()], ..Default::default() };
    let mut h = Harness::with(Opts { settings, ..Default::default() });
    h.app.refresh_inbox();
    h.drain();
    assert_eq!(h.app.inbox.sections.len(), 3);
    assert!(h.app.inbox.sections.iter().all(|section| {
        section.items.len() == 1
            && section.items[0].head_ref_name.as_deref() == Some("feature/pipeline")
    }));
    let searches = h.demo.calls().iter().filter(|call| *call == "search").count();
    assert_eq!(
        searches,
        h.app.inbox.sections.len(),
        "one search per inbox group, no extra per-PR requests"
    );
}
