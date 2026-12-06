use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, uniform_list, AnyElement, AppContext, Context, Div, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, Pixels, ScrollStrategy, SharedString, Stateful,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, Window,
};
use review_buddy_core::{codeowners::CodeOwners, DiffSet, FileStatus};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use super::{
    controls::{button, ButtonKind, Palette, TextInput, TextInputEvent},
    files_changed::visible_file,
    i18n::{is_russian, t},
    shell::ReviewBuddyWindow,
};
use crate::{
    file_tree::{FileTreeBuilder, FileTreeRow},
    pr_store::{OwnerFilter, OwnerLookup, PRStore},
};

#[derive(Default)]
pub(super) struct FileTreeView {
    diff: Option<Arc<DiffSet>>,
    owner_version: u64,
    query: String,
    dirty: bool,
    rows: Vec<FileTreeRow>,
    item_by_file: HashMap<usize, usize>,
    collapsed: HashSet<String>,
    flat: bool,
    active: Option<usize>,
    rank_by_file: HashMap<usize, usize>,
    scroll: UniformListScrollHandle,
    focus: Option<FocusHandle>,
    search: Option<Entity<TextInput>>,
    owners_open: bool,
    owners_key: Option<Arc<CodeOwners>>,
    owners: Vec<(Option<OwnerFilter>, SharedString)>,
    order_open: bool,
}

impl FileTreeView {
    pub fn reset(&mut self) {
        let flat = self.flat;
        *self = Self {
            flat,
            ..Self::default()
        };
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.as_ref().is_some_and(|f| f.is_focused(window))
    }

    pub fn focus_search(&self, window: &mut Window, cx: &Context<ReviewBuddyWindow>) {
        if let Some(search) = &self.search {
            window.focus(&search.read(cx).focus_handle(cx));
        }
    }

    fn sync(&mut self, store: &PRStore) {
        let changed_diff = match (&self.diff, &store.diff) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed_diff {
            self.owners_key = None;
        }
        if self.dirty
            || changed_diff
            || self.query != store.file_filter
            || self.owner_version != store.owner_filter_version
        {
            self.dirty = false;
            self.diff.clone_from(&store.diff);
            self.query.clone_from(&store.file_filter);
            self.owner_version = store.owner_filter_version;
            let order = store.review_order();
            let paths: Vec<_> = store.files().iter().map(|f| f.path().to_owned()).collect();
            let priority: Vec<_> = store
                .diff
                .as_ref()
                .map(|d| order.iter().filter_map(|p| d.file_index(p)).collect())
                .unwrap_or_default();
            self.rank_by_file = priority.iter().enumerate().map(|(i, &f)| (f, i)).collect();
            self.rows = if self.flat {
                let query = self.query.to_lowercase();
                paths
                    .iter()
                    .enumerate()
                    .filter(|(i, p)| {
                        !store.options.hidden_files.contains(i)
                            && (query.is_empty() || p.to_lowercase().contains(&query))
                    })
                    .map(|(file, path)| FileTreeRow {
                        id: path.clone(),
                        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
                        depth: 0,
                        is_folder: false,
                        is_section: false,
                        file_index: Some(file),
                        rank: self.rank_by_file.get(&file).map(|i| i + 1),
                    })
                    .collect()
            } else {
                // Expand folders temporarily during search so a match never sits
                // behind a collapsed folder that the search also hid.
                let empty = HashSet::new();
                let folds = if self.query.is_empty() {
                    &self.collapsed
                } else {
                    &empty
                };
                FileTreeBuilder::rows(
                    &paths,
                    &self.query,
                    folds,
                    &priority,
                    &store.options.hidden_files,
                )
                .0
            };
            self.item_by_file = self
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, r)| Some((r.file_index?, i)))
                .collect();
            self.active = None;
        }
        if self.active != Some(store.current_file) {
            self.active = Some(store.current_file);
            if let Some(&ix) = self.item_by_file.get(&store.current_file) {
                self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
            }
        }
        if self.owners_open {
            if let OwnerLookup::Ready(rules, matches) = &store.owner_lookup {
                if self
                    .owners_key
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(old, rules))
                    || changed_diff
                {
                    self.owners_key = Some(rules.clone());
                    self.owners = [(None, "".into()), (Some(OwnerFilter::Unowned), "".into())]
                        .into_iter()
                        .chain(matches.choices.iter().map(|(id, label)| {
                            (Some(OwnerFilter::Owner(id.clone())), label.clone().into())
                        }))
                        .collect();
                }
            } else {
                self.owners_key = None;
                self.owners.clear();
            }
        }
    }
}

pub(super) fn key(root: &mut ReviewBuddyWindow, key: &str) -> bool {
    let v = &mut root.files;
    let Some(store) = root.state.current_pr_mut() else {
        return false;
    };
    let top = v.tree.item_by_file.get(&store.current_file).copied();
    let rows = &v.tree.rows;
    let file = match key {
        "up" | "pageup" => {
            let from = top
                .unwrap_or(rows.len())
                .saturating_sub(if key == "up" { 0 } else { 14 });
            rows.get(..from)
                .into_iter()
                .flatten()
                .rev()
                .find_map(|r| r.file_index)
        }
        "down" | "pagedown" => {
            let from = top
                .map_or(0, |i| i + 1)
                .saturating_add(if key == "down" { 0 } else { 14 })
                .min(rows.len().saturating_sub(1));
            rows.get(from..)
                .into_iter()
                .flatten()
                .find_map(|r| r.file_index)
        }
        "home" => rows.iter().find_map(|r| r.file_index),
        "end" => rows.iter().rev().find_map(|r| r.file_index),
        "enter" | "space" => top.and_then(|i| rows[i].file_index),
        _ => return false,
    };
    if let Some(file) = file {
        v.jump(store, file);
    }
    true
}

pub(super) fn pane_width(window_width: Pixels) -> Pixels {
    px((f32::from(window_width) * 0.18).clamp(156., 246.))
}

pub(super) fn render(
    view: &mut FileTreeView,
    store: &PRStore,
    count: usize,
    p: Palette,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> impl IntoElement {
    view.sync(store);
    let focus = view
        .focus
        .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
        .clone();
    let placeholder = t("Find file…", "Найти файл…");
    let search = view
        .search
        .get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new(store.file_filter.clone(), placeholder, cx));
            cx.subscribe_in(&input, window, |root, field, event, window, cx| {
                match event {
                    TextInputEvent::Changed => {
                        let query = field.read(cx).value().to_string();
                        if let Some(store) = root.state.current_pr_mut() {
                            store.file_filter = query;
                            store.focused_thread_id = None;
                        }
                    }
                    TextInputEvent::Submit => {
                        if let Some(focus) = &root.files.tree.focus {
                            window.focus(focus);
                        }
                        key(root, "home");
                    }
                }
                cx.notify();
            })
            .detach();
            input
        })
        .clone();
    let field = search.read(cx);
    if field.placeholder() != placeholder || field.value() != store.file_filter {
        search.update(cx, |field, cx| {
            field.set_placeholder(placeholder, cx);
            if field.value() != store.file_filter {
                field.set_value(store.file_filter.clone(), cx);
            }
        });
    }
    let scrollbar = scrollbar(&view.scroll, p);
    let tree = uniform_list(
        "files-tree-rows",
        view.rows.len(),
        cx.processor(move |root, range: std::ops::Range<usize>, _, cx| {
            range.map(|ix| row(root, ix, p, cx)).collect()
        }),
    )
    .track_scroll(view.scroll.clone())
    .size_full();
    let owner_label = match &store.owner_filter {
        Some(OwnerFilter::Unowned) => t("Unowned", "Без владельца"),
        _ => store
            .owner_filter_label()
            .unwrap_or_else(|| t("Code owner", "Владелец кода")),
    };
    let file = store
        .current_diff_file()
        .filter(|f| view.item_by_file.contains_key(f));
    let rank = file.and_then(|f| view.rank_by_file.get(&f)).copied();
    let order_button = button(
        "review-order",
        t("Order", "Порядок"),
        if view.order_open {
            ButtonKind::Selected
        } else {
            ButtonKind::Normal
        },
        p,
    )
    .tab_index(0)
    .focus(move |d| d.border_color(p.accent))
    .on_click(cx.listener(|root, _, _, cx| {
        root.files.tree.order_open = !root.files.tree.order_open;
        root.files.tree.owners_open = false;
        cx.notify();
    }));
    let total = store.files().len();
    let viewed = store.viewed_count();
    let stats = if is_russian() {
        if count < total {
            format!("Файлы: {count} из {total} · Просмотрено: {viewed}")
        } else {
            format!("Просмотрено: {viewed} из {total}")
        }
    } else if count < total {
        format!("{count} of {total} files · {viewed} viewed")
    } else {
        format!("{viewed} / {total} files viewed")
    };
    div()
        .w(pane_width(window.viewport_size().width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(p.panel)
        .border_r_1()
        .border_color(p.border)
        .child(div().p_1().child(search))
        .child(
            div()
                .px_1()
                .pb_1()
                .flex()
                .flex_wrap()
                .gap_1()
                .text_size(px(11.))
                .child(
                    button(
                        "owner-filter",
                        owner_label.to_owned(),
                        if store.owner_filter.is_some() || view.owners_open {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Normal
                        },
                        p,
                    )
                    .min_w_0()
                    .max_w_full()
                    .overflow_hidden()
                    .h(px(23.))
                    .tab_index(0)
                    .focus(move |d| d.border_color(p.accent))
                    .on_click(cx.listener(|root, _, _, cx| {
                        let tree = &mut root.files.tree;
                        tree.owners_open = !tree.owners_open;
                        tree.order_open = false;
                        if tree.owners_open {
                            if let Some(store) = root.state.current_pr_mut() {
                                store.request_codeowners();
                            }
                        }
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        "tree-mode",
                        if view.flat {
                            t("List", "Список")
                        } else {
                            t("Tree", "Дерево")
                        },
                        ButtonKind::Normal,
                        p,
                    )
                    .h(px(23.))
                    .tab_index(0)
                    .focus(move |d| d.border_color(p.accent))
                    .on_click(cx.listener(|root, _, _, cx| {
                        let tree = &mut root.files.tree;
                        tree.flat = !tree.flat;
                        tree.dirty = true;
                        cx.notify();
                    })),
                )
                .children(file.map(|_| order_button.h(px(23.)))),
        )
        .children(view.owners_open.then(|| owner_menu(view, store, p, cx)))
        .children((view.order_open && file.is_some()).then(|| {
            order_menu(
                store.files()[file.unwrap()].path(),
                rank,
                store.custom_review_order.is_some(),
                p,
                cx,
            )
        }))
        .child(
            div()
                .id("files-tree")
                .debug_selector(|| "files-tree".into())
                .track_focus(&focus)
                .flex_1()
                .min_h_0()
                .flex()
                .border_1()
                .border_color(p.panel)
                .focus(move |d| d.border_color(p.accent))
                .child(div().flex_1().min_w_0().h_full().child(tree))
                .child(scrollbar),
        )
        .child(
            div()
                .border_t_1()
                .border_color(p.border)
                .px_2()
                .py_1()
                .text_size(px(11.))
                .text_color(p.muted)
                .when(!is_russian(), |d| d.truncate())
                .child(stats),
        )
}

fn row(
    root: &ReviewBuddyWindow,
    ix: usize,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> Stateful<Div> {
    let tree = &root.files.tree;
    let entry = &tree.rows[ix];
    let padding = (entry.depth.min(5) * 9 + 6) as f32;
    let base = div()
        .id(ix)
        .w_full()
        .h(px(if tree.flat { 33. } else { 24. }))
        .pl(px(padding))
        .pr_1()
        .flex()
        .items_center()
        .gap_1()
        .text_size(px(12.))
        .overflow_hidden();
    if entry.is_section {
        let label = match entry.id.as_str() {
            "§first" => t("Review first", "Сначала на ревью").into(),
            "§all" => t("All files", "Все файлы").into(),
            _ => SharedString::from(entry.name.clone()),
        };
        return base.text_color(p.muted).text_xs().child(label);
    }
    if entry.is_folder {
        let id = entry.id.clone();
        let marker = if tree.collapsed.contains(&id) && tree.query.is_empty() {
            "▸"
        } else {
            "▾"
        };
        return base
            .text_color(p.muted)
            .child(div().w(px(18.)).flex_shrink_0().text_center().child(marker))
            .child(div().min_w_0().truncate().child(entry.name.clone()))
            .cursor_pointer()
            .hover(move |d| d.bg(p.border))
            .on_click(cx.listener(move |root, _, window, cx| {
                let tree = &mut root.files.tree;
                if !tree.query.is_empty() {
                    return;
                }
                if !tree.collapsed.remove(&id) {
                    tree.collapsed.insert(id.clone());
                }
                tree.dirty = true;
                if let Some(focus) = &tree.focus {
                    window.focus(focus);
                }
                cx.notify();
            }));
    }
    let store = root.state.current_pr().expect("tree requires a PR");
    let file = entry.file_index.expect("file tree row");
    let data = &store.files()[file];
    let path: SharedString = data.path().to_owned().into();
    let open = store
        .open_thread_count_by_path
        .get(data.path())
        .copied()
        .unwrap_or(0);
    let viewed = store.is_viewed(file);
    let active = tree.active == Some(file);
    let launch = path.clone();
    let (marker, color) = if viewed {
        ("✓", p.accent)
    } else {
        match data.status {
            FileStatus::Added => ("+", p.text),
            FileStatus::Deleted => ("−", p.danger),
            FileStatus::Renamed | FileStatus::Copied => ("→", p.muted),
            _ => ("○", p.muted),
        }
    };
    base.when(active, |d| d.bg(p.selected))
        .when(!active, |d| d.hover(move |d| d.bg(p.border)))
        .child(
            div()
                .id("viewed")
                .tab_index(0)
                .cursor_pointer()
                .flex_shrink_0()
                .w(px(18.))
                .h(px(20.))
                .rounded_sm()
                .border_1()
                .border_color(gpui::transparent_black())
                .text_color(color)
                .text_center()
                .hover(move |d| d.bg(p.hover))
                .focus(move |d| d.border_color(p.accent))
                .on_click(cx.listener(move |root, _, _, cx| {
                    cx.stop_propagation();
                    let Some(file) = visible_file(root, &path) else {
                        return;
                    };
                    if let Some(store) = root.state.current_pr_mut() {
                        store.toggle_viewed(file);
                    }
                    cx.notify();
                }))
                .child(marker),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .justify_center()
                .child(
                    div()
                        .truncate()
                        .text_color(if viewed && !active { p.muted } else { p.text })
                        .child(entry.name.clone()),
                )
                .children(tree.flat.then(|| {
                    div()
                        .truncate()
                        .text_size(px(10.))
                        .text_color(p.muted)
                        .child(
                            launch
                                .rsplit_once('/')
                                .map_or("", |(dir, _)| dir)
                                .to_owned(),
                        )
                })),
        )
        .children((open > 0).then(|| div().text_color(p.muted).text_xs().child(open.to_string())))
        .cursor_pointer()
        .on_click(cx.listener(move |root, _, window, cx| {
            let Some(file) = visible_file(root, &launch) else {
                return;
            };
            if let Some(focus) = &root.files.tree.focus {
                window.focus(focus);
            }
            if let Some(store) = root.state.current_pr_mut() {
                root.files.jump(store, file);
            }
            cx.notify();
        }))
}

fn owner_menu(
    view: &FileTreeView,
    store: &PRStore,
    p: Palette,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    if !matches!(store.owner_lookup, OwnerLookup::Ready(..)) {
        let message = match &store.owner_lookup {
            OwnerLookup::Missing => t("No CODEOWNERS file", "Нет файла CODEOWNERS"),
            OwnerLookup::Failed(_) => t(
                "Could not load CODEOWNERS. Reopen to retry.",
                "Не удалось загрузить CODEOWNERS. Откройте список снова.",
            ),
            _ => t("Loading CODEOWNERS…", "Загрузка CODEOWNERS…"),
        };
        return div()
            .px_2()
            .py_1()
            .text_xs()
            .text_color(p.muted)
            .child(message)
            .children(store.owner_filter.is_some().then(|| {
                button(
                    "clear-code-owner",
                    t("All owners", "Все владельцы"),
                    ButtonKind::Normal,
                    p,
                )
                .tab_index(0)
                .on_click(cx.listener(|root, _, _, cx| {
                    if let Some(store) = root.state.current_pr_mut() {
                        store.set_owner_filter(None);
                    }
                    cx.notify();
                }))
            }))
            .into_any_element();
    }
    let height = view.owners.len().min(7) as f32 * 25.;
    uniform_list(
        "codeowners-menu",
        view.owners.len(),
        cx.processor(move |root, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|ix| {
                    let (owner, label) = root.files.tree.owners[ix].clone();
                    let label = match &owner {
                        None => t("All owners", "Все владельцы").into(),
                        Some(OwnerFilter::Unowned) => t("Unowned", "Без владельца").into(),
                        Some(OwnerFilter::Owner(_)) => label,
                    };
                    let selected = root
                        .state
                        .current_pr()
                        .is_some_and(|s| s.owner_filter == owner);
                    button(
                        ix,
                        label,
                        if selected {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Normal
                        },
                        p,
                    )
                    .w_full()
                    .h(px(25.))
                    .min_w_0()
                    .overflow_hidden()
                    .tab_index(0)
                    .focus(move |d| d.border_color(p.accent))
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.files.tree.owners_open = false;
                        if let Some(store) = root.state.current_pr_mut() {
                            store.set_owner_filter(owner.clone());
                        }
                        cx.notify();
                    }))
                })
                .collect()
        }),
    )
    .h(px(height))
    .w_full()
    .into_any_element()
}

fn order_menu(
    path: &str,
    rank: Option<usize>,
    reset: bool,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> impl IntoElement {
    let path: SharedString = path.to_owned().into();
    let action = |id, label, update: fn(&mut PRStore, &str)| {
        let path = path.clone();
        button(id, label, ButtonKind::Normal, p).on_click(cx.listener(move |root, _, _, cx| {
            if visible_file(root, &path).is_none() {
                return;
            }
            if let Some(store) = root.state.current_pr_mut() {
                update(store, &path);
            }
            root.files.tree.order_open = false;
            cx.notify();
        }))
    };
    div()
        .flex()
        .flex_wrap()
        .gap_1()
        .p_1()
        .border_b_1()
        .border_color(p.border)
        .child(action(
            "order-toggle",
            if rank.is_some() {
                t("Remove from first", "Убрать приоритет")
            } else {
                t("Review first", "Сначала на ревью")
            },
            if rank.is_some() {
                PRStore::remove_from_review_order
            } else {
                PRStore::add_to_review_order
            },
        ))
        .children(rank.map(|_| action("order-up", "↑", |s, p| s.move_in_review_order(p, -1))))
        .children(rank.map(|_| action("order-down", "↓", |s, p| s.move_in_review_order(p, 1))))
        .children(reset.then(|| {
            action("order-reset", t("Reset", "Сбросить"), |s, _| {
                s.reset_review_order()
            })
        }))
}

fn scrollbar(handle: &UniformListScrollHandle, p: Palette) -> impl IntoElement {
    use gpui::{canvas, fill, point, size, Bounds, MouseButton, Pixels};
    let scroll = handle.0.borrow().base_handle.clone();
    let drag = scroll.clone();
    let jump = |scroll: &gpui::ScrollHandle, y: Pixels, w: &mut Window| {
        let bounds = scroll.bounds();
        let f = ((y - bounds.top()) / bounds.size.height.max(px(1.))).clamp(0., 1.);
        scroll.set_offset(point(px(0.), -scroll.max_offset().height * f));
        w.refresh();
    };
    let paint = scroll.clone();
    div()
        .id("files-scrollbar")
        .w(px(10.))
        .h_full()
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, move |e, w, _| {
            jump(&scroll, e.position.y, w)
        })
        .on_mouse_move(move |e, w, _| {
            if e.dragging() {
                jump(&drag, e.position.y, w);
            }
        })
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, w, _| {
                    let limit = paint.max_offset().height;
                    if limit <= px(0.) {
                        return;
                    }
                    let h = bounds.size.height;
                    let thumb = (h * (h / (h + limit))).max(px(22.)).min(h);
                    let y = bounds.top() + (h - thumb) * (-paint.offset().y / limit);
                    w.paint_quad(
                        fill(
                            Bounds::new(point(bounds.left() + px(3.), y), size(px(4.), thumb)),
                            gpui::Rgba { a: 0.55, ..p.muted },
                        )
                        .corner_radii(px(2.)),
                    );
                },
            )
            .size_full(),
        )
}
