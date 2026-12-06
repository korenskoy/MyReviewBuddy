use gpui::prelude::FluentBuilder;
use gpui::{
    canvas, div, fill, point, px, rgb, size, AnyElement, AppContext, Bounds, ClipboardItem,
    Context, CursorStyle, Div, FontWeight, InteractiveElement, IntoElement, ListOffset, ListState,
    MouseButton, ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, TextRun,
    Window, WindowAppearance,
};
use review_buddy_core::{
    diff::{
        layout::{DiffViewMode, InlineBlockKind, PlaceholderReason, RowKind},
        split::{IntralineDiff, SplitAligner},
    },
    highlight::{
        language::LanguageRegistry,
        lexer::{LexState, Lexer, SyntaxToken, TokenKind},
    },
    DiffSide, LineKind,
};
use std::{cell::Cell, ops::Range, rc::Rc};

use super::{selection_bar::Tip, visible_file, CodeTypography, ReviewBuddyWindow};
use crate::gpui_ui::{
    controls::{button, checkbox, ButtonKind, Palette, Tooltip},
    diff_geometry::{line_number, DisplayLine},
    i18n::{is_russian, plural, t},
};

#[derive(Clone)]
struct Target {
    path: SharedString,
    left: Option<i64>,
    right: Option<i64>,
}

impl Target {
    fn number(&self, side: DiffSide) -> Option<i64> {
        match side {
            DiffSide::Left => self.left,
            DiffSide::Right => self.right,
        }
    }
}

pub(super) struct Drag {
    path: SharedString,
    side: DiffSide,
    text: bool,
}

fn select(
    root: &mut ReviewBuddyWindow,
    target: &Target,
    side: DiffSide,
    extend: bool,
    byte: Option<usize>,
    dragging: bool,
) -> bool {
    let Some(file) = visible_file(root, &target.path) else {
        return false;
    };
    let Some(number) = target.number(side) else {
        return false;
    };
    let Some(store) = root.state.current_pr_mut() else {
        return false;
    };
    let layout = store.layout.as_ref().unwrap();
    // Reject a pointer event from a stale row after a refresh, fold or filter.
    if layout.row(file, side, number).is_none() {
        return false;
    }
    if dragging
        && store
            .selection
            .as_ref()
            .is_some_and(|s| s.end == number && (byte.is_none() || s.end_column == byte))
    {
        return false;
    }
    store.select(file, side, number, extend, byte);
    if !dragging {
        root.files.drag = Some(Drag {
            path: target.path.clone(),
            side,
            text: store.selection.as_ref().is_some_and(|s| s.is_partial()),
        });
    }
    true
}

fn pointer_down(
    root: &mut ReviewBuddyWindow,
    target: &Target,
    side: DiffSide,
    shift: bool,
    byte: Option<usize>,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) {
    let side = if shift {
        root.state
            .current_pr()
            .and_then(|store| store.selection.as_ref())
            .filter(|s| s.path == target.path.as_str() && target.number(s.side).is_some())
            .map_or(side, |s| s.side)
    } else {
        side
    };
    if select(root, target, side, shift, byte, false) {
        if let Some(focus) = &root.files.diff_focus {
            window.focus(focus);
        }
        cx.notify();
    }
}

fn pointer_drag(
    root: &mut ReviewBuddyWindow,
    target: &Target,
    over: bool,
    byte: impl FnOnce() -> Option<usize>,
    cx: &mut Context<ReviewBuddyWindow>,
) {
    let Some(drag) = &root.files.drag else { return };
    if !over || drag.path != target.path {
        return;
    }
    let byte = if drag.text { byte() } else { None };
    if select(root, target, drag.side, true, byte, true) {
        cx.notify();
    }
}

pub(super) fn render(
    root: &mut ReviewBuddyWindow,
    ix: usize,
    ty: &CodeTypography,
    tip: Option<&Tip>,
    p: Palette,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    let Some(store) = root.state.current_pr_mut() else {
        return div().into_any_element();
    };
    let Some(layout) = store.layout.as_ref() else {
        return div().into_any_element();
    };
    let row = layout.rows[ix];
    let f = row.file as usize;
    let data = &layout.diff.files[f];
    let dark = matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    if row.kind == RowKind::Block {
        let block = &layout.blocks[row.a as usize];
        return match block.kind {
            InlineBlockKind::Composer | InlineBlockKind::ReviewThread => {
                crate::gpui_ui::review::render_inline_block(
                    &mut root.review,
                    block,
                    store,
                    window,
                    cx,
                )
            }
            InlineBlockKind::Discuss => crate::gpui_ui::discuss::render_inline_block(
                &mut root.discuss,
                block,
                store,
                window,
                cx,
            ),
            InlineBlockKind::Finding => {
                crate::gpui_ui::ai::render_inline_block(&mut root.ai, block, store, window, cx)
            }
        };
    }

    let base = div()
        .id(("diff-row", ix))
        .w_full()
        .h(ty.row_height)
        .flex()
        .items_center()
        .overflow_hidden();
    match row.kind {
        RowKind::Line | RowKind::Pair | RowKind::Expanded => {
            let mode = store.view_mode();
            let split = mode == DiffViewMode::Split;
            let path: SharedString = data.path().to_owned().into();
            let left = line_number(layout, row, DiffSide::Left);
            let right = line_number(layout, row, DiffSide::Right);
            let diff = layout.diff.clone();
            let idx = |i| usize::try_from(i).ok();
            let (old_index, new_index) = if row.kind == RowKind::Expanded {
                (None, None)
            } else if split {
                (idx(row.a), idx(row.b))
            } else {
                (idx(row.a), idx(row.a))
            };
            let pair = if row.kind == RowKind::Line
                && old_index.is_some_and(|i| {
                    matches!(data.lines[i].kind, LineKind::Addition | LineKind::Deletion)
                }) {
                let index = old_index.unwrap();
                let partners = root.files.partners.entry(f).or_insert_with(|| {
                    let mut partners = vec![None; data.lines.len()];
                    for pair in SplitAligner::align_file(data) {
                        if pair.left >= 0 && pair.right >= 0 && pair.left != pair.right {
                            partners[pair.left as usize] = Some(pair.right as usize);
                            partners[pair.right as usize] = Some(pair.left as usize);
                        }
                    }
                    partners
                });
                partners[index].map(|other| {
                    if data.lines[index].kind == LineKind::Deletion {
                        (index, other)
                    } else {
                        (other, index)
                    }
                })
            } else {
                old_index.zip(new_index).filter(|(l, r)| l != r)
            };
            let changes = pair.and_then(|(old, new)| {
                let (old, new) = (diff.text(f, old), diff.text(f, new));
                (old.len().max(new.len()) <= 2000)
                    .then(|| IntralineDiff::compute(old, new))
                    .flatten()
            });
            let fetch_tokens = old_index.is_some() || new_index.is_some();
            let tokens = fetch_tokens.then(|| store.tokens(f)).flatten();
            let lane = |side: DiffSide, widest: &mut Pixels| {
                let target = Target {
                    path: path.clone(),
                    left: left.filter(|_| !split || side == DiffSide::Left),
                    right: right.filter(|_| !split || side == DiffSide::Right),
                };
                let idx = if side == DiffSide::Left {
                    old_index
                } else {
                    new_index
                };
                let expanded = row.kind == RowKind::Expanded;
                let kind = idx
                    .map(|i| diff.files[f].lines[i].kind)
                    .unwrap_or(LineKind::Context);
                let text = if expanded {
                    store
                        .file_content_cache
                        .get(path.as_str())
                        .and_then(|v| v.get((row.a - 1).max(0) as usize))
                        .map_or("", String::as_str)
                } else {
                    idx.map_or("", |i| diff.text(f, i))
                };
                let expanded_tokens = expanded.then(|| {
                    Lexer::new(LanguageRegistry::language_for_path(&path))
                        .tokenize(text, &mut LexState::default())
                });
                let tokens = expanded_tokens
                    .as_deref()
                    .or_else(|| idx.and_then(|i| tokens.as_ref()?.get(i)).map(Vec::as_slice))
                    .unwrap_or_default();
                let emphasized = changes.as_ref().map(|r| {
                    if side == DiffSide::Left {
                        &r.old
                    } else {
                        &r.new
                    }
                });
                let selection = store.selection.as_ref().and_then(|s| {
                    let n = target.number(s.side)?;
                    (s.path.as_str() == path.as_str() && s.contains(s.side, n))
                        .then(|| s.column_range(n))
                });
                let tip = tip.filter(|tip| target.number(tip.side).is_some()).cloned();
                code_lane(
                    target,
                    side,
                    split,
                    kind,
                    text,
                    tokens,
                    emphasized,
                    selection,
                    tip,
                    root.files.pan,
                    root.files.number_digits,
                    ty,
                    p,
                    dark,
                    widest,
                    window,
                    cx,
                )
            };
            let mut widest = root.files.code_width;
            let body = if split {
                base.child(lane(DiffSide::Left, &mut widest)).child(
                    lane(DiffSide::Right, &mut widest)
                        .border_l_1()
                        .border_color(p.border),
                )
            } else {
                let side = if right.is_some() {
                    DiffSide::Right
                } else {
                    DiffSide::Left
                };
                base.child(lane(side, &mut widest))
            };
            root.files.code_width = widest;
            body.into_any_element()
        }
        RowKind::FileHeader => {
            let path: SharedString = data.path().to_owned().into();
            let (dir, basename) = data.path().rsplit_once('/').unwrap_or(("", data.path()));
            let prefix = if matches!(
                data.status,
                review_buddy_core::FileStatus::Renamed | review_buddy_core::FileStatus::Copied
            ) && data.old_path != data.path()
            {
                format!("{} → ", data.old_path)
            } else {
                String::new()
            };
            let dir = if dir.is_empty() {
                prefix
            } else {
                format!("{prefix}{dir}/")
            };
            let mark = store.is_viewed(f);
            let collapsed = store.options.collapsed.contains(&f);
            let open = store
                .open_thread_count_by_path
                .get(path.as_str())
                .copied()
                .unwrap_or(0);
            let copy = path.clone();
            let compact_russian = is_russian() && window.viewport_size().width < px(520.);
            let copy_label = t("Copy", "Копировать");
            base.h(ty.row_height.max(px(30.)))
                .gap(px(if compact_russian { 3. } else { 7. }))
                .px(px(7.))
                .bg(p.panel)
                .border_t_1()
                .border_b_1()
                .border_color(p.border)
                .text_size(px(12.))
                .child(file_button(
                    "fold-file",
                    if collapsed { "▸" } else { "▾" },
                    &path,
                    p,
                    |s, f| s.toggle_collapsed(f),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .overflow_hidden()
                        .font_family(ty.font.family.clone())
                        .child(div().min_w_0().truncate().text_color(p.muted).child(dir))
                        .child(
                            div()
                                .flex_shrink_0()
                                .max_w_full()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(basename.to_owned()),
                        ),
                )
                .child(
                    button(
                        "copy-path",
                        if compact_russian { "⧉" } else { copy_label },
                        ButtonKind::Normal,
                        p,
                    )
                    .h(px(22.))
                    .when(compact_russian, |button| {
                        button.tooltip(move |_, cx| cx.new(|_| Tooltip(copy_label.into())).into())
                    })
                    .on_click(cx.listener(move |root, _, _, cx| {
                        if visible_file(root, &copy).is_some() {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.to_string()));
                        }
                    })),
                )
                .child(change_stats(
                    data.additions,
                    data.deletions,
                    p,
                    dark,
                    compact_russian,
                ))
                .child(div().flex_1())
                .children((open > 0).then(|| {
                    let threads = plural(open, "threads", "threads", "ветка", "ветки", "веток");
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(p.muted)
                        .child(format!("{open} {threads}"))
                }))
                .child(
                    on_file_click(
                        checkbox("view-file", t("Viewed", "Просмотрено"), mark, p)
                            .debug_selector(|| "view-file".into()),
                        &path,
                        |s, f| s.toggle_viewed(f),
                        cx,
                    ),
                )
                .into_any_element()
        }
        RowKind::HunkHeader => {
            let h = row.a as usize;
            let path: SharedString = data.path().to_owned().into();
            let label = data.hunks[h].header_text();
            let expand = store.can_expand_above(f, h).then(|| {
                file_button(
                    ("context-above", h),
                    t("↑ Context", "↑ Контекст"),
                    &path,
                    p,
                    move |s, f| s.expand_above(f, h, 20),
                    cx,
                )
            });
            base.h(ty.row_height.max(px(26.)))
                .px_2()
                .gap_1()
                .bg(p.panel)
                .text_size(px(12.))
                .text_color(p.muted)
                .children(expand)
                .child(div().min_w_0().truncate().child(label))
                .into_any_element()
        }
        RowKind::ExpandFooter => {
            let path: SharedString = data.path().to_owned().into();
            base.h(ty.row_height.max(px(27.)))
                .px_2()
                .bg(p.panel)
                .children(store.can_expand_below(f).then(|| {
                    file_button(
                        "context-below",
                        t("↓ Context", "↓ Контекст"),
                        &path,
                        p,
                        |s, f| s.expand_below(f, 20),
                        cx,
                    )
                }))
                .into_any_element()
        }
        RowKind::Placeholder => {
            let path: SharedString = data.path().to_owned().into();
            let why = PlaceholderReason::from_raw(row.a);
            let label = match why {
                Some(PlaceholderReason::Binary) => t("Binary file", "Двоичный файл"),
                Some(PlaceholderReason::Large) => t("Large diff", "Большой объём изменений"),
                Some(PlaceholderReason::Generated) => t("Generated file", "Сгенерированный файл"),
                Some(PlaceholderReason::DeletedOnly) => t("Deleted file", "Удалённый файл"),
                _ => t("No text diff", "Нет текстовых изменений"),
            };
            base.h(ty.row_height.max(px(33.)))
                .px_2()
                .gap_1()
                .text_size(px(12.))
                .text_color(p.muted)
                .child(div().min_w_0().truncate().child(label))
                .children(
                    matches!(
                        why,
                        Some(
                            PlaceholderReason::Large
                                | PlaceholderReason::Generated
                                | PlaceholderReason::DeletedOnly
                        )
                    )
                    .then(|| {
                        file_button(
                            "force-load",
                            t("Show diff", "Показать изменения"),
                            &path,
                            p,
                            |s, f| s.force_load(f),
                            cx,
                        )
                    }),
                )
                .into_any_element()
        }
        RowKind::Block => unreachable!(),
    }
}

fn change_stats(
    added: usize,
    removed: usize,
    p: Palette,
    dark: bool,
    compact: bool,
) -> impl IntoElement {
    let green = line_colors(LineKind::Addition, p, dark).2;
    let red = line_colors(LineKind::Deletion, p, dark).2;
    let total = added + removed;
    let green_blocks = match (added, removed) {
        (0, _) => 0,
        (_, 0) => 5,
        _ => ((added * 5 + total / 2) / total).clamp(1, 4),
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .text_size(px(11.))
        .whitespace_nowrap()
        .child(div().text_color(green).child(format!("+{added}")))
        .child(div().text_color(red).child(format!("−{removed}")))
        .children((!compact).then(|| {
            div().flex().gap(px(1.)).children((0..5).map(|i| {
                let color = if total == 0 {
                    p.border
                } else if i < green_blocks {
                    green
                } else {
                    red
                };
                div().size(px(5.)).rounded(px(1.)).bg(color)
            }))
        }))
}

fn file_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    path: &SharedString,
    p: Palette,
    update: impl Fn(&mut crate::pr_store::PRStore, usize) + 'static,
    cx: &Context<ReviewBuddyWindow>,
) -> gpui::Stateful<Div> {
    on_file_click(
        button(id, label, ButtonKind::Normal, p).h(px(23.)),
        path,
        update,
        cx,
    )
}

fn on_file_click(
    control: gpui::Stateful<Div>,
    path: &SharedString,
    update: impl Fn(&mut crate::pr_store::PRStore, usize) + 'static,
    cx: &Context<ReviewBuddyWindow>,
) -> gpui::Stateful<Div> {
    let path = path.clone();
    control.on_click(cx.listener(move |root, _, _, cx| {
        let Some(file) = visible_file(root, &path) else {
            return;
        };
        if let Some(store) = root.state.current_pr_mut() {
            root.files.report_position(store);
            update(store, file);
        }
        cx.notify();
    }))
}

#[allow(clippy::too_many_arguments)]
fn code_lane(
    target: Target,
    side: DiffSide,
    split: bool,
    kind: LineKind,
    text: &str,
    tokens: &[SyntaxToken],
    emphasis: Option<&Range<usize>>,
    selection: Option<Option<Range<usize>>>,
    tip: Option<Tip>,
    pan: Pixels,
    digits: usize,
    ty: &CodeTypography,
    p: Palette,
    dark: bool,
    widest: &mut Pixels,
    window: &Window,
    cx: &Context<ReviewBuddyWindow>,
) -> gpui::Stateful<Div> {
    let colors = line_colors(kind, p, dark);
    let bg = if matches!(selection, Some(None)) {
        gpui::Rgba {
            a: 0.23,
            ..p.accent
        }
    } else {
        colors.0
    };
    let mut lane = div()
        .id(("lane", usize::from(side == DiffSide::Right)))
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(bg)
        .font(ty.font.clone())
        .text_size(ty.size)
        .line_height(ty.row_height);
    let digit_width = ty.size * 0.66;
    let gutter_width = digit_width * digits as f32 + px(8.);
    let gutter = |s, id| {
        let t = target.clone();
        let drag = t.clone();
        let number = t.number(s);
        div()
            .id(id)
            .w(gutter_width)
            .h_full()
            .flex_shrink_0()
            .pr_1()
            .text_right()
            .text_color(p.muted)
            .child(number.map(|n| n.to_string()).unwrap_or_default())
            .when(number.is_some(), |d| {
                d.cursor_pointer()
                    .hover(move |d| {
                        d.bg(gpui::Rgba {
                            a: 0.18,
                            ..p.accent
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |root, e: &gpui::MouseDownEvent, w, cx| {
                            pointer_down(root, &t, s, e.modifiers.shift, None, w, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(move |root, e: &gpui::MouseMoveEvent, _, cx| {
                        pointer_drag(root, &drag, e.dragging(), || Some(0), cx);
                    }))
            })
    };
    if !split || side == DiffSide::Left {
        lane = lane.child(gutter(DiffSide::Left, "old-no"));
    }
    if !split || side == DiffSide::Right {
        lane = lane.child(gutter(DiffSide::Right, "new-no"));
    }
    let sign = match kind {
        LineKind::Addition => "+",
        LineKind::Deletion => "−",
        LineKind::NoNewline => "\\",
        _ => "",
    };
    lane = lane.child(
        div()
            .w(ty.size * 1.4)
            .flex_shrink_0()
            .text_center()
            .text_color(colors.2)
            .child(sign),
    );
    if text.is_empty() && target.number(side).is_none() {
        return lane;
    }

    let display = DisplayLine::new(text);
    let selection = selection.flatten();
    let runs = text_runs(
        &display,
        text,
        tokens,
        emphasis,
        selection.clone(),
        ty,
        p,
        colors.1,
        dark,
    );
    let shaped = window
        .text_system()
        .shape_line(display.text.clone().into(), ty.size, &runs, None);
    let tip = tip.map(|tip| {
        let text_position = selection.zip(tip.column).map(|(range, column)| {
            let x = |byte| shaped.x_for_index(display.display_byte(clamp_column(text, byte))) - pan;
            (x(range.start), x(range.end), x(column))
        });
        (tip, text_position)
    });
    *widest = (*widest).max(shaped.width);
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let record = bounds.clone();
    let height = ty.row_height;
    let paint = shaped.clone();
    let body = canvas(
        move |b, _, _| {
            record.set(b);
            if let Some((tip, text_position)) = tip {
                tip.record(b, text_position);
            }
        },
        move |b, _, window, cx| {
            let origin = point(b.left() - pan, b.top());
            let _ = paint.paint_background(origin, height, window, cx);
            let _ = paint.paint(origin, height, window, cx);
        },
    )
    .size_full();
    let byte = move |x| Some(display.hit(&shaped, x, bounds.get().left(), pan));
    let byte = Rc::new(byte);
    let drag_byte = byte.clone();
    let drag_target = target.clone();
    lane.child(
        div()
            .id("code")
            .debug_selector(|| {
                format!(
                    "code-{}-{side:?}-{}",
                    target.path,
                    target.number(side).unwrap_or_default()
                )
            })
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |root, event: &gpui::MouseDownEvent, w, cx| {
                    pointer_down(
                        root,
                        &target,
                        side,
                        event.modifiers.shift,
                        byte(event.position.x),
                        w,
                        cx,
                    );
                }),
            )
            .on_mouse_move(
                cx.listener(move |root, event: &gpui::MouseMoveEvent, _, cx| {
                    pointer_drag(
                        root,
                        &drag_target,
                        event.dragging(),
                        || drag_byte(event.position.x),
                        cx,
                    );
                }),
            )
            .child(body),
    )
}

#[allow(clippy::too_many_arguments)]
fn text_runs(
    display: &DisplayLine,
    source: &str,
    tokens: &[SyntaxToken],
    emphasis: Option<&Range<usize>>,
    selection: Option<Range<usize>>,
    ty: &CodeTypography,
    p: Palette,
    emphasis_color: gpui::Rgba,
    dark: bool,
) -> Vec<TextRun> {
    let clamp = |byte| clamp_column(source, byte);
    let selection = selection.map(|r| clamp(r.start)..clamp(r.end));
    let mut cuts = Vec::with_capacity(tokens.len() * 2 + 6);
    cuts.extend([0, source.len()]);
    for token in tokens {
        cuts.extend([clamp(token.range().start), clamp(token.range().end)]);
    }
    for r in emphasis.into_iter().chain(selection.as_ref()) {
        cuts.extend([clamp(r.start), clamp(r.end)]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut token = 0;
    cuts.windows(2)
        .map(|w| {
            let [a, b] = [w[0], w[1]];
            while tokens.get(token).is_some_and(|t| t.range().end <= a) {
                token += 1;
            }
            let color = tokens
                .get(token)
                .filter(|t| t.range().contains(&a))
                .map_or(p.text, |t| syntax(t.kind, p, dark));
            let bg = if selection.as_ref().is_some_and(|r| r.contains(&a)) {
                Some(
                    gpui::Rgba {
                        a: 0.35,
                        ..p.accent
                    }
                    .into(),
                )
            } else {
                emphasis
                    .filter(|r| r.contains(&a))
                    .map(|_| emphasis_color.into())
            };
            TextRun {
                len: display.display_byte(b) - display.display_byte(a),
                font: ty.font.clone(),
                color: color.into(),
                background_color: bg,
                underline: None,
                strikethrough: None,
            }
        })
        .collect()
}

fn clamp_column(source: &str, byte: usize) -> usize {
    let mut byte = byte.min(source.len());
    while !source.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

fn line_colors(kind: LineKind, p: Palette, dark: bool) -> (gpui::Rgba, gpui::Rgba, gpui::Rgba) {
    let (bg, accent) = match (kind, dark) {
        (LineKind::Addition, true) => (0x142a24, 0x7ac99a),
        (LineKind::Addition, false) => (0xe8f5ed, 0x20653d),
        (LineKind::Deletion, true) => (0x312123, 0xef9fa6),
        (LineKind::Deletion, false) => (0xffeeee, 0x982e35),
        _ => return (p.bg, p.bg, p.muted),
    };
    (
        rgb(bg),
        gpui::Rgba {
            a: 0.22,
            ..rgb(accent)
        },
        rgb(accent),
    )
}

fn syntax(kind: TokenKind, p: Palette, dark: bool) -> gpui::Rgba {
    use TokenKind::*;
    match kind {
        Plain => p.text,
        Comment => p.muted,
        Keyword | Attribute => rgb(if dark { 0xccb2f3 } else { 0x713b95 }),
        Type | Tag => rgb(if dark { 0x86c7ed } else { 0x125583 }),
        String => rgb(if dark { 0xa2d3b2 } else { 0x216146 }),
        Number | Constant => rgb(if dark { 0xe9b38e } else { 0x874719 }),
        Function | Property => rgb(if dark { 0xe5cc92 } else { 0x685019 }),
    }
}

pub(super) fn scrollbar(
    handle: &ListState,
    count: usize,
    row_height: Pixels,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> impl IntoElement {
    let jump = |root: &mut ReviewBuddyWindow, y: Pixels, cx: &mut Context<ReviewBuddyWindow>| {
        let diff = &root.files.diff_list;
        let view = diff.viewport_bounds();
        let height = view.size.height;
        let f = f32::from((y - view.top()) / height.max(px(1.))).clamp(0., 1.);
        let ix = (root.files.rows.len() as f32 * f) as usize;
        diff.scroll_to(ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        });
        cx.notify();
    };
    let handle = handle.clone();
    div()
        .id("diff-scrollbar")
        .w(px(10.))
        .h_full()
        .flex_shrink_0()
        .bg(p.panel)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |root, e: &gpui::MouseDownEvent, _, cx| jump(root, e.position.y, cx)),
        )
        .on_mouse_move(cx.listener(move |root, e: &gpui::MouseMoveEvent, _, cx| {
            if e.dragging() && root.files.drag.is_none() {
                jump(root, e.position.y, cx);
            }
        }))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, w, _| {
                    let h = bounds.size.height;
                    let total = row_height * count as f32;
                    if total <= h {
                        return;
                    }
                    let thumb = (h * (h / total)).max(px(22.)).min(h);
                    let end = (count as f32 - f32::from(h / row_height)).max(1.);
                    let frac = (handle.logical_scroll_top().item_ix as f32 / end).clamp(0., 1.);
                    let pos = point(bounds.left() + px(3.), bounds.top() + (h - thumb) * frac);
                    w.paint_quad(
                        fill(
                            Bounds::new(pos, size(px(4.), thumb)),
                            gpui::Rgba { a: 0.55, ..p.muted },
                        )
                        .corner_radii(px(2.)),
                    );
                },
            )
            .size_full(),
        )
}
