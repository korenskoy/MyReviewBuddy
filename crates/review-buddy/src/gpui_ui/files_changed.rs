use gpui::{
    canvas, div, list, point, px, size, AnyElement, AvailableSpace, ClipboardItem, ContentMask,
    Context, DispatchPhase, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ListAlignment, ListOffset, ListState, MouseButton, ParentElement, Pixels, Styled, Window,
};
use review_buddy_core::{
    diff::layout::{DiffViewMode, InlineBlockKind, RowKind},
    review::keybindings::{KeyBindings, KeyStroke, ReviewAction},
    CodeAnchor, DiffSet, PRRef,
};
use std::{collections::HashMap, sync::Arc};

use super::{
    controls::Palette,
    diff_geometry::{visible_anchor, ReadingPosition, VisibleRows},
    files_tree::FileTreeView,
    i18n::t,
    settings::font::CodeTypography,
    shell::ReviewBuddyWindow,
};
use crate::{
    app::AppState,
    pr_store::{LoadState, PRStore},
};

#[path = "diff_rows.rs"]
mod diff_rows;
#[path = "selection_bar.rs"]
mod selection_bar;

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "files_changed_tests.rs"]
mod tests;

#[cfg(target_os = "macos")]
#[path = "files_changed_verify.rs"]
pub(crate) mod verify;

pub(crate) struct FilesChangedView {
    pr: Option<PRRef>,
    diff: Option<Arc<DiffSet>>,
    layout_version: u64,
    query: String,
    height: Pixels,
    rows: VisibleRows,
    diff_list: ListState,
    reading_position: Option<ReadingPosition>,
    diff_focus: Option<FocusHandle>,
    pub(super) tree: FileTreeView,
    pan: Pixels,
    // These describe code drawn in the current viewport, in logical points.
    code_width: Pixels,
    lane_width: Pixels,
    drag: Option<diff_rows::Drag>,
    partners: HashMap<usize, Vec<Option<usize>>>,
    number_digits: usize,
}

impl Default for FilesChangedView {
    fn default() -> Self {
        Self {
            pr: None,
            diff: None,
            layout_version: 0,
            query: String::new(),
            height: px(0.),
            rows: VisibleRows::default(),
            diff_list: ListState::new(0, ListAlignment::Top, px(120.)),
            reading_position: None,
            diff_focus: None,
            tree: FileTreeView::default(),
            pan: px(0.),
            code_width: px(0.),
            lane_width: px(0.),
            drag: None,
            partners: HashMap::new(),
            number_digits: 3,
        }
    }
}

impl FilesChangedView {
    fn sync(&mut self, store: &mut PRStore, height: Pixels) {
        let switched_pr = self.pr.as_ref() != Some(&store.pr_ref);
        if switched_pr {
            self.pr = Some(store.pr_ref.clone());
            self.tree.reset();
            self.reading_position = None;
            self.pan = px(0.);
            self.drag = None;
        }
        let same_diff = match (&self.diff, &store.diff) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if switched_pr || !same_diff {
            self.partners.clear();
            let max_line = store
                .files()
                .iter()
                .filter_map(|f| f.hunks.last())
                .map(|h| h.new_end().max(h.old_end()))
                .max()
                .unwrap_or(999);
            self.number_digits = max_line.max(999).ilog10() as usize + 1;
        }
        let reproject = switched_pr
            || !same_diff
            || self.layout_version != store.layout_version
            || self.query != store.file_filter;
        if reproject {
            self.diff.clone_from(&store.diff);
            self.query.clone_from(&store.file_filter);
            self.layout_version = store.layout_version;
            self.rows = store
                .layout
                .as_ref()
                .map(|layout| VisibleRows::new(layout, &self.query))
                .unwrap_or_default();
            self.drag = None;
            if store.selection.as_ref().is_some_and(|s| {
                store.files().get(s.file).is_none_or(|f| f.path() != s.path)
                    || self.rows.file_start(s.file).is_none()
            }) {
                // Overview can select lines outside the loaded hunks. Only the
                // action bar requires both endpoints to be present in the diff.
                store.clear_selection();
            }
        }
        if reproject || self.height != height {
            self.height = height;
            self.diff_list.reset(self.rows.len());
            let (ix, offset) = store
                .layout
                .as_ref()
                .and_then(|layout| {
                    self.reading_position
                        .as_ref()?
                        .restore(layout, &self.rows, height)
                })
                .unwrap_or((0, px(0.)));
            self.diff_list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: offset,
            });
        }
        if let Some(target) = store.pending_scroll.take() {
            if let Some(index) = self.rows.at_or_after(target) {
                self.scroll(index);
            }
        }
        self.report_position(store);
    }

    fn report_position(&mut self, store: &mut PRStore) {
        let top = self.diff_list.logical_scroll_top();
        let Some(row) = self
            .rows
            .row(top.item_ix.min(self.rows.len().saturating_sub(1)))
        else {
            return;
        };
        let Some(layout) = &store.layout else { return };
        let Some(&data) = layout.rows.get(row) else {
            return;
        };
        self.reading_position = Some(ReadingPosition::at(layout, data, top.offset_in_item));
        store.report_top_row(row);
    }

    fn scroll(&self, item_ix: usize) {
        self.diff_list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(0.),
        });
    }

    pub(super) fn jump(&mut self, store: &mut PRStore, file: usize) {
        if let Some(index) = self.rows.file_start(file) {
            store.show_overview = false;
            self.scroll(index);
            self.pan = px(0.);
            self.report_position(store);
        }
    }

    fn selected_anchor(&self, store: &PRStore) -> Option<CodeAnchor> {
        if store.is_empty_text_selection() || self.pr.as_ref() != Some(&store.pr_ref) {
            return None;
        }
        let selection = store.selection.as_ref()?;
        if self.query != store.file_filter
            && !selection
                .path
                .to_lowercase()
                .contains(&store.file_filter.to_lowercase())
        {
            return None;
        }
        visible_anchor(store.layout.as_ref()?, &self.rows, selection.anchor())
    }

    fn navigate(&mut self, store: &mut PRStore, action: ReviewAction) {
        self.report_position(store);
        let Some(layout) = &store.layout else { return };
        let top = self
            .diff_list
            .logical_scroll_top()
            .item_ix
            .min(self.rows.len().saturating_sub(1));
        let Some(rank) = self.rows.rank(store.current_file) else {
            return;
        };
        let target = match action {
            ReviewAction::NextFile => self
                .rows
                .file_at(rank + 1)
                .and_then(|f| self.rows.file_start(f)),
            ReviewAction::PreviousFile => {
                let start = self.rows.file_start(store.current_file);
                start.filter(|&start| top > start).or_else(|| {
                    self.rows
                        .file_at(rank.checked_sub(1)?)
                        .and_then(|f| self.rows.file_start(f))
                })
            }
            ReviewAction::NextThread
            | ReviewAction::PreviousThread
            | ReviewAction::NextHunk
            | ReviewAction::PreviousHunk => {
                let is_thread = matches!(
                    action,
                    ReviewAction::NextThread | ReviewAction::PreviousThread
                );
                let is_next = matches!(action, ReviewAction::NextThread | ReviewAction::NextHunk);
                let kind = if is_thread {
                    RowKind::Block
                } else {
                    RowKind::HunkHeader
                };
                let matches = |ix| {
                    self.rows
                        .row(ix)
                        .is_some_and(|r| layout.rows[r].kind == kind)
                };
                let found = if is_next {
                    (top + if is_thread { 4 } else { 1 }..self.rows.len()).find(|&ix| matches(ix))
                } else {
                    (0..(top + if is_thread { 3 } else { 0 }).min(self.rows.len()))
                        .rev()
                        .find(|&ix| matches(ix))
                };
                if is_thread {
                    if let Some(b) = found
                        .and_then(|ix| self.rows.row(ix))
                        .map(|r| &layout.blocks[layout.rows[r].a as usize])
                    {
                        store.focused_thread_id =
                            (b.kind == InlineBlockKind::ReviewThread).then(|| b.id.clone());
                    }
                    found.map(|ix| ix.saturating_sub(3))
                } else {
                    found
                }
            }
            _ => None,
        };
        if let Some(ix) = target {
            if matches!(action, ReviewAction::NextHunk | ReviewAction::PreviousHunk) {
                // Keep the jump target below the pinned header, without changing its row index.
                self.diff_list.scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item: -diff_rows::file_header_height(self.height),
                });
            } else {
                self.scroll(ix);
            }
        }
    }

    fn pan_code(&mut self, delta: Pixels) {
        self.pan =
            (self.pan + delta).clamp(px(0.), (self.code_width - self.lane_width).max(px(0.)));
    }

    fn scroll_pixels(&self, dy: Pixels) {
        // ListState has only measured visible rows. For a page or a fast wheel
        // gesture, jump by estimated code rows rather than skip unmeasured items.
        if dy.abs() > self.height * 4. {
            let top = self.diff_list.logical_scroll_top().item_ix;
            let rows = (f32::from(dy) / f32::from(self.height)).round() as isize;
            self.scroll(
                top.saturating_add_signed(rows)
                    .min(self.rows.len().saturating_sub(1)),
            );
        } else {
            self.diff_list.scroll_by(dy);
        }
    }
}

fn pinned_file_header(
    typography: CodeTypography,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> AnyElement {
    let active = cx.processor(move |root, (), window, cx| {
        let store = root.state.current_pr()?;
        let layout = store.layout.as_ref()?;
        let view = &root.files;
        let list = &view.diff_list;
        let viewport = list.viewport_bounds();
        let row = view.rows.row(list.logical_scroll_top().item_ix)?;
        let file = layout.rows[row].file as usize;
        let rank = view.rows.rank(file)?;
        let start = view.rows.file_start(file)?;
        let gap = if start == 0 { px(0.) } else { diff_rows::FILE_GAP };
        if list.bounds_for_item(start).is_some_and(|b| b.top() + gap >= viewport.top()) {
            return None;
        }
        let height = diff_rows::file_header_height(typography.row_height);
        let y = view
            .rows
            .file_at(rank + 1)
            .and_then(|next| list.bounds_for_item(view.rows.file_start(next)?))
            .map_or(viewport.top(), |next| {
                viewport.top().min(next.top() + diff_rows::FILE_GAP - height)
            });
        if y + height <= viewport.top() {
            return None;
        }
        let header = diff_rows::file_header(store, file, &typography, p, window, cx);
        Some((header.into_any_element(), viewport, y))
    });
    canvas(
        move |_, window, cx| {
            // Read the final scroll position after the list has laid out and clamped its rows.
            let (mut header, viewport, y) = active((), window, cx)?;
            window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
                header.prepaint_as_root(
                    point(viewport.left(), y),
                    size(viewport.size.width.into(), AvailableSpace::MinContent),
                    window,
                    cx,
                );
            });
            Some((header, viewport))
        },
        |_, pinned, window, cx| {
            if let Some((mut header, viewport)) = pinned {
                window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
                    header.paint(window, cx);
                });
            }
        },
    )
    .absolute()
    .size(px(0.))
    .into_any_element()
}

pub(super) fn visible_file(root: &ReviewBuddyWindow, path: &str) -> Option<usize> {
    let store = root.state.current_pr()?;
    if root.files.pr.as_ref() != Some(&store.pr_ref)
        || (root.files.query != store.file_filter
            && !path
                .to_lowercase()
                .contains(&store.file_filter.to_lowercase()))
    {
        return None;
    }
    let file = store.diff.as_ref()?.file_index(path)?;
    store.layout.as_ref()?.file_header_row(file)?;
    root.files.rows.file_start(file)?;
    Some(file)
}

pub(super) fn review_action(root: &mut ReviewBuddyWindow, action: ReviewAction) -> bool {
    let Some(store) = root.state.current_pr_mut() else {
        return false;
    };
    let view = &mut root.files;
    view.sync(store, view.height);
    use ReviewAction::*;
    match action {
        NextFile | PreviousFile | NextHunk | PreviousHunk | NextThread | PreviousThread => {
            view.navigate(store, action)
        }
        ToggleViewed | CollapseFile => {
            if view.rows.file_start(store.current_file).is_some() {
                if action == ToggleViewed {
                    store.toggle_viewed(store.current_file);
                } else {
                    store.toggle_collapsed(store.current_file);
                }
            }
        }
        ToggleSplit => store.toggle_mode(),
        Comment | Discuss => {
            if let Some(anchor) = view.selected_anchor(store) {
                if action == Comment {
                    store.start_comment(Some(anchor), "", None);
                } else if store.start_discuss(Some(anchor), None).is_some() {
                    root.state.ui.show_discuss_panel = true;
                }
            }
        }
        Reply => {
            if let Some(layout) = &store.layout {
                let allowed = |path: &str| {
                    let file = layout.diff.file_index(path)?;
                    let header = layout.file_header_row(file)?;
                    view.rows.index(file, header)?;
                    if store.options.collapsed.contains(&file) {
                        return None;
                    }
                    Some(())
                };
                let focused = store
                    .focused_thread_id
                    .as_ref()
                    .filter(|id| {
                        store
                            .threads
                            .get(*id)
                            .and_then(|t| allowed(&t.path))
                            .is_some()
                    })
                    .cloned();
                let top = view.diff_list.logical_scroll_top().item_ix;
                let id = focused.or_else(|| {
                    (top..view.rows.len())
                        .filter_map(|ix| view.rows.row(ix))
                        .find_map(|r| {
                            let row = layout.rows[r];
                            let block = (row.kind == RowKind::Block)
                                .then(|| &layout.blocks[row.a as usize])?;
                            (block.kind == InlineBlockKind::ReviewThread).then(|| block.id.clone())
                        })
                });
                if let Some(id) = id {
                    store.start_reply(&id);
                }
            }
        }
        Cancel => {
            if store.selection.is_none() {
                return false;
            }
            store.clear_selection();
        }
        _ => return false,
    }
    true
}

pub(super) fn set_mode(root: &mut ReviewBuddyWindow, mode: DiffViewMode) {
    if let Some(store) = root.state.current_pr_mut() {
        root.files.report_position(store);
        store.set_mode(mode);
    }
}

fn on_key(
    root: &mut ReviewBuddyWindow,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) {
    let key = event.keystroke.key.as_str();
    let m = event.keystroke.modifiers;
    let diff_focused = root
        .files
        .diff_focus
        .as_ref()
        .is_some_and(|f| f.is_focused(window));
    let tree_focused = root.files.tree.is_focused(window);
    if !diff_focused && !tree_focused {
        return;
    }
    if m.platform && key == "f" {
        root.files.tree.focus_search(window, cx);
        cx.stop_propagation();
        window.prevent_default();
        return;
    }
    let plain = !m.platform && !m.control && !m.alt && !m.shift;
    let stroke = KeyStroke::with_modifiers(
        if key == "escape" { "\u{1b}" } else { key },
        m.platform,
        m.shift,
        m.alt,
        m.control,
    );
    let handled = if m.platform && key == "c" && diff_focused {
        let text = root.state.current_pr().and_then(|s| {
            root.files
                .selected_anchor(s)
                .and_then(|_| s.selected_text())
        });
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        true
    } else if let Some(action) = KeyBindings::action(&stroke, false) {
        review_action(root, action)
    } else if plain && tree_focused {
        super::files_tree::key(root, key)
    } else if plain {
        let v = &mut root.files;
        let page = v.diff_list.viewport_bounds().size.height;
        match key {
            "home" => v.scroll(0),
            "end" => v.scroll(v.rows.len()),
            "up" => v.scroll_pixels(-v.height),
            "down" => v.scroll_pixels(v.height),
            "pageup" => v.scroll_pixels(-page),
            "pagedown" | "space" => v.scroll_pixels(page),
            "left" => v.pan_code(px(-48.)),
            "right" => v.pan_code(px(48.)),
            _ => return,
        }
        true
    } else {
        false
    };
    if handled {
        cx.stop_propagation();
        window.prevent_default();
        cx.notify();
    }
}

pub(crate) fn render(
    view: &mut FilesChangedView,
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
    header: AnyElement,
    tree_width: Pixels,
    tree_resize: Option<AnyElement>,
) -> AnyElement {
    let p = Palette::for_window(window);
    let settings = state.services.settings();
    let typography = CodeTypography::from_settings(&settings, window);
    let theme = super::diff_theme::DiffTheme::from_settings(&settings, p);
    let Some(store) = state.current_pr_mut() else {
        return div().into_any_element();
    };
    view.sync(store, typography.row_height);
    let focus = view
        .diff_focus
        .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
        .clone();
    if store.wants_focus {
        window.focus(&focus);
        store.wants_focus = false;
    }
    let tree = super::files_tree::render(
        &mut view.tree, store, view.rows.file_count(), tree_width, p, window, cx,
    );
    let body = if view.rows.len() > 0 {
        view.code_width = px(0.);
        let selection = (view.drag.is_none())
            .then(|| view.selected_anchor(store))
            .flatten()
            .and_then(|anchor| {
                let selection = store.selection.as_ref()?;
                let row =
                    store
                        .layout
                        .as_ref()?
                        .row(selection.file, selection.side, selection.end)?;
                let count = anchor.end_line - anchor.start_line + 1;
                Some((
                    selection_bar::Tip::new(row, selection.side, selection.end_column),
                    count,
                ))
            });
        let tip = selection.as_ref().map(|(tip, _)| tip.clone());
        let typography_size = typography.size;
        let pinned = pinned_file_header(typography.clone(), p, cx);
        let diff = list(
            view.diff_list.clone(),
            cx.processor(move |root, ix, window, cx| {
                let Some(r) = root.files.rows.row(ix) else {
                    return div().into_any_element();
                };
                let tip = tip.as_ref().filter(|tip| tip.row == r);
                diff_rows::render(root, r, &typography, tip, p, &theme, window, cx)
            }),
        )
        .size_full();
        let number_size = typography_size;
        let track = cx.processor(move |root, (), _, _| {
            let split = root
                .state
                .current_pr()
                .is_some_and(|s| s.view_mode() == DiffViewMode::Split);
            let n = if split { 1. } else { 2. };
            let diff_width = root.files.diff_list.viewport_bounds().size.width;
            root.files.lane_width = diff_width / (if split { 2. } else { 1. })
                - ((number_size * (0.66 * root.files.number_digits as f32) + px(8.)) * n
                    + number_size * 1.4);
            if let Some(store) = root.state.current_pr_mut() {
                root.files.report_position(store);
            }
        });
        let list_state = view.diff_list.clone();
        let scroll = cx.listener(|root, event: &gpui::ScrollWheelEvent, window, cx| {
            let v = &mut root.files;
            let delta = event.delta.pixel_delta(v.height);
            let horizontal = delta.x.abs() > delta.y.abs() || event.modifiers.shift;
            if horizontal {
                v.pan_code(-if delta.x == px(0.) { delta.y } else { delta.x });
            } else if delta.y.abs() > v.height * 4. {
                v.scroll_pixels(-delta.y);
            } else {
                return;
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        });
        let band = diff_rows::scrollbar(&view.diff_list, view.rows.len(), view.height, p, cx);
        let bar =
            selection.map(|(tip, count)| selection_bar::render(&view.diff_list, tip, count, p, cx));
        div()
            .size_full()
            .relative()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(diff))
            .child(band)
            .children(bar)
            .child(pinned)
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        // Capture GPUI's final top item after it clamps at the bottom.
                        track((), window, cx);
                        let viewport = list_state.viewport_bounds();
                        window.on_mouse_event(
                            move |event: &gpui::ScrollWheelEvent, phase, window, cx| {
                                if phase == DispatchPhase::Capture
                                    && viewport.contains(&event.position)
                                {
                                    scroll(event, window, cx);
                                }
                            },
                        );
                    },
                )
                .absolute()
                .size(px(1.)),
            )
            .into_any_element()
    } else {
        let message = match &store.load_state {
            LoadState::Loading(_) => t("Loading diff…", "Загрузка изменений…").into(),
            LoadState::Failed(e) => format!(
                "{} {e}",
                t("Could not load diff.", "Не удалось загрузить изменения.")
            ),
            _ if store.file_filter.is_empty() && store.owner_filter.is_none() => {
                t("No changed files", "Нет изменённых файлов").into()
            }
            _ => t(
                "No files match the filters",
                "Нет файлов, которые подходят под фильтры",
            )
            .into(),
        };
        div()
            .p_3()
            .text_color(p.muted)
            .child(message)
            .into_any_element()
    };
    div()
        .id("files-changed")
        .size_full()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(p.bg)
        .text_color(p.text)
        .on_key_down(cx.listener(on_key))
        .capture_any_mouse_up(cx.listener(|root, event: &gpui::MouseUpEvent, _, cx| {
            if event.button == MouseButton::Left && root.files.drag.take().is_some() {
                if let Some(store) = root.state.current_pr_mut() {
                    if store.is_empty_text_selection() {
                        store.clear_selection();
                    }
                }
                cx.notify();
            }
        }))
        .child(
            div().flex().flex_1().min_h_0().child(tree).children(tree_resize).child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(header)
                    .child(
                        div()
                            .id("diff-pane")
                            .debug_selector(|| "diff-pane".into())
                            .track_focus(&focus)
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .border_1()
                            .border_color(p.bg)
                            .focus(move |d| d.border_color(p.accent))
                            .child(body),
                    ),
            ),
        )
        .into_any_element()
}
