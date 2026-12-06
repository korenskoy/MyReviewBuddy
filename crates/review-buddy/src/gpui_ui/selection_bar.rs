use gpui::{
    canvas, div, point, px, size, AnyElement, AvailableSpace, Bounds, Context, InteractiveElement,
    IntoElement, ListState, ParentElement, Pixels, Point, Size, StatefulInteractiveElement, Styled,
};
use review_buddy_core::{review::keybindings::ReviewAction, DiffSide};
use std::{cell::Cell, rc::Rc};

use super::{review_action, ReviewBuddyWindow};
use crate::gpui_ui::{
    controls::{button, ButtonKind, Palette},
    i18n::{plural, t},
};

#[derive(Clone)]
pub(super) struct Tip {
    pub row: usize,
    pub side: DiffSide,
    pub column: Option<usize>,
    position: Rc<Cell<Option<(Bounds<Pixels>, Pixels)>>>,
}

impl Tip {
    pub fn new(row: usize, side: DiffSide, column: Option<usize>) -> Self {
        Self {
            row,
            side,
            column,
            position: Rc::default(),
        }
    }

    pub fn record(&self, bounds: Bounds<Pixels>, text: Option<(Pixels, Pixels, Pixels)>) {
        let x = if let Some((start, end, caret)) = text {
            let (start, end) = (bounds.left() + start, bounds.left() + end);
            if end < bounds.left() || start >= bounds.right() {
                return;
            }
            (bounds.left() + caret).clamp(bounds.left(), bounds.right())
        } else {
            bounds.left()
        };
        self.position.set(Some((bounds, x)));
    }
}

pub(super) fn render(
    list: &ListState,
    tip: Tip,
    count: i64,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> AnyElement {
    let action = |id, label, action, kind| {
        button(id, label, kind, p)
            .h(px(22.))
            .debug_selector(move || String::from(id))
            .on_click(cx.listener(move |root, _, _, cx| {
                if review_action(root, action) {
                    cx.notify();
                }
            }))
    };
    let mut bar = div()
        .id("selection-bar")
        .debug_selector(|| "selection-bar".into())
        .block_mouse_except_scroll()
        .flex()
        .items_center()
        .gap_1()
        .p_1()
        .text_size(px(11.))
        .bg(p.panel)
        .border_1()
        .border_color(p.border)
        .rounded_md()
        .shadow_md()
        .child(action(
            "comment-selection",
            t("Comment", "Комментарий"),
            ReviewAction::Comment,
            ButtonKind::Primary,
        ))
        .child(action(
            "discuss-selection",
            t("Discuss", "Обсудить"),
            ReviewAction::Discuss,
            ButtonKind::Normal,
        ))
        .child(div().text_color(p.muted).whitespace_nowrap().child(format!(
            "{count} {}",
            plural(count as usize, "line", "lines", "строка", "строки", "строк")
        )))
        .into_any_element();
    let list = list.clone();
    canvas(
        move |_, window, cx| {
            // This sibling runs after the list prepaints the visible rows.
            let (row, x) = tip.position.get()?;
            let viewport = list.viewport_bounds();
            let bar_size = bar.layout_as_root(
                size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                window,
                cx,
            );
            let origin = position(viewport, row, x, bar_size)?;
            bar.prepaint_at(origin, window, cx);
            Some(bar)
        },
        |_, bar, window, cx| {
            if let Some(mut bar) = bar {
                bar.paint(window, cx);
            }
        },
    )
    .absolute()
    .size(px(0.))
    .into_any_element()
}

fn position(
    viewport: Bounds<Pixels>,
    row: Bounds<Pixels>,
    x: Pixels,
    bar: Size<Pixels>,
) -> Option<Point<Pixels>> {
    let inset = px(3.);
    let left = viewport.left() + inset;
    let right = viewport.right() - inset - bar.width;
    if right < left || !viewport.intersects(&row) {
        return None;
    }
    let below = row.bottom() + inset;
    let y = if below + bar.height <= viewport.bottom() - inset {
        below
    } else {
        row.top() - inset - bar.height
    };
    (y >= viewport.top() + inset).then(|| point(x.clamp(left, right), y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_to_viewport_without_covering_the_endpoint() {
        let viewport = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(100.)));
        let row = |top| Bounds::new(point(px(25.), px(top)), size(px(280.), px(20.)));
        let bar = size(px(160.), px(28.));
        assert_eq!(
            position(viewport, row(16.), px(31.), bar),
            Some(point(px(31.), px(39.)))
        );
        assert_eq!(
            position(viewport, row(112.), px(300.), bar),
            Some(point(px(147.), px(81.)))
        );
        assert_eq!(position(viewport, row(0.), px(31.), bar), None);
        assert_eq!(position(viewport, row(120.), px(31.), bar), None);
        assert_eq!(
            position(viewport, row(80.), px(31.), size(px(300.), px(28.))),
            None
        );
    }
}
