use gpui::{
    actions, div, prelude::*, Context, Entity, Focusable, Global, KeyBinding, Render, Subscription,
    TestAppContext, VisualTestContext, Window,
};

use crate::tests::support::Harness;

use super::{
    bind_keys, matching_actions, render, toggle, Palette, ReviewAction, Root, TextInput,
    TextInputEvent, Toggle,
};

actions!(rb_commands_test, [OutsideAction]);

#[derive(Default)]
struct Delivery(Vec<&'static str>);

impl Global for Delivery {}

fn supports(root: &Root, action: ReviewAction) -> bool {
    match action {
        ReviewAction::NextFile | ReviewAction::Refresh => true,
        ReviewAction::PreviousFile => !root.state.ui.show_settings,
        _ => false,
    }
}

fn deliver(_: &mut Root, action: ReviewAction, _: &mut Window, cx: &mut Context<Root>) {
    cx.global_mut::<Delivery>().0.push(action.title());
}

struct TestView {
    root: Entity<Root>,
    other_input: Entity<TextInput>,
    _observe: Subscription,
    _other_events: Subscription,
    _wake: async_channel::Sender<()>,
}

impl Render for TestView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window);
        self.root.update(cx, |root, cx| {
            div()
                .size_full()
                .on_action(cx.listener(|root, _: &Toggle, window, cx| {
                    toggle(root, window, cx, supports, deliver);
                }))
                .on_action(|_: &OutsideAction, _, cx| {
                    cx.global_mut::<Delivery>().0.push("Outside shortcut");
                })
                .child(self.other_input.clone())
                .children(render(root, palette, window, cx))
        })
    }
}

fn setup(cx: &mut TestAppContext) -> (Harness, Entity<TestView>, &mut VisualTestContext) {
    cx.update(|cx| {
        super::super::controls::bind_keys(cx);
        cx.bind_keys([
            KeyBinding::new("tab", OutsideAction, None),
            KeyBinding::new("escape", OutsideAction, None),
            KeyBinding::new("cmd-enter", OutsideAction, None),
        ]);
        bind_keys(cx);
        cx.set_global(Delivery::default());
    });
    let mut fixture = Harness::new();
    fixture.load();
    let app = crate::app::AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, app);
    let (view, cx) = cx.add_window_view(move |window, cx| {
        let (wake, idle) = async_channel::bounded(1);
        let (_, unused_jobs) = crate::rt::Spawner::inline();
        let root = cx.new(|cx| Root::new(app, unused_jobs, idle, false, window, cx));
        let other_input = cx.new(|cx| TextInput::new("", "Other input", cx));
        window.focus(&other_input.focus_handle(cx), cx);
        let other_events = cx.subscribe(&other_input, |_, _, event, cx| {
            if matches!(event, TextInputEvent::Submit) {
                cx.global_mut::<Delivery>().0.push("Other input");
            }
        });
        let observe = cx.observe(&root, |_, _, cx| cx.notify());
        TestView {
            root,
            other_input,
            _observe: observe,
            _other_events: other_events,
            _wake: wake,
        }
    });
    draw(cx);
    (fixture, view, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, app| window.draw(app).clear(app));
}

#[gpui::test]
fn russian_palette_matches_both_languages_and_stable_ids(cx: &mut TestAppContext) {
    use super::super::i18n::set_language;
    use review_buddy_core::language::Language;

    let (_fixture, view, cx) = setup(cx);
    let root = view.read_with(cx, |view, _| view.root.clone());
    set_language(Language::Russian);
    root.read_with(cx, |root, _| {
        for query in ["следующий файл", "next file", "nextFile"] {
            assert_eq!(
                matching_actions(root, query, supports),
                [ReviewAction::NextFile]
            );
        }
        assert_eq!(super::title(ReviewAction::NextFile), "Следующий файл");
    });
    set_language(Language::English);
}

fn selected(root: &Entity<Root>, cx: &VisualTestContext) -> Option<ReviewAction> {
    root.read_with(cx, |root, _| {
        root.commands.open.as_ref().and_then(|open| open.selected)
    })
}

#[gpui::test]
fn keyboard_search_delivers_one_command_and_restores_focus(cx: &mut TestAppContext) {
    let (_fixture, view, cx) = setup(cx);
    let (root, other_input) =
        view.read_with(cx, |view, _| (view.root.clone(), view.other_input.clone()));
    cx.simulate_keystrokes("cmd-k");
    draw(cx);
    cx.simulate_input("file");
    draw(cx);

    root.read_with(cx, |root, app| {
        let open = root.commands.open.as_ref().unwrap();
        let query = open.search.read(app).value();
        assert_eq!(query, "file");
        assert_eq!(other_input.read(app).value(), "");
        assert_eq!(
            matching_actions(root, query, open.supports),
            [ReviewAction::NextFile, ReviewAction::PreviousFile]
        );
    });
    assert!(cx.debug_bounds("nextFile").is_some());
    assert!(cx.debug_bounds("previousFile").is_some());
    assert_eq!(selected(&root, cx), Some(ReviewAction::NextFile));
    cx.simulate_keystrokes("tab cmd-enter");
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&root, cx), Some(ReviewAction::PreviousFile));
    cx.simulate_keystrokes("up");
    assert_eq!(selected(&root, cx), Some(ReviewAction::NextFile));
    cx.simulate_keystrokes("down enter");

    cx.update(|window, app| {
        assert_eq!(app.global::<Delivery>().0, ["Previous file"]);
        assert!(!root.read(app).commands.is_open());
        assert!(other_input.focus_handle(app).is_focused(window));
    });
}

#[gpui::test]
fn escape_empty_results_and_unavailable_commands_never_dispatch(cx: &mut TestAppContext) {
    let (_fixture, view, cx) = setup(cx);
    let root = view.read_with(cx, |view, _| view.root.clone());
    cx.simulate_keystrokes("cmd-k");
    draw(cx);
    cx.simulate_input("zzzz");
    draw(cx);
    assert_eq!(selected(&root, cx), None);
    assert!(cx.debug_bounds("no-matching-commands").is_some());
    cx.simulate_keystrokes("down up enter");
    assert!(root.read_with(cx, |root, _| root.commands.is_open()));
    cx.simulate_keystrokes("escape");
    assert!(!root.read_with(cx, |root, _| root.commands.is_open()));

    cx.simulate_keystrokes("cmd-k");
    draw(cx);
    cx.simulate_input("collapse");
    draw(cx);
    assert_eq!(selected(&root, cx), None);
    assert!(cx.debug_bounds("no-matching-commands").is_some());
    cx.simulate_keystrokes("enter cmd-k");
    assert!(!root.read_with(cx, |root, _| root.commands.is_open()));

    cx.simulate_keystrokes("cmd-k");
    draw(cx);
    cx.simulate_input("file");
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&root, cx), Some(ReviewAction::PreviousFile));
    root.update(cx, |root, cx| {
        root.state.ui.show_settings = true;
        cx.notify();
    });
    draw(cx);
    root.read_with(cx, |root, app| {
        let open = root.commands.open.as_ref().unwrap();
        assert_eq!(
            matching_actions(root, open.search.read(app).value(), open.supports),
            [ReviewAction::NextFile]
        );
    });
    cx.simulate_keystrokes("enter escape");
    cx.update(|_, app| {
        assert!(app.global::<Delivery>().0.is_empty());
        assert!(!root.read(app).commands.is_open());
    });
}
