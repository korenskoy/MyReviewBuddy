use std::rc::Rc;

use gpui::{
    div, point, prelude::*, px, size, Bounds, ClipboardItem, Context, Entity, Focusable, Modifiers,
    MouseButton, Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString, StyledText,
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
    cx.update(|window, app| window.draw(app).clear(app));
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

#[gpui::test]
fn open_code_summary_error_can_be_selected_without_changing_diagnostic_copy(cx: &mut TestAppContext) {
    use crate::pr_store::TaskState;
    use review_buddy_core::{
        ai::{Action, Failure, Profile, Provider, ProviderError},
        language::InterfaceLanguage,
    };

    const CAUSE: &str =
        "OpenCode: the model request failed. Check the selected model and its OpenCode credentials.";
    let mut fixture = Harness::new();
    fixture.load();
    fixture.app.ui.show_sidebar = false;
    fixture.services.update_settings(|s| s.interface_language = InterfaceLanguage::Russian);
    let failure = Failure::new(
        Action::Summary,
        Profile { provider: Provider::OpenCode, ..Profile::default() },
        "run",
        ProviderError::Failed(CAUSE.into()),
    );
    fixture.s().summary_state = TaskState::AiFailed(failure.clone());
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let state = std::mem::replace(&mut fixture.app, spare);
    cx.update(bind_keys);
    let (_, cx) = cx.add_window_view(move |w, cx| {
        let (_, jobs) = Spawner::inline();
        let (_, idle) = async_channel::bounded(1);
        ReviewBuddyWindow::new(state, jobs, idle, false, w, cx)
    });
    click(cx, "ai-summary-tab");
    let message = format!("OpenCode · Сводка · {CAUSE}");
    for width in [650., 1440.] {
        cx.simulate_resize(size(px(width), px(860.)));
        draw(cx);
        seed_clipboard(cx);
        copy_scope(cx, "ai-error-message-Summary", &message);
    }

    click(cx, "ai-copy-error");
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some(failure.diagnostic().as_str()),
    );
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
    cx.update(|w, app| w.focus(&editor.focus_handle(app), app));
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
    cx.simulate_event(ScrollEvent {
        source: gpui::ScrollSource::Pointer,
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
    use crate::tests::support::Opts;
    const ANSWER: &str = "First **answer**\n\n![AI image](ai.png)\n\nSecond `answer`.";
    let mut fixture = Harness::with(Opts { flaky: true, ..Opts::default() });
    let fake = fixture.flaky.clone().unwrap();
    fixture.load();
    fixture.app.ui.show_sidebar = false;
    let path = fixture.path(0);
    let store = fixture.s();
    store.show_overview = false;
    store.detail.as_mut().unwrap().head_repo_name_with_owner = Some("demo/synthetic".into());
    store.detail.as_mut().unwrap().head_oid = "c".repeat(40);
    store.detail.as_mut().unwrap().body =
        "**First paragraph**\nA hard newline.\n\nSecond `paragraph`.".into();
    store.summary = Some(AISummary {
        summary: "**Summary prose**\n\n![AI image](summary.png)".into(),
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
    let message = DiscussMessage::new(Role::Assistant, ANSWER);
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
            ANSWER
        )
    });
    assert!(fake.markdown_image_paths.lock().unwrap().is_empty());
    assert!(fixture.one_shot.configs().is_empty());
}

#[gpui::test]
fn overview_copies_bot_task_labels_without_hidden_markers(cx: &mut TestAppContext) {
    use review_buddy_core::{ConversationComment, PRConversation};

    let mut fixture = Harness::new();
    fixture.demo.set_detail(|detail| {
        detail.body.clear();
        detail.conversation = Some(PRConversation {
            comments: vec![ConversationComment {
                id: "bot-tasks".into(),
                author: "review-bot".into(),
                author_avatar_url: None,
                body: concat!(
                    "Review skipped.\n\n",
                    "> [!IMPORTANT]\n>\n> - [ ] <!-- retry --> Retry review\n\n",
                    "- [ ] <!-- request --> Ask for a review\n",
                    "- [x] <!-- auto --> **Autofix** completed.\n\n",
                    "[Open the report](https://example.test/report)",
                ).into(),
                created_at: chrono::DateTime::from_timestamp(1_750_000_000, 0).unwrap(),
                url: None,
            }],
            ..Default::default()
        });
    });
    fixture.load();
    fixture.s().set_threads(Default::default());
    fixture.s().show_overview = true;
    fixture.app.ui.show_sidebar = false;
    cx.update(bind_keys);
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let state = std::mem::replace(&mut fixture.app, spare);
    let (_, cx) = cx.add_window_view(move |w, cx| {
        let (_, jobs) = Spawner::inline();
        let (_, idle) = async_channel::bounded(1);
        ReviewBuddyWindow::new(state, jobs, idle, false, w, cx)
    });
    for width in [460., 1120.] {
        cx.simulate_resize(size(px(width), px(1200.)));
        draw(cx);
        copy_scope(
            cx,
            "conversation-markdown-bot-tasks",
            "Review skipped.\n\nRetry review\n\nAsk for a review\nAutofix completed.\n\nOpen the report",
        );
    }
}

#[gpui::test]
fn pr_markdown_layout_selection_and_media_are_shared_between_surfaces(cx: &mut TestAppContext) {
    use crate::tests::support::Opts;
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};

    let mut fixture = Harness::with(Opts {
        flaky: true,
        ..Opts::default()
    });
    fixture.load();
    fixture.app.ui.show_sidebar = false;
    let fake = fixture.flaky.clone().unwrap();
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&[17, 34, 51, 255].repeat(8), 4, 2, ExtendedColorType::Rgba8)
        .unwrap();
    *fake.markdown_image_fixture.lock().unwrap() = Some(png);

    let store = fixture.s();
    store.show_overview = true;
    let detail = store.detail.as_mut().unwrap();
    detail.base_oid = "b".repeat(40);
    detail.head_oid = "c".repeat(40);
    detail.head_repo_name_with_owner = Some("demo/synthetic".into());
    const LONG_LABEL: &str = concat!(
        "See the full route and how it changes between the initial screen and the final one. ",
        "This description stays readable when the pane gets narrower than the text. ",
        "Each step explains what the reviewer should expect to see in the desktop app."
    );
    let mut source = include_str!("fixtures/pr-render-qa.md")
        .replace("See #42 for background.", "#42 has background.")
        .replace(
            "## Before and after",
            "3. First ordered item.\n4. Second ordered item.\n\n## Before and after",
        )
        .replace(
            "The assertion now passes.",
            "[Test result](https://example.test/fixture) now passes.",
        )
        .replace(
            "</details>",
            "\n![Hidden screenshot](hidden.png)\n\n</details>",
        );
    source.push_str(&format!(
        "\n\n<details><summary>{LONG_LABEL}</summary>More route notes</details>\n"
    ));
    detail.body = source.clone();
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);

    let platform = cx.clone();
    cx.update(bind_keys);
    cx.update(TextEditor::bind_keys);
    let (root, cx) = cx.add_window_view(move |w, cx| {
        let (_, jobs) = Spawner::inline();
        let (_, idle) = async_channel::bounded(1);
        ReviewBuddyWindow::new(app, jobs, idle, false, w, cx)
    });
    cx.simulate_resize(size(px(1200.), px(1300.)));
    draw(cx);
    draw(cx);

    let parent = bounds(cx, "markdown-block-[2, 1, 0]");
    let nested = bounds(cx, "markdown-block-[2, 1, 1, 1, 1, 0, 0]");
    let after_list = bounds(cx, "markdown-block-[3]");
    assert!(nested.left() > parent.left());
    assert!(nested.size.width > px(100.));
    assert!(nested.top() >= parent.bottom() && nested.bottom() < after_list.top());

    let issue = bounds(cx, "markdown-block-[1]");
    let issue_link = point(issue.left() + px(2.), issue.top() + px(5.));
    cx.simulate_mouse_move(issue_link, None, Modifiers::none());
    cx.simulate_click(issue_link, Modifiers::none());
    assert_eq!(
        platform.opened_url().as_deref(),
        Some("https://github.com/demo/synthetic/issues/42")
    );

    let before_one = bounds(cx, "markdown-loaded-Before 1");
    let before_two = bounds(cx, "markdown-loaded-Before 2");
    let after_one = bounds(cx, "markdown-loaded-After 1");
    assert_eq!(before_one.top(), before_two.top());
    assert!(before_one.right() <= before_two.left() && before_two.right() < after_one.left());
    assert_eq!(fake.markdown_image_paths.lock().unwrap().len(), 4);
    assert!(cx
        .debug_bounds("markdown-loaded-Hidden screenshot")
        .is_none());

    let final_cell = bounds(cx, "markdown-cell-[7]-2-2");
    drag(
        cx,
        point(issue.left() + px(1.), issue.top() + px(5.)),
        point(final_cell.right() - px(2.), final_cell.center().y),
    );
    expect_copy(cx, concat!(
        "#42 has background. The sample UI opens the safety checklist after the SettingsView transition.\n\n",
        "The outgoing screen becomes inactive immediately.\nTest the transitions on desktop, then check the next steps.\n\n",
        "On the base revision, the expect(route).toBe('Backup') check fails.\nOn the new revision, both checks pass.\n\n",
        "Keep a readable nested list with enough width for inline code and full words.\n",
        "Record a synthetic test with npm test -- path/to/fixture.\n\n",
        "First ordered item.\nSecond ordered item.\n\nBefore and after\n\n",
        "The rows below exercise real table layout with images and normal text.\n\n",
        "Before\tAfter\n\nCheck\tBase revision\tCurrent revision\n",
        "Transition\tThe new screen replaces the original in one frame.\tBoth screens are visible during the animation.\n",
        "Test fixture\tExpected: backup.\tTest result now passes."
    ));
    let cell_link = point(final_cell.left() + px(3.), final_cell.center().y);
    cx.simulate_mouse_move(cell_link, None, Modifiers::none());
    cx.simulate_click(cell_link, Modifiers::none());
    assert_eq!(
        platform.opened_url().as_deref(),
        Some("https://example.test/fixture")
    );

    let toggle = "markdown-details-Details of the route";
    let details_block = "markdown-block-[8]";
    let label_id = "markdown-details-label-Details of the route";
    let long_label_id = format!("markdown-details-label-{LONG_LABEL}");
    for width in [1200., 600.] {
        cx.simulate_resize(size(px(width), px(1300.)));
        draw(cx);
        let check_layout = |cx: &mut VisualTestContext| {
            let row = bounds(cx, toggle);
            let label = bounds(cx, label_id);
            assert!(
                label.size.width > px(140.) && label.size.height <= px(24.),
                "{width}: {label:?}"
            );
            assert!(row.left() < label.left() && label.right() <= row.right());
            assert!(label.bottom() <= row.bottom());

            let details = bounds(cx, details_block);
            let long_label = bounds(cx, &long_label_id);
            assert!(details.bottom() <= long_label.top());
            if width == 600. {
                assert!(long_label.size.height > label.size.height);
                assert!(long_label.size.height <= label.size.height * 5.);
            }
            assert!(long_label.bottom() < bounds(cx, "overview-checks").top());
        };

        check_layout(cx);
        let collapsed_height = bounds(cx, details_block).size.height;
        click(cx, toggle);
        draw(cx);
        check_layout(cx);
        assert!(bounds(cx, details_block).size.height > collapsed_height);
        assert!(cx
            .debug_bounds("markdown-loaded-Hidden screenshot")
            .is_some());
        assert_eq!(fake.markdown_image_paths.lock().unwrap().len(), 5);
        click(cx, toggle);
        assert_eq!(bounds(cx, details_block).size.height, collapsed_height);
    }

    click(cx, "files-tab");
    cx.simulate_resize(size(px(525.), px(1050.)));
    click(cx, "pr-description");
    let parent = bounds(cx, "markdown-block-[2, 1, 0]");
    let child = bounds(cx, "markdown-block-[2, 1, 1, 1, 1, 0, 0]");
    let following = bounds(cx, "markdown-block-[3]");
    assert!(child.size.width > px(150.));
    assert!(child.top() >= parent.bottom() && child.bottom() < following.top());
    let description = bounds(cx, "pr-description-body");
    assert!(description.right() <= px(525.));
    let viewport = bounds(cx, "markdown-table-[7]");
    let right_header = bounds(cx, "markdown-cell-[7]-0-2");
    assert_eq!(
        right_header.left(),
        bounds(cx, "markdown-cell-[7]-1-2").left()
    );
    assert!(right_header.right() > viewport.right());
    scroll_pixels(cx, description.center(), 0., -520.);
    let viewport = bounds(cx, "markdown-table-[7]");
    assert!(viewport.top() < description.bottom() && viewport.bottom() > description.top());
    scroll_pixels(
        cx,
        point(
            viewport.center().x,
            viewport
                .center()
                .y
                .clamp(description.top() + px(2.), description.bottom() - px(2.)),
        ),
        -220.,
        0.,
    );
    let right_header = bounds(cx, "markdown-cell-[7]-0-2");
    assert!(right_header.right() <= viewport.right());
    assert_eq!(bounds(cx, "pr-description-body"), description);
    let collapsed_height = bounds(cx, details_block).size.height;
    click(cx, toggle);
    assert!(bounds(cx, details_block).size.height > collapsed_height);
    assert_eq!(fake.markdown_image_paths.lock().unwrap().len(), 5);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.state
                .current_pr()
                .unwrap()
                .detail
                .as_ref()
                .unwrap()
                .body,
            source
        );
    });
    assert!(fixture.one_shot.configs().is_empty());
}

fn scroll_pixels(cx: &mut VisualTestContext, position: Point<Pixels>, x: f32, y: f32) {
    let modifiers = Modifiers::none();
    cx.simulate_mouse_move(position, None, modifiers);
    cx.simulate_event(ScrollEvent {
        source: gpui::ScrollSource::Pointer,
        position,
        delta: ScrollDelta::Pixels(point(px(x), px(y))),
        modifiers,
        touch_phase: TouchPhase::Moved,
    });
    draw(cx);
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
