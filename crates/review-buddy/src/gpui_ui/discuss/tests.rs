use gpui::{
    div, prelude::*, px, size, Context, Entity, Modifiers, Render, Subscription, TestAppContext,
    VisualTestContext, Window,
};
use review_buddy_core::{
    ai::{
        transcript::{DiscussMessage, Role},
        Action,
    },
    DiffSide,
};

use crate::{
    app::AppState,
    rt::Spawner,
    tests::support::{first_addition, Harness},
};

use super::{render, start_selected, ReviewBuddyWindow};

struct Pane {
    root: Entity<ReviewBuddyWindow>,
    _observe: Subscription,
    _wake: async_channel::Sender<()>,
}

impl Render for Pane {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.root.update(cx, |root, cx| {
            div()
                .w(px(320.))
                .h_full()
                .child(render(&mut root.discuss, &mut root.state, w, cx))
        })
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|w, app| {
        w.refresh();
        w.draw(app).clear();
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let target = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("Missing control {id}"));
    cx.simulate_click(target.center(), Modifiers::none());
    draw(cx);
}

#[gpui::test]
fn narrow_pane_reveals_original_anchor_and_keeps_composer_below_disclosures(
    app: &mut TestAppContext,
) {
    let mut fixture = Harness::new();
    fixture.load();
    let store = fixture.app.current_pr_mut().unwrap();
    let file = 1;
    let start = first_addition(store, file);
    store.select(file, DiffSide::Right, start, false, None);
    store.select(file, DiffSide::Right, start + 2, true, None);
    let id = start_selected(&mut fixture.app).unwrap();
    let store = fixture.app.current_pr_mut().unwrap();
    let t = store.discuss_threads.get_mut(&id).unwrap();
    let original = t.anchor.clone();
    assert_eq!(original.start_line..=original.end_line, start..=start + 2);
    t.messages = vec![
        DiscussMessage::new(Role::User, "Why do these lines change?"),
        DiscussMessage::tool("read", "Read", r#"{"file_path":"fixture.txt"}"#),
        DiscussMessage::new(Role::Assistant, "These lines validate the request."),
    ];
    store.controllers.remove(&id);
    store.select(0, DiffSide::Right, first_addition(store, 0), false, None);
    store.show_overview = true;
    store.pending_scroll = None;
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app_state = std::mem::replace(&mut fixture.app, spare);
    let (pane, cx) = app.add_window_view(move |w, cx| {
        let (wake, idle) = async_channel::bounded(1);
        let (_, jobs) = Spawner::inline();
        let root = cx.new(|cx| ReviewBuddyWindow::new(app_state, jobs, idle, false, w, cx));
        let observe = cx.observe(&root, |_, _, cx| cx.notify());
        Pane {
            root,
            _observe: observe,
            _wake: wake,
        }
    });
    cx.simulate_resize(size(px(1080.), px(750.)));
    let root = pane.read_with(cx, |pane, _| pane.root.clone());
    draw(cx);
    click(cx, "discuss-anchor");
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        let layout = store.layout.as_ref().unwrap();
        let row = layout
            .row(file, original.side, original.start_line)
            .unwrap();
        assert_eq!(store.pending_scroll, Some(row.saturating_sub(4)));
        assert!(!store.show_overview);
        assert!(root.state.ui.show_discuss_panel);
        assert_eq!(store.discuss_threads[&id].anchor, original);
    });

    let composer = cx.debug_bounds("review-text-editor").unwrap();
    assert!(cx.debug_bounds("discuss-tool-details").is_none());
    click(cx, "discuss-tool-read");
    assert!(cx.debug_bounds("discuss-tool-details").is_some());
    assert_eq!(cx.debug_bounds("review-text-editor").unwrap(), composer);
    click(cx, "discuss-tool-read");
    root.read_with(cx, |root, _| {
        assert!(root.discuss.expanded_tools.is_empty())
    });

    assert!(cx.debug_bounds("discuss-profile-fix").is_none());
    click(cx, "discuss-profile-discuss");
    click(cx, "discuss-profile-fix");
    click(cx, "ai-profile-override");
    click(cx, "discuss-profile-draft");
    click(cx, "ai-profile-override");
    click(cx, "discuss-profile-discuss");
    root.read_with(cx, |root, _| {
        let profiles = &root.state.current_pr().unwrap().controllers[&id].profiles;
        assert!(profiles.contains_key(&Action::Fix));
        assert!(profiles.contains_key(&Action::DraftComment));
        assert!(!profiles.contains_key(&Action::Discuss));
        assert!(root.discuss.profile_open.is_none());
    });
    assert_eq!(cx.debug_bounds("review-text-editor").unwrap(), composer);

    root.update(cx, |root, cx| {
        root.discuss.set_replaces_diff(true);
        cx.notify();
    });
    click(cx, "discuss-anchor");
    root.read_with(cx, |root, _| assert!(!root.state.ui.show_discuss_panel));
}
