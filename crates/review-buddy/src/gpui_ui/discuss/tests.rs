use gpui::{
    div, prelude::*, px, size, Context, Entity, Modifiers, Render, Subscription, TestAppContext,
    VisualTestContext, Window,
};
use review_buddy_core::{
    ai::{
        transcript::{DiscussMessage, Role},
        Action,
    },
    language::InterfaceLanguage,
    DiffSide,
};

use crate::{
    app::AppState,
    gpui_ui::i18n,
    rt::Spawner,
    tests::support::{first_addition, Harness},
};

use super::{
    render, shape_excerpt_line, start_selected, CodeTypography, Palette, ReviewBuddyWindow,
    TextEditor,
};

struct Pane {
    root: Entity<ReviewBuddyWindow>,
    _observe: Subscription,
    _wake: async_channel::Sender<()>,
}

impl Render for Pane {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.root.update(cx, |root, cx| {
            i18n::set_language(root.state.services.settings().interface_language.resolve());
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
        w.draw(app).clear(app);
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let target = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("Missing control {id}"));
    cx.simulate_mouse_move(target.center(), None, Modifiers::none());
    cx.simulate_click(target.center(), Modifiers::none());
    draw(cx);
}

#[gpui::test]
fn narrow_pane_reveals_original_anchor_and_keeps_composer_below_disclosures(
    app: &mut TestAppContext,
) {
    let mut fixture = Harness::new();
    fixture
        .app
        .update_settings(|s| s.interface_language = InterfaceLanguage::English);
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
    app.update(TextEditor::bind_keys);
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
    assert!(
        (px(45.)..=px(85.)).contains(&composer.size.height),
        "{composer:?}"
    );
    assert!(cx.debug_bounds("review-text-editor-placeholder").is_some());
    let input = root.read_with(cx, |root, _| {
        root.discuss.editor.as_ref().unwrap().input.clone()
    });
    input.read_with(cx, |editor, _| {
        assert_eq!(editor.placeholder(), Some("Reply…"))
    });
    let excerpt = cx.debug_bounds("discuss-code-excerpt").unwrap();
    let width = excerpt.size.width - px(16.);
    assert!(width >= px(280.));
    cx.update(|window, app| {
        let font = CodeTypography::from_settings(&fixture.services.settings(), window).font;
        let color = Palette::for_window(window).muted;
        let short = shape_excerpt_line("\tlet value = 42;", width, &font, color, window, app);
        assert_eq!(short.text.as_ref(), "    let value = 42;");
        let long = shape_excerpt_line(&"wide ".repeat(100), width, &font, color, window, app);
        assert!(long.text.starts_with("wide "));
        assert!(long.text.ends_with('…'));
        assert!(long.width <= width);
    });
    assert!(cx.debug_bounds("discuss-tool-details").is_none());
    click(cx, "discuss-tool-read");
    assert!(cx.debug_bounds("discuss-tool-details").is_some());
    assert_eq!(cx.debug_bounds("review-text-editor").unwrap(), composer);
    click(cx, "discuss-tool-read");
    root.read_with(cx, |root, _| {
        assert!(root.discuss.expanded_tools.is_empty())
    });

    root.update(cx, |root, cx| {
        root.state
            .update_settings(|s| s.interface_language = InterfaceLanguage::Russian);
        cx.notify();
    });
    draw(cx);
    input.read_with(cx, |editor, _| {
        assert_eq!(editor.placeholder(), Some("Ответить…"))
    });
    assert!(cx.debug_bounds("review-text-editor-placeholder").is_some());
    let russian_composer = cx.debug_bounds("review-text-editor").unwrap();
    assert_eq!(russian_composer.size, composer.size);

    assert!(cx.debug_bounds("discuss-profile-fix").is_none());
    click(cx, "discuss-profile-discuss");
    let draft = cx.debug_bounds("discuss-profile-draft").unwrap();
    assert!(
        draft.left() >= px(0.) && draft.right() <= px(320.),
        "{draft:?}"
    );
    click(cx, "discuss-profile-fix");
    click(cx, "ai-profile-override");
    click(cx, "ai-provider");
    click(cx, "ai-provider-option-1");
    draw(cx);
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert_eq!(
            store.controllers[&id].profile(store, Action::Fix).provider,
            review_buddy_core::ai::Provider::Codex
        );
        assert!(!root.discuss.profile_choices.is_open());
    });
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
    assert_eq!(
        cx.debug_bounds("review-text-editor").unwrap(),
        russian_composer
    );

    click(cx, "review-text-editor");
    cx.simulate_input("ответ");
    root.update(cx, |root, cx| {
        root.state
            .update_settings(|s| s.interface_language = InterfaceLanguage::English);
        cx.notify();
    });
    draw(cx);
    cx.simulate_keystrokes("enter b enter c enter d enter e");
    draw(cx);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.state.current_pr().unwrap().controllers[&id].input,
            "ответ\nb\nc\nd\ne"
        );
    });
    assert_eq!(cx.debug_bounds("review-text-editor").unwrap(), composer);

    root.update(cx, |root, cx| {
        root.discuss.set_replaces_diff(true);
        cx.notify();
    });
    click(cx, "discuss-anchor");
    root.read_with(cx, |root, _| assert!(!root.state.ui.show_discuss_panel));
}
