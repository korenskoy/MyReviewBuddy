use gpui::{
    point, px, size, Entity, KeyUpEvent, Keystroke, Modifiers, MouseButton, Pixels, Point,
    ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext,
};
use review_buddy_core::{
    diff::layout::{DiffViewMode, RowKind},
    persistence::{AppSettings, LocalStore},
    support::synthetic::Shape,
    CodeAnchor, DiffSide, PRRef,
};
use std::sync::Arc;

use super::{AppState, ReviewBuddyWindow};
use crate::{demo::DemoGitHub, rt::Spawner, services::Services};

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, app| {
        window.refresh();
        window.draw(app).clear(app);
    });
}

fn drag(cx: &mut VisualTestContext, start: Point<Pixels>, end: Point<Pixels>) {
    let m = Modifiers::none();
    cx.simulate_mouse_move(start, None, m);
    cx.simulate_mouse_down(start, MouseButton::Left, m);
    draw(cx);
    if start != end {
        cx.simulate_mouse_move(end, Some(MouseButton::Left), m);
        draw(cx);
    }
    cx.simulate_mouse_up(end, MouseButton::Left, m);
    draw(cx);
}

fn jump(root: &Entity<ReviewBuddyWindow>, file: usize, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        root.files.jump(root.state.current_pr_mut().unwrap(), file);
        cx.notify();
    });
    draw(cx);
}

#[gpui::test]
fn diff_spacing_separates_visible_files_but_not_the_first_header(cx: &mut TestAppContext) {
    let mut fixture = crate::tests::support::Harness::new();
    fixture.load();
    fixture.s().options.collapsed.insert(0);
    fixture.s().rebuild_layout(true);
    fixture.app.ui.show_sidebar = false;
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let state = std::mem::replace(&mut fixture.app, spare);
    let (_wake, idle) = async_channel::bounded(1);
    let (_, jobs) = Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(720.)));

    for mode in [DiffViewMode::Unified, DiffViewMode::Split] {
        root.update(cx, |root, cx| {
            root.state.current_pr_mut().unwrap().set_mode(mode);
            cx.notify();
        });
        draw(cx);
        let first = cx.debug_bounds("diff-file-header-0").unwrap();
        let second = cx.debug_bounds("diff-file-header-1").unwrap();
        let top = root.read_with(cx, |root, _| root.files.diff_list.viewport_bounds().top());
        assert_eq!(first.top(), top);
        assert_eq!(second.top() - first.bottom(), px(12.));
        assert_eq!(second.size.height, first.size.height);
    }

    root.update(cx, |root, cx| {
        root.state.current_pr_mut().unwrap().file_filter = "File1.swift".into();
        cx.notify();
    });
    draw(cx);
    let top = root.read_with(cx, |root, _| root.files.diff_list.viewport_bounds().top());
    assert_eq!(cx.debug_bounds("diff-file-header-1").unwrap().top(), top);
}

#[gpui::test]
fn current_file_header_stays_clickable_and_is_pushed_up_by_the_next_file(cx: &mut TestAppContext) {
    use crate::tests::support::{Harness, Opts};
    use gpui::ListOffset;
    use review_buddy_core::review::keybindings::ReviewAction;

    let mut fixture = Harness::with(Opts { threads_every: 0, ..Default::default() });
    fixture.load();
    fixture.app.ui.show_sidebar = false;
    let second_path = fixture.path(1);
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let state = std::mem::replace(&mut fixture.app, spare);
    let (_wake, idle) = async_channel::bounded(1);
    let (_, jobs) = Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(720.)));
    let wheel = |cx: &mut VisualTestContext, position, dy| {
        cx.simulate_mouse_move(position, None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            source: gpui::ScrollSource::Pointer,
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        draw(cx);
    };

    for mode in [DiffViewMode::Unified, DiffViewMode::Split] {
        root.update(cx, |root, cx| {
            root.state.current_pr_mut().unwrap().set_mode(mode);
            cx.notify();
        });
        draw(cx);
        jump(&root, 0, cx);
        let viewport = root.read_with(cx, |root, _| root.files.diff_list.viewport_bounds());
        let mut previous = 0;
        for _ in 0..2 {
            root.update(cx, |root, cx| {
                assert!(super::review_action(root, ReviewAction::NextHunk));
                cx.notify();
            });
            draw(cx);
            let header = cx.debug_bounds("diff-file-header-0").unwrap();
            previous = root.read_with(cx, |root, _| {
                let list = &root.files.diff_list;
                let item = list.logical_scroll_top().item_ix;
                let store = root.state.current_pr().unwrap();
                let row = root.files.rows.row(item).unwrap();
                assert_eq!(store.layout.as_ref().unwrap().rows[row].kind, RowKind::HunkHeader);
                assert!(item > previous && header.bottom() <= list.bounds_for_item(item).unwrap().top());
                item
            });
        }
        jump(&root, 0, cx);
        wheel(cx, viewport.center(), -220.);
        let first = cx.debug_bounds("diff-file-header-0").unwrap();
        assert_eq!(first.top(), viewport.top());

        // The header blocks clicks to code underneath, but scrolling over it still works.
        let before = root.read_with(cx, |root, _| root.files.diff_list.logical_scroll_top().item_ix);
        wheel(cx, first.center(), -52.);
        root.read_with(cx, |root, _| {
            assert!(root.files.diff_list.logical_scroll_top().item_ix > before);
        });
        assert_eq!(cx.debug_bounds("diff-file-header-0").unwrap().top(), viewport.top());

        root.update(cx, |root, cx| {
            let second = root.files.rows.file_start(1).unwrap();
            root.files.diff_list.scroll_to(ListOffset {
                item_ix: second - 1,
                offset_in_item: px(20.),
            });
            cx.notify();
        });
        draw(cx);
        let first = cx.debug_bounds("diff-file-header-0").unwrap();
        let next = cx.debug_bounds("diff-file-header-1").unwrap();
        assert!(first.top() < viewport.top() && next.top() > viewport.top());
        assert_eq!(first.bottom(), next.top());

        for _ in 0..3 {
            wheel(cx, viewport.center(), -72.);
            if root.read_with(cx, |root, _| root.state.current_pr().unwrap().current_file) == 1 {
                break;
            }
        }
        root.read_with(cx, |root, _| assert_eq!(root.state.current_pr().unwrap().current_file, 1));
        assert_eq!(cx.debug_bounds("diff-file-header-1").unwrap().top(), viewport.top());
    }

    let click = |cx: &mut VisualTestContext, at| {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_click(at, Modifiers::none());
        draw(cx);
    };
    let copy = cx.debug_bounds("copy-path").unwrap().center();
    click(cx, copy);
    assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some(second_path.as_str()));
    let viewed = cx.debug_bounds("view-file").unwrap().center();
    click(cx, viewed);
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert!(store.is_viewed(1));
        assert!(!store.is_viewed(0));
        assert!(store.options.collapsed.contains(&1));
        assert!(store.selection.is_none());
    });
    root.update(cx, |root, cx| {
        root.state.current_pr_mut().unwrap().file_filter = "no-matching-file".into();
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("view-file").is_none());
    click(cx, viewed);
    root.read_with(cx, |root, _| {
        assert_eq!(root.files.rows.len(), 0);
        assert_eq!(root.state.current_pr().unwrap().viewed_count(), 1);
    });
}

#[gpui::test]
fn owner_select_overlays_tree_and_filters_files(cx: &mut TestAppContext) {
    use crate::{
        pr_store::{OwnerFilter, OwnerLookup},
        tests::support::Harness,
    };
    use review_buddy_core::language::InterfaceLanguage;

    cx.update(|app| {
        app.bind_keys([gpui::KeyBinding::new(
            "escape",
            crate::gpui_ui::shell::Dismiss,
            None,
        )]);
    });
    let mut fixture = Harness::new();
    fixture.load();
    let path = fixture.path(0);
    fixture
        .demo
        .set_codeowners(Ok(Some(format!("/{path} @demo/platform\n"))));
    fixture.app.ui.show_sidebar = false;
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let state = std::mem::replace(&mut fixture.app, spare);
    let (_wake, idle) = async_channel::bounded(1);
    let (_, jobs) = Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
    });
    let click = |cx: &mut VisualTestContext, id| {
        let at = cx.debug_bounds(id).unwrap().center();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_click(at, Modifiers::none());
        draw(cx);
    };
    cx.simulate_resize(size(px(400.), px(680.)));
    root.update(cx, |root, cx| {
        root.state
            .update_settings(|s| s.interface_language = InterfaceLanguage::Russian);
        cx.notify();
    });
    draw(cx);

    let tree = cx.debug_bounds("files-tree").unwrap();
    let button = cx.debug_bounds("owner-filter").unwrap();
    assert_eq!(button.size.height, px(23.));
    assert!(cx.debug_bounds("owner-filter-value").unwrap().size.width > px(90.));
    click(cx, "owner-filter");
    root.read_with(cx, |root, _| {
        assert!(matches!(
            root.state.current_pr().unwrap().owner_lookup,
            OwnerLookup::Loading(_)
        ));
    });
    assert_eq!(cx.debug_bounds("files-tree"), Some(tree));
    assert!(cx.debug_bounds("owner-filter-option-2").is_none());
    root.update(cx, |root, cx| {
        for job in fixture.take_jobs() {
            job(&mut root.state);
        }
        cx.notify();
    });
    draw(cx);
    let menu = cx.debug_bounds("owner-filter-results").unwrap();
    assert!(menu.top() >= button.bottom());
    assert!(menu.bottom() > tree.top());
    assert_eq!(cx.debug_bounds("files-tree"), Some(tree));
    assert_eq!(cx.debug_bounds("owner-filter"), Some(button));

    click(cx, "owner-filter-option-2");
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert_eq!(
            store.owner_filter,
            Some(OwnerFilter::Owner("@demo/platform".into()))
        );
        assert_eq!(store.options.hidden_files.len(), store.files().len() - 1);
        assert!(!store.options.hidden_files.contains(&0));
        assert_eq!(
            root.files.tree.owner_select.captions["owner-filter"],
            "@demo/platform"
        );
        assert!(!root.files.tree.owner_select.is_open());
    });
    assert_eq!(cx.debug_bounds("files-tree").unwrap().top(), tree.top());

    cx.simulate_keystrokes("down");
    draw(cx);
    root.read_with(cx, |root, _| assert!(root.files.tree.owner_select.is_open()));
    cx.simulate_keystrokes("escape");
    draw(cx);
    root.read_with(cx, |root, _| assert!(!root.files.tree.owner_select.is_open()));

    click(cx, "owner-filter");
    cx.simulate_keystrokes("up enter");
    draw(cx);
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert_eq!(store.owner_filter, Some(OwnerFilter::Unowned));
        assert_eq!(store.options.hidden_files.len(), 1);
        assert!(store.options.hidden_files.contains(&0));
    });

    cx.simulate_resize(size(px(1100.), px(680.)));
    draw(cx);
    let tree = cx.debug_bounds("files-tree").unwrap();
    click(cx, "owner-filter");
    assert_eq!(cx.debug_bounds("files-tree"), Some(tree));
    click(cx, "owner-filter-option-0");
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert!(store.owner_filter.is_none());
        assert!(store.options.hidden_files.is_empty());
    });
}

#[gpui::test]
fn russian_files_controls_fit_and_search_keeps_focus(cx: &mut TestAppContext) {
    use review_buddy_core::language::InterfaceLanguage;

    let mut fixture = crate::tests::support::Harness::new();
    fixture.load();
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let state = std::mem::replace(&mut fixture.app, spare);
    state
        .services
        .update_settings(|s| s.interface_language = InterfaceLanguage::English);
    let (_wake, idle) = async_channel::bounded(1);
    let (_, jobs) = Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
    });
    cx.simulate_resize(size(px(400.), px(680.)));
    draw(cx);
    cx.update(|window, app| {
        root.update(app, |root, cx| root.files.tree.focus_search(window, cx));
    });
    cx.simulate_input("f");
    let focus = cx.update(|window, app| window.focused(app).unwrap());

    root.update(cx, |root, cx| {
        root.state
            .update_settings(|s| s.interface_language = InterfaceLanguage::Russian);
        cx.notify();
    });
    draw(cx);
    cx.update(|window, _| assert!(focus.is_focused(window)));
    root.read_with(cx, |root, _| {
        assert_eq!(root.state.current_pr().unwrap().file_filter, "f")
    });
    for selector in [
        "files-tab",
        "overview-tab",
        "discuss-toggle",
        "review-tab",
        "settings",
    ] {
        let bounds = cx.debug_bounds(selector).unwrap();
        assert!(bounds.right() <= px(400.), "{selector}: {bounds:?}");
    }

    cx.simulate_keystrokes("backspace");
    draw(cx);
    let diff = cx.debug_bounds("diff-pane").unwrap();
    let viewed = cx.debug_bounds("view-file").unwrap();
    assert!(viewed.right() <= diff.right());
    let square = cx.debug_bounds("checkbox-unchecked").unwrap();
    assert_eq!(square.size, size(px(14.), px(14.)));
    assert!(viewed.contains(&square.center()));

    let label = point(viewed.right() - px(8.), viewed.center().y);
    cx.simulate_mouse_move(label, None, Modifiers::none());
    cx.simulate_click(label, Modifiers::none());
    draw(cx);
    root.read_with(cx, |root, _| {
        assert!(root.state.current_pr().unwrap().is_viewed(0));
    });
    assert_eq!(cx.debug_bounds("checkbox-checked"), Some(square));

    cx.simulate_keystrokes("space");
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("space").unwrap(),
    });
    draw(cx);
    root.read_with(cx, |root, _| {
        assert!(!root.state.current_pr().unwrap().is_viewed(0));
    });
    assert_eq!(
        fixture
            .demo
            .calls()
            .iter()
            .filter(|call| call.starts_with("setViewed:"))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["setViewed:true", "setViewed:false"]
    );
}

#[gpui::test]
fn expanding_lines_keeps_the_diff_readable_and_clamps_to_the_file_end(cx: &mut TestAppContext) {
    use crate::tests::support::{Harness, Opts};
    use review_buddy_core::language::InterfaceLanguage;

    let mut fixture = Harness::with(Opts { threads_every: 0, ..Default::default() });
    fixture.load();
    fixture.ensure_worktree().unwrap();
    let gap = fixture.s().hidden_above(0, 1);
    let last = fixture.s().files()[0].hunks.last().unwrap().new_end() - 1;
    *fixture.worktrees.file_contents_text.lock().unwrap() =
        (1..=last + 4).map(|n| format!("return {n};")).collect::<Vec<_>>().join("\n");
    assert!(gap > 20);
    assert_eq!(fixture.s().hidden_below(0), None);
    fixture.app.ui.show_sidebar = false;
    fixture.services.update_settings(|s| s.interface_language = InterfaceLanguage::Russian);
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let state = std::mem::replace(&mut fixture.app, spare);
    let (_wake, idle) = async_channel::bounded(1);
    let (_, jobs) = Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
    });
    cx.simulate_resize(size(px(400.), px(1260.)));
    draw(cx);
    let click = |cx: &mut VisualTestContext, id| {
        let control = cx.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
        let pane = cx.debug_bounds("diff-pane").unwrap();
        assert!(control.size.width > px(115.) && control.size.height >= px(23.));
        assert!(control.right() <= pane.right() && pane.contains(&control.center()));
        cx.simulate_mouse_move(control.center(), None, Modifiers::none());
        cx.simulate_click(control.center(), Modifiers::none());
        draw(cx);
    };
    click(cx, "expand-lines-above-0-1");
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert!(store.is_expanding(0, Some(1)));
        assert_eq!(store.hidden_above(0, 1), gap);
    });
    for job in fixture.take_jobs() {
        root.update(cx, |root, cx| {
            job(&mut root.state);
            cx.notify();
        });
    }
    draw(cx);
    root.update(cx, |root, cx| {
        let store = root.state.current_pr_mut().unwrap();
        assert!(!store.is_expanding(0, Some(1)));
        assert_eq!(store.hidden_above(0, 1), gap - 20);
        assert_eq!(store.hidden_below(0), Some(4));
        store.set_mode(DiffViewMode::Split);
        cx.notify();
    });
    draw(cx);
    click(cx, "expand-lines-below-0");
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert_eq!(store.hidden_below(0), Some(0));
        let layout = store.layout.as_ref().unwrap();
        let rows = &layout.rows[layout.row_range_for_file(0)];
        assert!(!rows.iter().any(|row| row.kind == RowKind::ExpandFooter));
        let expanded = rows.iter()
            .filter(|row| row.kind == RowKind::Expanded && row.a > last)
            .map(|row| row.a)
            .collect::<Vec<_>>();
        assert_eq!(expanded, (last + 1..=last + 4).collect::<Vec<_>>());
    });
}

#[gpui::test]
fn selection_actions_follow_the_visible_endpoint(cx: &mut TestAppContext) {
    const FILE: &str = "Sources/Module0/Feature0/File0.ts";
    let temp = tempfile::tempdir().unwrap();
    let services = Arc::new(Services::new(
        Arc::new(DemoGitHub::synthetic(Shape::HUGE, 25)),
        Arc::new(LocalStore::new(temp.path())),
        AppSettings::default(),
        None,
        None,
    ));
    let (spawner, jobs) = Spawner::inline();
    let mut state = AppState::new(services, spawner);
    state.ui.show_sidebar = false;
    state.open(PRRef::new("demo", "synthetic", 1));
    while let Ok(job) = jobs.try_recv() {
        job(&mut state);
    }
    let store = state.current_pr_mut().unwrap();
    assert_eq!(store.files().len(), 2000);
    store.set_mode(DiffViewMode::Split);
    let (_wake, idle) = async_channel::bounded(1);
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(720.)));
    draw(cx);
    jump(&root, 0, cx);

    let blank = root.read_with(cx, |view, _| {
        let layout = view.state.current_pr().unwrap().layout.as_ref().unwrap();
        let row = layout
            .row_range_for_file(0)
            .find(|&r| {
                let row = layout.rows[r];
                row.kind == RowKind::Pair && row.a < 0 && row.b >= 0
            })
            .unwrap();
        let row = view.files.rows.index(0, row).unwrap();
        view.files.diff_list.bounds_for_item(row).unwrap()
    });
    let blank = point(blank.left() + px(120.), blank.center().y);
    drag(cx, blank, blank);
    root.read_with(cx, |view, _| {
        assert!(view.state.current_pr().unwrap().selection.is_none())
    });

    let lane = cx
        .debug_bounds("code-Sources/Module0/Feature0/File0.ts-Right-11")
        .unwrap();
    cx.simulate_event(ScrollEvent {
        source: gpui::ScrollSource::Pointer,
        position: lane.center(),
        delta: ScrollDelta::Pixels(point(px(-40.), px(0.))),
        ..Default::default()
    });
    draw(cx);
    let pan = root.read_with(cx, |root, _| root.files.pan);
    assert!(pan > px(0.));
    let start = point(lane.left() + px(18.), lane.center().y);
    let end = point(lane.left() + px(55.), lane.center().y);
    let anchor = CodeAnchor::new(FILE, DiffSide::Right, 11, 11);
    drag(cx, start, end);
    root.read_with(cx, |view, _| {
        let store = view.state.current_pr().unwrap();
        let selection = store.selection.as_ref().unwrap();
        assert_eq!(selection.anchor(), anchor);
        assert!(selection.is_partial());
        let text = store.selected_text().unwrap();
        assert!(!text.is_empty() && text.len() < store.lines_for(&anchor)[0].len());
        assert_eq!(view.files.diff_list.logical_scroll_top().item_ix, 0);
    });
    let bar = cx.debug_bounds("selection-bar").unwrap();
    assert!(bar.top() >= lane.bottom());
    assert!(bar.left() >= lane.left());
    drag(cx, start, start);
    root.read_with(cx, |view, _| {
        assert!(view.state.current_pr().unwrap().selection.is_none());
    });
    drag(cx, start, end);

    let old_button = cx.debug_bounds("comment-selection").unwrap().center();
    jump(&root, 1999, cx);
    root.read_with(cx, |view, _| {
        assert_eq!(view.state.current_pr().unwrap().current_file, 1999);
        assert_eq!(
            view.state
                .current_pr()
                .unwrap()
                .selection
                .as_ref()
                .unwrap()
                .anchor(),
            anchor
        );
    });
    jump(&root, 0, cx);
    let unpanned = cx.debug_bounds("selection-bar").unwrap();
    assert_eq!(unpanned.left() - bar.left(), pan);
    jump(&root, 1999, cx);
    // GPUI retains old debug bounds, so click the old location to check for a stale hitbox.
    drag(cx, old_button, old_button);
    root.read_with(cx, |view, _| {
        assert!(view.state.current_pr().unwrap().composers.is_empty());
    });
    jump(&root, 0, cx);
    drag(cx, point(start.x + pan, start.y), point(end.x + pan, end.y));
    let button = cx.debug_bounds("comment-selection").unwrap().center();
    drag(cx, button, button);
    root.read_with(cx, |view, _| {
        let store = view.state.current_pr().unwrap();
        assert!(store
            .composers
            .values()
            .any(|c| c.anchor() == Some(&anchor)));
        assert!(store.selection.is_none());
    });

    root.update(cx, |view, cx| {
        let store = view.state.current_pr_mut().unwrap();
        let composer = store.composers.keys().next().unwrap().clone();
        store.cancel_composer(&composer);
        cx.notify();
    });
    draw(cx);
    jump(&root, 0, cx);
    let gutter_at = |cx: &mut VisualTestContext, id| {
        let row = cx.debug_bounds(id).unwrap();
        point(row.left() - px(28.), row.center().y)
    };
    let start = gutter_at(cx, "code-Sources/Module0/Feature0/File0.ts-Left-13");
    let end = gutter_at(cx, "code-Sources/Module0/Feature0/File0.ts-Left-14");
    drag(cx, start, end);
    root.read_with(cx, |view, _| {
        let selection = view.state.current_pr().unwrap().selection.as_ref().unwrap();
        assert_eq!(
            selection.anchor(),
            CodeAnchor::new(FILE, DiffSide::Left, 13, 14)
        );
        assert!(!selection.is_partial());
    });
    cx.simulate_keystrokes("s");
    draw(cx);
    let unified = cx
        .debug_bounds("code-Sources/Module0/Feature0/File0.ts-Left-14")
        .unwrap();
    let bar = cx.debug_bounds("selection-bar").unwrap();
    assert_eq!(bar.left(), unified.left());
    root.read_with(cx, |view, _| {
        assert_eq!(
            view.state.current_pr().unwrap().view_mode(),
            DiffViewMode::Unified
        )
    });

    root.update(cx, |view, cx| {
        view.state.current_pr_mut().unwrap().file_filter = "File1999.swift".into();
        cx.notify();
    });
    draw(cx);
    root.read_with(cx, |view, _| {
        assert_eq!(view.files.rows.file_count(), 1);
        assert!(view.state.current_pr().unwrap().selection.is_none());
    });
}
