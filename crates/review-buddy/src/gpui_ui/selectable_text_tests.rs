use std::rc::Rc;

use gpui::{
    div, point, prelude::*, px, size, Bounds, ClipboardItem, Context, Entity, Modifiers,
    MouseButton, Pixels, Point, Render, ScrollDelta, ScrollWheelEvent, SharedString, StyledText,
    TestAppContext, TouchPhase, VisualTestContext, Window,
};
use review_buddy_core::{
    ai::transcript::{DiscussMessage, Role},
    AISummary, DiffSide, ReadingItem, Risk,
};

use super::{bind_keys, Document, Frame, Hit, Palette, COPY};
use crate::{
    app::AppState,
    gpui_ui::{
        discuss, review::markdown, settings::font::CodeTypography, shell::ReviewBuddyWindow,
        text_editor::TextEditor,
    },
    rt::Spawner,
    tests::support::{first_addition, Harness},
};

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, app| window.draw(app).clear());
    cx.run_until_parked();
}

fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    let m = Modifiers::none();
    cx.simulate_mouse_move(from, None, m);
    cx.simulate_mouse_down(from, MouseButton::Left, m);
    cx.simulate_mouse_move(to, MouseButton::Left, m);
    draw(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, m);
}

fn expect_copy(cx: &mut VisualTestContext, expected: &str) {
    cx.simulate_keystrokes(COPY);
    cx.update(|_, app| {
        assert_eq!(
            app.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(expected)
        );
    });
}

fn seed_clipboard(cx: &mut VisualTestContext) {
    cx.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("unchanged".into())));
}

fn caret(hit: &Hit, at: usize) -> Point<Pixels> {
    hit.layout.position_for_index(at).unwrap() + point(px(0.1), hit.layout.line_height() / 2.)
}

const TEXT: &str = "Начало и несколько слов перед 👩🏽‍💻 и е\u{301}щё один хвост.";
const SELECTED: &str = "👩🏽‍💻 и е\u{301}щё";

struct Fixture {
    pr: usize,
    first: Rc<Frame>,
    second: Rc<Frame>,
    editor: Entity<TextEditor>,
}

impl Render for Fixture {
    fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(w);
        let mut first = Document::default();
        let mut second = Document::default();
        let text: SharedString = TEXT.into();
        let body = first.part("", text.clone(), StyledText::new(text), vec![], p);
        let right: SharedString = "другая область".into();
        let other = second.part("", right.clone(), StyledText::new(right), vec![], p);
        self.first = first.frame.clone();
        self.second = second.frame.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(150.))
            .child(first.finish(format!("pr-{}-alpha", self.pr), div().child(body)))
            .child(second.finish(format!("pr-{}-beta", self.pr), div().child(other)))
            .child(self.editor.clone())
    }
}

#[gpui::test]
fn drag_copies_partial_wrapped_cyrillic_and_whole_graphemes(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (view, cx) = cx.add_window_view(|_, cx| Fixture {
        pr: 1,
        first: Rc::default(),
        second: Rc::default(),
        editor: cx.new(|cx| TextEditor::new("editor text", cx)),
    });
    draw(cx);
    let start = TEXT.find(SELECTED).unwrap();
    let (from, to) = view.read_with(cx, |view, _| {
        let hits = view.first.hits.borrow();
        let hit = &hits[0];
        assert!(hit.layout.bounds().size.height > hit.layout.line_height());
        (caret(hit, start), caret(hit, start + SELECTED.len()))
    });
    drag(cx, to, from);
    expect_copy(cx, SELECTED);
    view.read_with(cx, |view, _| {
        assert_eq!(
            *view.first.selection.borrow(),
            start..start + SELECTED.len()
        );
    });
}

#[gpui::test]
fn copy_does_not_cross_regions_prs_or_editor_focus(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    cx.update(TextEditor::bind_keys);
    let (view, cx) = cx.add_window_view(|_, cx| Fixture {
        pr: 1,
        first: Rc::default(),
        second: Rc::default(),
        editor: cx.new(|cx| TextEditor::new("editor text", cx)),
    });
    draw(cx);
    let first = view.read_with(cx, |view, _| {
        let hits = view.first.hits.borrow();
        (caret(&hits[0], 0), caret(&hits[0], "Начало".len()))
    });
    drag(cx, first.0, first.1);
    expect_copy(cx, "Начало");
    let second = view.read_with(cx, |view, _| caret(&view.second.hits.borrow()[0], 0));
    cx.simulate_click(second, Modifiers::none());
    seed_clipboard(cx);
    expect_copy(cx, "unchanged");
    drag(cx, first.0, first.1);
    view.update(cx, |view, cx| {
        view.pr = 2;
        cx.notify();
    });
    draw(cx);
    expect_copy(cx, "unchanged");
    let editor = view.read_with(cx, |view, _| view.editor.clone());
    cx.update(|w, app| editor.read(app).focus(w, app));
    let command = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.simulate_keystrokes(&format!("{command}-a"));
    expect_copy(cx, "editor text");
}

#[gpui::test]
fn selectable_link_opens_on_click_but_not_on_drag(cx: &mut TestAppContext) {
    struct Links;
    impl Render for Links {
        fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let p = Palette::for_window(w);
            let code = CodeTypography::from_settings(&Default::default(), w);
            div().w(px(275.)).child(markdown::render_selectable(
                "[documentation](https://example.test/docs)\n\n[local](file:///tmp/x)",
                p,
                &code,
                w,
                "links",
            ))
        }
    }
    let platform = cx.clone();
    cx.update(bind_keys);
    let (_, cx) = cx.add_window_view(|_, _| Links);
    draw(cx);
    let body = cx.debug_bounds("links").unwrap();
    let first = point(body.left() + px(1.), body.top() + px(4.));
    let last = point(body.right() - px(2.), body.bottom() - px(3.));
    drag(cx, first, last);
    assert_eq!(platform.opened_url(), None);
    expect_copy(cx, "documentation\n\n[local](file:///tmp/x)");
    // Both endpoints are inside the same link. A drag must still suppress activation.
    drag(cx, first, first + point(px(25.), px(0.)));
    assert_eq!(platform.opened_url(), None);
    cx.simulate_click(point(first.x, last.y), Modifiers::none());
    assert_eq!(platform.opened_url(), None);
    cx.simulate_click(first, Modifiers::none());
    assert_eq!(
        platform.opened_url().as_deref(),
        Some("https://example.test/docs")
    );
}

#[gpui::test]
fn drag_keeps_its_anchor_when_the_scroll_view_moves(cx: &mut TestAppContext) {
    const SOURCE: &str = "**First**\n\nSecond\n\nThird\n\nFourth\n\n`Last`";
    struct ScrollFixture;
    impl Render for ScrollFixture {
        fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let p = Palette::for_window(w);
            let code = CodeTypography::from_settings(&Default::default(), w);
            div()
                .id("selection-scroll")
                .debug_selector(|| "selection-scroll".into())
                .w(px(150.))
                .h(px(45.))
                .overflow_y_scroll()
                .child(markdown::render_selectable(
                    SOURCE,
                    p,
                    &code,
                    w,
                    "scrolling-text",
                ))
        }
    }

    cx.update(bind_keys);
    let (_, cx) = cx.add_window_view(|_, _| ScrollFixture);
    draw(cx);
    let viewport = bounds(cx, "selection-scroll");
    let start = point(viewport.left() + px(1.), viewport.top() + px(4.));
    let end = point(viewport.right() - px(2.), viewport.bottom() - px(3.));
    let modifiers = Modifiers::none();
    cx.simulate_mouse_move(start, None, modifiers);
    cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
    cx.simulate_event(ScrollWheelEvent {
        position: end,
        delta: ScrollDelta::Pixels(point(px(0.), px(-200.))),
        modifiers,
        touch_phase: TouchPhase::Moved,
    });
    draw(cx);
    cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
    expect_copy(cx, "First\n\nSecond\n\nThird\n\nFourth\n\nLast");
}

#[gpui::test]
fn discuss_summary_and_both_descriptions_copy_rendered_markdown(cx: &mut TestAppContext) {
    let mut fixture = Harness::new();
    fixture.load();
    fixture.app.ui.show_sidebar = false;
    let path = fixture.path(0);
    let store = fixture.s();
    store.show_overview = false;
    store.detail.as_mut().unwrap().body =
        "**First paragraph**\nA hard newline.\n\nSecond `paragraph`.".into();
    store.summary = Some(AISummary {
        summary: "**Summary prose**".into(),
        reading_order: vec![ReadingItem {
            path,
            reason: "Read this `first`.".into(),
        }],
        risks: vec![Risk {
            path: None,
            description: "Risk description.".into(),
        }],
        head_sha: None,
        run: None,
        created_at: None,
    });
    let pr = store.pr_ref.clone();
    store.select(0, DiffSide::Right, first_addition(store, 0), false, None);
    let thread = discuss::start_selected(&mut fixture.app).unwrap();
    let store = fixture.s();
    let message = DiscussMessage::new(Role::Assistant, "First **answer**\n\nSecond `answer`.");
    let message_id = message.id.clone();
    store.discuss_threads.get_mut(&thread).unwrap().messages = vec![message];
    store.controllers.remove(&thread);
    fixture.app.ui.show_discuss_panel = false;
    cx.update(bind_keys);
    cx.update(TextEditor::bind_keys);
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);
    let (root, cx) = cx.add_window_view(move |w, cx| {
        let (_, jobs) = Spawner::inline();
        let (_, idle) = async_channel::bounded(1);
        ReviewBuddyWindow::new(app, jobs, idle, false, w, cx)
    });
    cx.simulate_resize(size(px(1400.), px(950.)));

    click(cx, "pr-description");
    copy_scope(
        cx,
        &format!("description-selection-{pr}"),
        "First paragraph\nA hard newline.\n\nSecond paragraph.",
    );
    click(cx, "pr-description");
    click(cx, "ai-summary-tab");
    let summary = bounds(cx, &format!("summary-selection-{pr}"));
    let risk = cx.debug_bounds("ai-risk-reason-0").unwrap();
    let start = point(summary.left() + px(1.), summary.top() + px(21.));
    let end = point(risk.right() - px(1.), risk.bottom() - px(4.));
    drag(cx, start, end);
    expect_copy(cx, "Summary prose\n\nRead this first.\n\nRisk description.");
    click(cx, "ai-summary-tab");
    click(cx, "overview-tab");
    copy_scope(
        cx,
        &format!("overview-description-selection-{pr}"),
        "First paragraph\nA hard newline.\n\nSecond paragraph.",
    );
    click(cx, "files-tab");
    root.update(cx, |root, cx| {
        root.state.ui.show_discuss_panel = true;
        cx.notify();
    });
    draw(cx);
    copy_scope(
        cx,
        &format!("discuss-selection-{pr}-{thread}-{message_id}"),
        "First answer\n\nSecond answer.",
    );
    click(cx, &format!("discuss-copy-{message_id}"));
    cx.update(|_, app| {
        assert_eq!(
            app.read_from_clipboard().unwrap().text().unwrap(),
            "First **answer**\n\nSecond `answer`."
        )
    });
    assert!(fixture.one_shot.configs().is_empty());
}

fn bounds(cx: &mut VisualTestContext, id: &str) -> Bounds<Pixels> {
    cx.debug_bounds(Box::leak(id.to_owned().into_boxed_str()))
        .unwrap_or_else(|| panic!("missing {id}"))
}

fn click(cx: &mut VisualTestContext, id: &str) {
    draw(cx);
    let at = bounds(cx, id).center();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
}

fn copy_scope(cx: &mut VisualTestContext, id: &str, expected: &str) {
    let body = bounds(cx, id);
    drag(
        cx,
        point(body.left() + px(1.), body.top() + px(4.)),
        point(body.right() - px(2.), body.bottom() - px(3.)),
    );
    expect_copy(cx, expected);
}
