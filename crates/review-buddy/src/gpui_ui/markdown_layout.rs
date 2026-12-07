//! Layout for rendered Markdown children. Give the document a definite available width.

use gpui::{
    div, prelude::*, px, relative, AnyElement, Div, ElementId, FontWeight, SharedString, Stateful,
    TextStyle,
};

use super::controls::{check_square, Palette};

pub(crate) fn list_row(
    id: impl Into<ElementId>,
    marker: SharedString,
    body: AnyElement,
    palette: Palette,
) -> Stateful<Div> {
    let indent = (marker.chars().count() as f32 * 8.).max(18.) + 6.;
    marked_row(id, marker, indent, body, palette).min_h(px(18.))
}

pub(super) fn task_row(
    id: impl Into<ElementId>,
    checked: bool,
    body: AnyElement,
    palette: Palette,
) -> Stateful<Div> {
    marked_row(id, check_square(checked, palette).mt(px(2.)), 24., body, palette)
        .min_h(px(18.))
}

pub(super) fn marked_row(
    id: impl Into<ElementId>,
    marker: impl IntoElement,
    indent: f32,
    body: AnyElement,
    palette: Palette,
) -> Stateful<Div> {
    // Measure the text at the padded width of the row. A zero-basis flex
    // sibling can be measured at zero inside intrinsically sized quotes.
    div()
        .id(id)
        .relative()
        .w_full()
        .min_w_0()
        .pl(px(indent))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .whitespace_nowrap()
                .text_color(palette.muted)
                .child(marker),
        )
        .child(body)
}

/// Each cell is one rendered element. Missing cells leave empty tracks in their row.
/// Use `thumbnail_row` as the cell content when a cell contains a group of images.
pub(crate) fn table(
    id: impl Into<ElementId>,
    header: Vec<AnyElement>,
    rows: Vec<Vec<AnyElement>>,
    palette: Palette,
) -> Stateful<Div> {
    let columns = rows.iter().map(Vec::len).fold(header.len(), usize::max);
    let viewport = div()
        .id(id)
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .overflow_x_scroll();
    if columns == 0 {
        return viewport;
    }

    // GPUI grid auto-rows can collapse when measured text wraps. Give each flex
    // row the same column widths so its height follows the tallest cell.
    let column_width = relative(1. / columns as f32);
    let grid = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w(px(144. * columns as f32))
        .border_t_1()
        .border_l_1()
        .border_color(palette.border)
        .children(
            std::iter::once(header)
                .chain(rows)
                .enumerate()
                .map(|(row, cells)| {
                    div().id(("markdown-row", row)).flex().flex_shrink_0().children(
                        cells
                            .into_iter()
                            .map(Some)
                            .chain(std::iter::repeat_with(|| None))
                            .take(columns)
                            .enumerate()
                            .map(|(column, content)| {
                                let cell = div()
                                    .id(("markdown-cell", column))
                                    .w(column_width)
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_normal()
                                    .px_2()
                                    .py_1()
                                    .border_b_1()
                                    .border_r_1()
                                    .border_color(palette.border);
                                if row == 0 {
                                    cell.bg(palette.panel).font_weight(FontWeight::SEMIBOLD)
                                } else {
                                    cell
                                }
                                .children(content)
                            }),
                    )
                }),
        );
    viewport.child(grid)
}

/// Children keep their natural size and wrap to the next line as a group fills the cell.
/// A thumbnail wider than the cell should support `max_w_full` on its own root.
pub(crate) fn thumbnail_row(thumbnails: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_start()
        .gap_1()
        .children(thumbnails.into_iter().enumerate().map(|(index, thumbnail)| {
            div()
                .id(("markdown-thumbnail", index))
                .flex_none()
                .max_w_full()
                .flex()
                .flex_col()
                .child(thumbnail)
        }))
}

/// Share the heading style between GPUI's inherited sizing and the renderer's explicit text runs.
pub(crate) fn heading(
    level: usize,
    base: &TextStyle,
    render: impl FnOnce(&TextStyle) -> AnyElement,
) -> Div {
    let style = TextStyle {
        font_size: px(match level {
            1 => 20.,
            2 => 17.,
            _ => 15.,
        })
        .into(),
        line_height: relative(1.3).into(),
        font_weight: FontWeight::SEMIBOLD,
        ..base.clone()
    };
    div()
        .w_full()
        .min_w_0()
        .text_size(style.font_size)
        .line_height(style.line_height)
        .font_weight(style.font_weight)
        .child(render(&style))
}

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "markdown_layout_tests.rs"]
mod tests;
