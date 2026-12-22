use std::{cell::Cell, rc::Rc};

use gpui::{
    point, size, App, Context, Modifiers, Render, ScrollDelta, ScrollHandle, ScrollEvent,
    TestAppContext, TouchPhase, VisualTestContext, Window,
};

use super::*;

const LONG: &str = "This review explains the new settings screen and follows the original flow. The same text should fill a normal line before wrapping.";

fn text(id: &'static str, text: &'static str) -> AnyElement {
    div()
        .debug_selector(|| id.into())
        .child(text)
        .into_any_element()
}

fn gallery(ids: [&'static str; 3]) -> AnyElement {
    thumbnail_row(ids.map(|id| {
        div()
            .w(px(72.))
            .h(px(48.))
            .debug_selector(|| id.into())
            .into_any_element()
    }))
    .into_any_element()
}

#[derive(Default)]
struct Document {
    scroll: ScrollHandle,
    clicks: Rc<Cell<usize>>,
}

impl Render for Document {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let clicks = self.clicks.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .text_size(px(14.))
            .child(heading(1, &window.text_style(), |_| {
                text("heading", "Settings review")
            }))
            .child(list_row(
                "parent",
                "☑".into(),
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(text("parent-text", LONG))
                    .child(list_row("nested", "•".into(), text("nested-text", LONG), p))
                    .child(list_row(
                        "nested-sibling",
                        "☐".into(),
                        text("nested-sibling-text", "Keep this task on one line."),
                        p,
                    ))
                    .into_any_element(),
                p,
            ))
            .child(table(
                "comparison",
                vec![text("before", "Before"), text("after", "After")],
                vec![
                    vec![gallery(["b1", "b2", "b3"]), gallery(["a1", "a2", "a3"])],
                    vec![
                        text("before-description", LONG),
                        text("after-description", "New"),
                    ],
                    vec![text("note", "Some rows omit the last cell.")],
                    vec![text("left", "Still left"), text("right", "Still right")],
                ],
                p,
            ))
            .child(
                table(
                    "wide",
                    vec![
                        text("one", "One"),
                        text("two", "Two"),
                        text("three", "Three"),
                        text("four", "Four"),
                        text("five", "Five"),
                    ],
                    vec![vec![
                        text("one-body", "text"),
                        text("two-body", "text"),
                        text("three-body", "text"),
                        text("four-body", "text"),
                        div()
                            .id("cell-link")
                            .debug_selector(|| "cell-link".into())
                            .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
                            .child("Open details")
                            .into_any_element(),
                    ]],
                    p,
                )
                .debug_selector(|| "wide-table".into())
                .track_scroll(&self.scroll),
            )
    }
}

fn draw(window: &mut Window, app: &mut App) {
    window.refresh();
    window.draw(app).clear(app);
}

fn bounds(cx: &mut VisualTestContext, id: &'static str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
}

#[gpui::test]
fn nested_lists_and_comparison_table_keep_readable_widths(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Document::default());
    let mut previous_height = None;

    for width in [400., 800., 1400.] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.update(draw);

        let heading = bounds(cx, "heading");
        let parent = bounds(cx, "parent-text");
        let nested = bounds(cx, "nested-text");
        let sibling = bounds(cx, "nested-sibling-text");
        assert!(heading.size.height > sibling.size.height);
        assert!(heading.bottom() <= parent.top());
        assert!(parent.bottom() <= nested.top());
        assert!(nested.bottom() <= sibling.top());
        assert!(nested.left() > parent.left());
        assert_eq!(nested.left(), sibling.left());
        assert_eq!(nested.right(), parent.right());
        assert!(nested.size.width > px(width - 80.));
        assert!(nested.size.height <= sibling.size.height * 4.);

        let before = bounds(cx, "before");
        let after = bounds(cx, "after");
        let before_description = bounds(cx, "before-description");
        let after_description = bounds(cx, "after-description");
        assert!(sibling.bottom() <= before.top());
        assert!(before.right() < after.left());
        assert_eq!(before.top(), after.top());
        assert!(before.size.width > px(width / 2. - 30.));
        assert_eq!(before.size.width, after.size.width);
        assert_eq!(before.left(), before_description.left());
        assert_eq!(after.left(), after_description.left());
        assert_eq!(before_description.top(), after_description.top());
        assert_eq!(before.left(), bounds(cx, "left").left());
        assert_eq!(after.left(), bounds(cx, "right").left());
        let note = bounds(cx, "note");
        assert!(
            before_description.bottom() <= note.top(),
            "{width}: {before_description:?} overlaps {note:?}"
        );
        if let Some(previous) = previous_height.replace(before_description.size.height) {
            assert!(before_description.size.height < previous);
        } else {
            assert!(before_description.size.height > after_description.size.height);
            assert!(before_description.size.height < after_description.size.height * 10.);
        }

        for (ids, column) in [(["b1", "b2", "b3"], before), (["a1", "a2", "a3"], after)] {
            let first = bounds(cx, ids[0]);
            let second = bounds(cx, ids[1]);
            let third = bounds(cx, ids[2]);
            assert_eq!(first.left(), column.left());
            assert_eq!(first.top(), second.top());
            assert!(first.right() < second.left() && second.right() <= column.right());
            if width == 400. {
                assert_eq!(third.left(), first.left());
                assert!(third.top() > first.bottom());
            } else {
                assert_eq!(first.top(), third.top());
                assert!(second.right() < third.left() && third.right() <= column.right());
            }
            assert!(third.bottom() < before_description.top());
        }
    }
}

#[gpui::test]
fn wide_table_scrolls_without_widening_document_and_keeps_cell_clicks(cx: &mut TestAppContext) {
    let scroll = ScrollHandle::new();
    let clicks = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, _| Document {
        scroll: scroll.clone(),
        clicks: clicks.clone(),
    });
    cx.simulate_resize(size(px(400.), px(900.)));
    cx.update(draw);

    let viewport = bounds(cx, "wide-table");
    let link = bounds(cx, "cell-link");
    assert!(viewport.right() <= px(400.));
    assert!(scroll.max_offset().x > px(300.));
    assert!(link.left() > viewport.right());

    cx.simulate_event(ScrollEvent {
        source: gpui::ScrollSource::Pointer,
        position: viewport.center(),
        delta: ScrollDelta::Pixels(point(px(-400.), px(0.))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    cx.update(draw);
    let link = bounds(cx, "cell-link");
    assert!(link.right() <= viewport.right());
    assert_eq!(link.left(), bounds(cx, "five").left());
    cx.simulate_mouse_move(link.center(), None, Modifiers::none());
    cx.simulate_click(link.center(), Modifiers::none());
    assert_eq!(clicks.get(), 1, "{link:?} in {viewport:?}");
}
