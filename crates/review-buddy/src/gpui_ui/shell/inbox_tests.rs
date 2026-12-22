use gpui::{
    px, size, Focusable, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase,
    VisualTestContext,
};
use review_buddy_core::diff::layout::DiffViewMode;
use review_buddy_core::{PRRef, PRSummary};

use super::ReviewBuddyWindow;
use crate::{
    app::{AppState, Section},
    rt::Spawner,
    tests::support::Harness,
};

fn summary(number: u64, title: &str, branch: Option<&str>) -> PRSummary {
    PRSummary {
        pr_ref: PRRef::new("demo", "synthetic", number),
        title: title.into(),
        head_ref_name: branch.map(str::to_owned),
        author: "alice".into(),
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

fn section(id: &str, title: &str, items: Vec<PRSummary>) -> Section {
    Section {
        id: id.into(),
        title: title.into(),
        query: String::new(),
        items,
        error: None,
        is_loading: false,
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, app| {
        window.refresh();
        window.draw(app).clear(app);
    });
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    draw(cx);
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.simulate_click(bounds.center(), Modifiers::none());
    draw(cx);
}

#[gpui::test]
fn inbox_search_filters_groups_and_clears_without_touching_open_pr(cx: &mut TestAppContext) {
    let mut fixture = Harness::new();
    fixture.load();
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let mut state = std::mem::replace(&mut fixture.app, spare);
    let current = PRRef::new("demo", "synthetic", 1);
    state.current = Some(current.clone());
    state.inbox.sections = vec![
        section(
            "reviewRequested",
            "Review requested",
            vec![
                summary(1, "Fix login crash", Some("feature/login")),
                summary(2, "Update docs", Some("chore/docs")),
            ],
        ),
        section("mine", "Mine", vec![summary(3, "Login tests", None)]),
        section(
            "repo:o/r",
            "o/r",
            vec![summary(4, "Billing export", Some("feature/billing"))],
        ),
    ];
    let (_wake, idle) = async_channel::bounded(1);
    let (_, jobs) = Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
    });
    cx.simulate_resize(size(px(1100.), px(760.)));
    draw(cx);

    let pane = cx.debug_bounds("inbox-pane").unwrap();
    let search = cx.debug_bounds("inbox-search").unwrap();
    let clear = cx.debug_bounds("inbox-search-clear").unwrap();
    assert!(pane.contains(&search.center()));
    assert!(pane.contains(&clear.center()));
    assert!(search.bottom() <= cx.debug_bounds("inbox-scroll").unwrap().top());
    assert!(cx.debug_bounds("inbox-count-reviewRequested-2").is_some());
    assert!(cx.debug_bounds("inbox-count-mine-1").is_some());
    assert!(cx.debug_bounds("inbox-count-repo:o/r-1").is_some());

    click(cx, "inbox-search");
    cx.update(|window, app| {
        assert!(
            root.read(app)
                .inbox_search
                .focus_handle(app)
                .is_focused(window),
            "search input is focused"
        );
    });
    cx.simulate_input("login");
    draw(cx);
    root.read_with(cx, |root, app| {
        assert_eq!(root.inbox_search.read(app).value(), "login");
        assert_eq!(root.state.current, Some(current.clone()));
    });
    assert!(cx.debug_bounds("inbox-pr-0-0").is_some());
    assert!(cx.debug_bounds("inbox-pr-0-1").is_none());
    assert!(cx.debug_bounds("inbox-pr-1-0").is_some());
    assert!(
        cx.debug_bounds("inbox-pr-2-0").is_none(),
        "empty group hidden"
    );
    assert!(cx.debug_bounds("inbox-count-reviewRequested-1").is_some());
    assert!(cx.debug_bounds("inbox-count-mine-1").is_some());
    assert!(cx.debug_bounds("inbox-count-repo:o/r-1").is_none());

    click(cx, "inbox-search-clear");
    root.read_with(cx, |root, app| {
        assert_eq!(root.inbox_search.read(app).value(), "");
        assert_eq!(root.state.current, Some(current.clone()));
    });
    let first = cx.debug_bounds("inbox-pr-0-0").unwrap();
    let second = cx.debug_bounds("inbox-pr-0-1").unwrap();
    let third = cx.debug_bounds("inbox-pr-1-0").unwrap();
    let fourth = cx.debug_bounds("inbox-pr-2-0").unwrap();
    assert!(first.top() < second.top() && second.top() < third.top() && third.top() < fourth.top());
    assert!(
        cx.debug_bounds("inbox-count-reviewRequested-2").is_some(),
        "group counters are shown without a filter too"
    );
    assert!(cx.debug_bounds("inbox-count-repo:o/r-1").is_some());

    // Typing review hotkeys goes into the field and leaves review state untouched.
    click(cx, "inbox-search");
    cx.simulate_input("j d s");
    draw(cx);
    root.read_with(cx, |root, app| {
        assert_eq!(root.inbox_search.read(app).value(), "j d s");
        assert_eq!(root.state.current, Some(current.clone()));
        assert!(!root.state.ui.show_submit_review);
        assert!(!root.state.ui.show_discuss_panel);
        assert_eq!(
            root.state.current_pr().unwrap().view_mode(),
            DiffViewMode::Unified
        );
    });
    assert!(cx.debug_bounds("inbox-no-results").is_some());
    assert!(cx.debug_bounds("inbox-pr-0-0").is_none());
    click(cx, "inbox-search-clear");

    // Errors still render while filtering.
    root.update(cx, |root, cx| {
        root.state.inbox.sections[1].error = Some("Search failed".into());
        cx.notify();
    });
    draw(cx);
    click(cx, "inbox-search");
    cx.simulate_input("fix");
    draw(cx);
    assert!(cx.debug_bounds("inbox-pr-0-0").is_some());
    assert!(cx.debug_bounds("inbox-count-reviewRequested-1").is_some());
    assert!(cx.debug_bounds("inbox-count-mine-0").is_some());
    assert!(cx.debug_bounds("inbox-error-mine").is_some());
    click(cx, "inbox-search-clear");

    // Loading groups are not mistaken for an empty result.
    root.update(cx, |root, cx| {
        root.state.inbox.sections = vec![Section {
            id: "loading".into(),
            title: "Loading".into(),
            query: String::new(),
            items: vec![],
            error: None,
            is_loading: true,
        }];
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("inbox-loading-loading").is_some());
    click(cx, "inbox-search");
    cx.simulate_input("fix");
    draw(cx);
    assert!(
        cx.debug_bounds("inbox-loading-loading").is_some(),
        "loading is not hidden while filtering"
    );
    assert!(cx.debug_bounds("inbox-count-loading-0").is_some());
    assert!(cx.debug_bounds("inbox-no-results").is_none());
    click(cx, "inbox-search-clear");
    root.update(cx, |root, cx| {
        root.state.inbox.sections = vec![
            section(
                "reviewRequested",
                "Review requested",
                vec![
                    summary(1, "Fix login crash", Some("feature/login")),
                    summary(2, "Update docs", Some("chore/docs")),
                ],
            ),
            section("mine", "Mine", vec![summary(3, "Login tests", None)]),
            section(
                "repo:o/r",
                "o/r",
                vec![summary(4, "Billing export", Some("feature/billing"))],
            ),
        ];
        cx.notify();
    });
    draw(cx);

    // Compact inbox (narrow window) uses the same search field and filter.
    cx.simulate_resize(size(px(500.), px(760.)));
    draw(cx);
    click(cx, "inbox");
    assert!(cx.debug_bounds("inbox-pane").is_some());
    assert!(cx.debug_bounds("inbox-search").is_some());
    click(cx, "inbox-search");
    cx.simulate_input("docs");
    draw(cx);
    assert!(cx.debug_bounds("inbox-pr-0-1").is_some());
    assert!(cx.debug_bounds("inbox-pr-0-0").is_none());
    click(cx, "inbox-search-clear");
    assert!(cx.debug_bounds("inbox-pr-0-0").is_some());
}

#[gpui::test]
fn inbox_search_change_scrolls_to_the_first_match(cx: &mut TestAppContext) {
    let mut fixture = Harness::new();
    fixture.load();
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let mut state = std::mem::replace(&mut fixture.app, spare);
    state.current = Some(PRRef::new("demo", "synthetic", 1));
    state.inbox.sections = vec![section(
        "reviewRequested",
        "Review requested",
        (1..=40)
            .map(|n| summary(n, &format!("Match row {n}"), Some("feature/filter")))
            .collect(),
    )];
    let (_wake, idle) = async_channel::bounded(1);
    let (_, jobs) = Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
    });
    cx.simulate_resize(size(px(900.), px(520.)));
    draw(cx);

    let scroll = cx.debug_bounds("inbox-scroll").unwrap();
    let position = scroll.center();
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.simulate_event(ScrollEvent {
        source: gpui::ScrollSource::Pointer,
        position,
        delta: ScrollDelta::Pixels(gpui::point(px(0.), px(-500.))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    cx.run_until_parked();
    draw(cx);
    let offset = root.read_with(cx, |root, _| root.inbox_scroll.offset().y);
    assert!(offset < px(0.), "list did not scroll: {offset:?}");
    let first_scrolled = cx.debug_bounds("inbox-pr-0-0").unwrap();
    assert!(first_scrolled.top() < scroll.top());

    click(cx, "inbox-search");
    cx.simulate_input("match");
    draw(cx);
    assert_eq!(
        root.read_with(cx, |root, _| root.inbox_scroll.offset().y),
        px(0.)
    );
    let scroll_after = cx.debug_bounds("inbox-scroll").unwrap();
    let first_after = cx.debug_bounds("inbox-pr-0-0").unwrap();
    assert!(
        first_after.top() >= scroll_after.top(),
        "{first_after:?} {scroll_after:?}"
    );
    assert!(
        first_after.top() <= scroll_after.bottom(),
        "{first_after:?} {scroll_after:?}"
    );
}
