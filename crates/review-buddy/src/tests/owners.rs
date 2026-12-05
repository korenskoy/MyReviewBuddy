use review_buddy_core::diff::layout::{DiffViewMode, RowKind};
use review_buddy_core::github::client::{GitHubAPI, GitHubError};
use review_buddy_core::review::keybindings::ReviewAction;
use review_buddy_core::support::synthetic::SyntheticDiff;
use review_buddy_core::{DiffSet, DiffSide, FileDiff, FileStatus};

use super::support::{pr_ref, Harness, TEST_SHAPE};
use crate::pr_store::{OwnerFilter, OwnerLookup, PRStore};

const LOOKUP: &str = "codeowners:.github/CODEOWNERS";

fn select(s: &mut PRStore, owner: &str) {
    s.set_owner_filter(Some(OwnerFilter::Owner(owner.to_lowercase())));
}

fn headers(s: &PRStore) -> Vec<usize> {
    s.layout
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .filter(|r| r.kind == RowKind::FileHeader)
        .map(|r| r.file as usize)
        .collect()
}

#[test]
fn codeowners_matches_rename_sides_deletions_and_case_without_reindexing() {
    use FileStatus::*;
    let mut h = Harness::new();
    h.demo.set_codeowners(Ok(Some(
        concat!(
            "/OLD/ @Legacy @SomeBody\n",
            "/new/ @org/team @somebody\n",
            "/removed/ dev@example.com\n",
            "/plain/ @exception\n",
            "/plain/no-owner\n",
        )
        .into(),
    )));
    let detail = h.demo.pull_request(&pr_ref()).unwrap();
    let files = vec![
        FileDiff::new("OLD/name", "new/name", Renamed),
        FileDiff::new("removed/gone", "/dev/null", Deleted),
        FileDiff::new("old/other", "old/other", Modified),
        FileDiff::new("plain/no-owner", "plain/no-owner", Modified),
        FileDiff::new("OLD/copied", "unowned/copied", Copied),
        FileDiff::new("new/other", "new/other", Added),
    ];
    h.s().install(DiffSet::new(vec![], files), Some(detail));
    h.act(PRStore::request_codeowners);
    let s = h.s();
    let OwnerLookup::Ready(_, matches) = &s.owner_lookup else {
        panic!("no matches loaded")
    };
    assert_eq!(matches.choices.len(), 4);
    assert_eq!(matches.choices["@somebody"], "@SomeBody");
    let diff = s.diff.clone().unwrap();
    for (owner, indices) in [
        ("@legacy", vec![0]),
        ("@org/team", vec![0, 5]),
        ("@SOMEBODY", vec![0, 5]),
        ("DEV@example.com", vec![1]),
    ] {
        select(s, owner);
        assert_eq!(headers(s), indices, "{owner}");
    }
    s.set_owner_filter(Some(OwnerFilter::Unowned));
    assert_eq!(headers(s), [2, 3, 4]);
    assert!(std::sync::Arc::ptr_eq(&diff, s.diff.as_ref().unwrap()));
}

#[test]
fn codeowners_filter_preserves_anchors_review_order_and_navigation_in_both_modes() {
    let mut h = Harness::new();
    h.load();
    let owner = "@demo/platform";
    let first = h.path(3);
    let hidden = h.path(1);
    let also_hidden = h.path(2);
    let visible = h.path(0);
    h.s().add_to_review_order(&hidden);
    h.s().add_to_review_order(&first);
    h.s().add_to_review_order(&also_hidden);
    h.act(PRStore::request_codeowners);
    let s = h.s();
    let anchor = review_buddy_core::CodeAnchor::new(visible.clone(), DiffSide::Right, 13, 13);
    s.start_comment(Some(anchor.clone()), "draft", None);
    let viewed = s.diff.as_ref().unwrap().file_index(&hidden).unwrap();
    s.toggle_viewed(viewed);
    let first_index = s.diff.as_ref().unwrap().file_index(&first).unwrap();
    let next_index = s.diff.as_ref().unwrap().file_index(&visible).unwrap();
    select(s, owner);
    for mode in [DiffViewMode::Split, DiffViewMode::Unified] {
        s.set_mode(mode);
        let l = s.layout.as_ref().unwrap();
        let next_row = l.file_header_row(next_index).unwrap();
        let first_row = l.file_header_row(first_index).unwrap();
        assert_eq!(headers(s), [first_index, next_index]);
        assert!(l.file_header_row(viewed).is_none());
        assert!(l.row_range_for_file(viewed).is_empty());
        let row = l.row(next_index, DiffSide::Right, 13).unwrap();
        assert_eq!(l.file_index_for_row(row), next_index);
        assert!(l
            .blocks
            .iter()
            .any(|b| s.composers.get(&b.id).and_then(|c| c.anchor()) == Some(&anchor)));
        assert!(l.blocks.iter().any(|b| b.id == "T0"));
        s.report_top_row(first_row);
        s.navigate(ReviewAction::NextFile);
        assert_eq!(s.pending_scroll.take(), Some(next_row));
        s.report_top_row(next_row);
        s.navigate(ReviewAction::PreviousFile);
        assert_eq!(s.pending_scroll.take(), Some(first_row));
    }
    assert!(s.is_viewed(viewed));
    assert_eq!(s.detail.as_ref().unwrap().changed_files, 6);
    assert_eq!(s.review_order(), [hidden, first, also_hidden]);
    s.set_owner_filter(None);
    assert_eq!(headers(s), [0, 1, 2, 3, 4, 5]);
    assert_eq!(s.viewed_count(), 1);
}

#[test]
fn codeowners_refresh_reuses_base_rules_and_discards_invalid_selection() {
    let mut h = Harness::new();
    h.load();
    assert_eq!(h.demo_count(LOOKUP), 0);
    h.act(PRStore::request_codeowners);
    select(h.s(), "@octocat");
    assert_eq!(headers(h.s()).len(), 2);
    h.demo.simulate_push(&"c".repeat(40), None);
    h.act(PRStore::refresh);
    assert_eq!(h.demo_count(LOOKUP), 1);
    assert_eq!(headers(h.s()).len(), 2);

    // Same base and different changed paths: derive fresh matches from the cached rules.
    let update = SyntheticDiff::make(TEST_SHAPE).replace("/Feature", "/Replacement");
    h.demo
        .simulate_push(&"e".repeat(40), Some(update.into_bytes()));
    h.demo.set_detail(|d| {
        for file in &mut d.files {
            file.path = file.path.replace("/Feature", "/Replacement");
        }
    });
    h.act(PRStore::refresh);
    assert_eq!(h.demo_count(LOOKUP), 1);
    assert_eq!(h.s().owner_filter, None);
    assert_eq!(headers(h.s()).len(), 6);
}

#[test]
fn codeowners_ignores_old_base_and_does_not_turn_errors_into_unowned() {
    let mut h = Harness::new();
    h.load();
    h.s().request_codeowners();
    let stale = h.take_jobs();
    assert!(matches!(h.s().owner_lookup, OwnerLookup::Loading(_)));

    h.demo.set_detail(|d| d.base_oid = "d".repeat(40));
    h.demo
        .set_codeowners(Err(GitHubError::Http(403, "Denied".into())));
    h.act(PRStore::refresh);
    h.apply(stale);
    assert!(matches!(h.s().owner_lookup, OwnerLookup::Failed(_)));
    assert_eq!(h.demo_count(LOOKUP), 2);
    assert_eq!(headers(h.s()).len(), 6);

    h.demo.set_codeowners(Ok(None));
    h.act(PRStore::request_codeowners);
    assert!(matches!(h.s().owner_lookup, OwnerLookup::Missing));
    h.s().set_owner_filter(Some(OwnerFilter::Unowned));
    assert_eq!(headers(h.s()).len(), 6);

    h.demo.set_detail(|d| d.base_oid = "f".repeat(40));
    h.demo
        .set_codeowners(Err(GitHubError::Http(403, "Denied".into())));
    h.act(PRStore::refresh);
    assert!(matches!(h.s().owner_lookup, OwnerLookup::Failed(_)));
    assert!(headers(h.s()).is_empty());

    h.demo.set_codeowners(Ok(Some("* @all".into())));
    h.act(PRStore::request_codeowners);
    let s = h.s();
    assert_eq!(s.owner_filter, Some(OwnerFilter::Unowned));
    assert!(s.layout.as_ref().unwrap().rows.is_empty());
    s.pending_scroll = None;
    s.navigate(ReviewAction::NextFile);
    s.navigate(ReviewAction::PreviousFile);
    assert!(s.pending_scroll.is_none());
    s.set_owner_filter(None);
    assert_eq!(headers(s).len(), 6);
}
