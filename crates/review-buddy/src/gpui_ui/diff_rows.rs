use gpui::prelude::FluentBuilder;
use gpui::{
    canvas, div, fill, point, px, size, AnyElement, AppContext, Bounds, ClipboardItem,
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
    controls::{button, checkbox, icon, ButtonKind, Icon, Palette, Tooltip},
    diff_geometry::{line_number, DisplayLine},
    diff_theme::{change_markers, DiffTheme, LineColors},
    i18n::{is_russian, plural, t},
};

const EXPAND_STEP: i64 = 20;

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
            window.focus(focus, cx);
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

#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    root: &mut ReviewBuddyWindow,
    ix: usize,
    ty: &CodeTypography,
    tip: Option<&Tip>,
    p: Palette,
    theme: &DiffTheme,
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
    if row.kind == RowKind::Block {
        let block = &layout.blocks[row.a as usize];
        return match block.kind {
            InlineBlockKind::Composer | InlineBlockKind::ReviewThread => {
                crate::gpui_ui::review::render_inline_block(
                    &mut root.review,
                    block,
                    store,
                    root.description.as_ref().map(|d| &d.media),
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
                    theme,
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
                        .border_color(theme.divider),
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
            let gap = if root.files.rows.file_at(0) == Some(f) {
                px(0.)
            } else {
                FILE_GAP
            };
            let mut header = file_header(store, f, ty, p, window, cx).into_any_element();
            canvas(
                move |bounds, window, cx| {
                    let top = bounds.top() + gap;
                    // The pinned copy owns this row once its natural position scrolls past the top.
                    if top < window.content_mask().bounds.top() {
                        return None;
                    }
                    header.prepaint_as_root(
                        point(bounds.left(), top),
                        size(bounds.size.width.into(), gpui::AvailableSpace::MinContent),
                        window,
                        cx,
                    );
                    Some(header)
                },
                |_, header, window, cx| {
                    if let Some(mut header) = header {
                        header.paint(window, cx);
                    }
                },
            )
            .w_full()
            .h(file_header_height(ty.row_height) + gap)
            .into_any_element()
        }
        RowKind::HunkHeader => {
            let h = row.a as usize;
            let path: SharedString = data.path().to_owned().into();
            let hunk = &data.hunks[h];
            let hidden = store.hidden_above(f, h);
            let title = if hunk.heading.trim().is_empty() {
                format!("{} {}", t("From line", "Со строки"), hunk.new_first())
            } else {
                hunk.heading.trim().to_owned()
            };
            let label = if hidden > EXPAND_STEP {
                format!("{} {hidden} · {title}", t("Hidden:", "Скрыто:"))
            } else {
                title
            };
            let raw_header: SharedString = hunk.header_text().into();
            let expand = (hidden > 0).then(|| {
                expand_button(
                    &path,
                    f,
                    Some(h),
                    Some(hidden),
                    store.is_expanding(f, Some(h)),
                    p,
                    cx,
                )
            });
            base.h(ty.row_height.max(px(28.)))
                .px_2()
                .gap_2()
                .bg(p.panel)
                .border_b_1()
                .border_color(p.border)
                .text_size(px(12.))
                .children(expand)
                .child(
                    div()
                        .id("hunk-location")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(p.muted)
                        .tooltip(move |_, cx| cx.new(|_| Tooltip(raw_header.clone())).into())
                        .child(label),
                )
                .into_any_element()
        }
        RowKind::ExpandFooter => {
            let path: SharedString = data.path().to_owned().into();
            base.h(ty.row_height.max(px(28.)))
                .px_2()
                .gap_2()
                .bg(p.panel)
                .border_t_1()
                .border_color(p.border)
                .text_size(px(12.))
                .children(store.can_expand_below(f).then(|| {
                    expand_button(
                        &path,
                        f,
                        None,
                        store.hidden_below(f),
                        store.is_expanding(f, None),
                        p,
                        cx,
                    )
                }))
                .children(store.hidden_below(f).filter(|&n| n > EXPAND_STEP).map(|n| {
                    div().min_w_0().truncate().text_color(p.muted)
                        .child(format!("{} {n}", t("Hidden:", "Скрыто:")))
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

fn expansion_label(hidden: Option<i64>, above: bool) -> String {
    let direction = if above { t("above", "выше") } else { t("below", "ниже") };
    if let Some(hidden) = hidden {
        let count = hidden.min(EXPAND_STEP) as usize;
        let lines = plural(count, "line", "lines", "строку", "строки", "строк");
        format!("{} {count} {lines} {direction}", t("Show", "Показать"))
    } else {
        format!("{} {direction}", t("Show lines", "Показать строки"))
    }
}

#[test]
fn expansion_labels_explain_direction_and_exact_step() {
    use crate::gpui_ui::i18n::set_language;
    use review_buddy_core::language::Language;

    set_language(Language::English);
    assert_eq!(expansion_label(None, false), "Show lines below");
    assert_eq!(expansion_label(Some(65), true), "Show 20 lines above");
    assert_eq!(expansion_label(Some(1), true), "Show 1 line above");
    set_language(Language::Russian);
    assert_eq!(expansion_label(None, false), "Показать строки ниже");
    assert_eq!(expansion_label(Some(4), false), "Показать 4 строки ниже");
    assert_eq!(expansion_label(Some(21), true), "Показать 20 строк выше");
    set_language(Language::English);
}

fn expand_button(
    path: &SharedString,
    file: usize,
    hunk: Option<usize>,
    hidden: Option<i64>,
    loading: bool,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> gpui::Stateful<Div> {
    let above = hunk.is_some();
    let label = if loading {
        t("Loading lines…", "Загрузка строк…").to_owned()
    } else {
        expansion_label(hidden, above)
    };
    let id = SharedString::from(match hunk {
        Some(hunk) => format!("expand-lines-above-{file}-{hunk}"),
        None => format!("expand-lines-below-{file}"),
    });
    let node = div()
        .id(id.clone())
        .debug_selector(|| id.to_string())
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .px_1()
        .h(px(23.))
        .rounded_sm()
        .whitespace_nowrap()
        .text_color(if loading { p.muted } else { p.accent })
        .child(if above { "↑" } else { "↓" })
        .child(label);
    if loading {
        node
    } else {
        let hint = if above {
            t(
                "Reveal unchanged lines before this change.",
                "Показать неизменённые строки перед этим изменением.",
            )
        } else {
            t(
                "Reveal unchanged lines after the last change.",
                "Показать неизменённые строки после последнего изменения.",
            )
        };
        on_file_click(
            node.tab_index(0)
                .cursor_pointer()
                .hover(|view| view.bg(p.hover))
                .focus(|view| view.bg(p.selected).underline())
                .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.into())).into()),
            path,
            move |store, file| {
                if store.is_expanding(file, hunk) {
                    return;
                }
                if let Some(hunk) = hunk {
                    store.expand_above(file, hunk, EXPAND_STEP);
                } else {
                    store.expand_below(file, EXPAND_STEP);
                }
            },
            cx,
        )
    }
}

fn change_stats(
    added: usize,
    removed: usize,
    p: Palette,
    dark: bool,
    compact: bool,
) -> impl IntoElement {
    let (green, red) = change_markers(dark);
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

pub(super) fn file_header_height(row_height: Pixels) -> Pixels {
    row_height.max(px(30.))
}

pub(super) const FILE_GAP: Pixels = px(12.);

pub(super) fn file_header(
    store: &crate::pr_store::PRStore,
    f: usize,
    ty: &CodeTypography,
    p: Palette,
    window: &Window,
    cx: &Context<ReviewBuddyWindow>,
) -> gpui::Stateful<Div> {
    let data = &store.files()[f];
    let dark = matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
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
    let compact_copy = window.viewport_size().width < px(760.);
    let copy_hint = t("Copy file path", "Копировать путь к файлу");
    let fold_hint = if collapsed {
        t("Expand file", "Раскрыть файл")
    } else {
        t("Collapse file", "Свернуть файл")
    };
    div()
        .id(("diff-file-header", f))
        .w_full()
        .h(file_header_height(ty.row_height))
        .flex()
        .items_center()
        .overflow_hidden()
        .block_mouse_except_scroll()
        .debug_selector(|| format!("diff-file-header-{f}"))
        .gap(px(if compact_russian { 3. } else { 7. }))
        .px(px(7.))
        .bg(p.panel)
        .border_t_1()
        .border_b_1()
        .border_color(p.border)
        .text_size(px(12.))
        .child(
            file_button(
                "fold-file",
                if collapsed { "▸" } else { "▾" },
                &path,
                p,
                |s, f| s.toggle_collapsed(f),
                cx,
            )
            .tooltip(move |_, cx| cx.new(|_| Tooltip(fold_hint.into())).into()),
        )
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
                if compact_copy { "" } else { t("Copy path", "Копировать путь") },
                ButtonKind::Normal,
                p,
            )
            .h(px(22.))
            .debug_selector(|| "copy-path".into())
            .when(compact_copy, |node| node.px_1().child(icon(Icon::CopyPath, p.muted)))
            .tooltip(move |_, cx| cx.new(|_| Tooltip(copy_hint.into())).into())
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
            let threads = plural(
                open, "open thread", "open threads", "обсуждение", "обсуждения", "обсуждений",
            );
            div()
                .min_w_0()
                .truncate()
                .text_color(p.muted)
                .child(format!("{open} {threads}"))
        }))
        .child(
            on_file_click(
                checkbox("view-file", t("Viewed", "Просмотрено"), mark, p)
                    .debug_selector(|| "view-file".into())
                    .tooltip(move |_, cx| cx.new(|_| Tooltip(t(
                        "Sync this file's viewed status with GitHub",
                        "Синхронизировать отметку просмотра с GitHub",
                    ).into())).into()),
                &path,
                |s, f| s.toggle_viewed(f),
                cx,
            ),
        )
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
    theme: &DiffTheme,
    widest: &mut Pixels,
    window: &Window,
    cx: &Context<ReviewBuddyWindow>,
) -> gpui::Stateful<Div> {
    let colors = theme.line(kind);
    let bg = if matches!(selection, Some(None)) {
        theme.selected_line(colors)
    } else {
        colors.background
    };
    let accent = theme.accent;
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
            .text_color(theme.gutter)
            .child(number.map(|n| n.to_string()).unwrap_or_default())
            .when(number.is_some(), |d| {
                d.cursor_pointer()
                    .hover(move |d| {
                        d.bg(gpui::Rgba {
                            a: 0.18,
                            ..accent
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
            .text_color(colors.sign)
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
        colors,
        accent,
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
            let _ = paint.paint_background(origin, height, gpui::TextAlign::Left, None, window, cx);
            let _ = paint.paint(origin, height, gpui::TextAlign::Left, None, window, cx);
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
    colors: &LineColors,
    accent: gpui::Rgba,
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
                .map_or_else(|| colors.token(TokenKind::Plain), |t| colors.token(t.kind));
            let bg = if selection.as_ref().is_some_and(|r| r.contains(&a)) {
                Some(
                    gpui::Rgba {
                        a: 0.35,
                        ..accent
                    }
                    .into(),
                )
            } else {
                emphasis
                    .filter(|r| r.contains(&a))
                    .map(|_| colors.emphasis.into())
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
