use std::{cell::Cell, collections::HashMap, rc::Rc};

use gpui::prelude::FluentBuilder;
use gpui::{
    anchored, deferred, div, point, px, relative, AnyElement, AppContext, Bounds, Context, Div,
    Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Pixels,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Subscription, Window,
};
use review_buddy_core::ai::Model;

use super::super::{
    controls::{button, ButtonKind, Palette, Submit, TextInput, TextInputEvent},
    i18n::t,
    shell::{Dismiss, ReviewBuddyWindow as Root, SubmitReview},
};
use super::SettingsView;

pub(super) type Cx<'a> = Context<'a, Root>;

const CHOICE_WIDTH: f32 = 250.;

pub(in crate::gpui_ui) enum ChoiceStyle {
    Plain,
    Model,
    Compact {
        menu_width: Pixels,
        active: bool,
        on_open: fn(&mut Root),
    },
}

struct OpenChoice {
    id: SharedString,
    index: Option<usize>,
    scroll: ScrollHandle,
    filter: Option<(Entity<TextInput>, Subscription)>,
}

impl OpenChoice {
    fn new(
        id: SharedString,
        index: Option<usize>,
        model_menu: bool,
        access: fn(&mut Root) -> &mut ChoiceView,
        window: &mut Window,
        cx: &mut Cx<'_>,
    ) -> Self {
        let filter = model_menu.then(|| {
            let input = cx.new(|cx| TextInput::new("", t("Filter models…", "Фильтр моделей…"), cx));
            let events = cx.subscribe(&input, move |root, _, event, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    if let Some(open) = &mut access(root).open_choice {
                        open.index = None;
                        open.scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                }
            });
            window.focus(&input.focus_handle(cx), cx);
            (input, events)
        });
        Self {
            id,
            index,
            scroll: ScrollHandle::new(),
            filter,
        }
    }

    fn query(&self, cx: &gpui::App) -> String {
        self.filter.as_ref().map_or_else(String::new, |(input, _)| {
            input.read(cx).value().trim().to_lowercase()
        })
    }
}

#[derive(Default)]
pub(in crate::gpui_ui) struct ChoiceView {
    focus: HashMap<SharedString, FocusHandle>,
    open_choice: Option<OpenChoice>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::gpui_ui) captions: HashMap<SharedString, SharedString>,
}

impl ChoiceView {
    fn focus(&mut self, id: SharedString, cx: &mut Cx<'_>) -> FocusHandle {
        self.focus
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
            .clone()
    }

    pub(in crate::gpui_ui) fn is_open(&self) -> bool {
        self.open_choice.is_some()
    }

    pub(in crate::gpui_ui) fn close(&mut self) -> bool {
        self.open_choice.take().is_some()
    }
}

pub(in crate::gpui_ui) struct Choice<T> {
    pub value: T,
    label: SharedString,
    enabled: bool,
    group: Option<&'static str>,
}

impl<T> Choice<T> {
    pub fn new(value: T, label: impl Into<SharedString>) -> Self {
        Self {
            value,
            label: label.into(),
            enabled: true,
            group: None,
        }
    }

    pub fn unavailable(mut self) -> Self {
        self.enabled = false;
        self
    }

    pub fn starts_group(mut self, title: &'static str) -> Self {
        self.group = Some(title);
        self
    }
}

fn focusable(button: Stateful<Div>, handle: &FocusHandle) -> Stateful<Div> {
    button.tab_stop(true).track_focus(handle)
}

pub(super) fn command(
    view: &mut SettingsView,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    p: Palette,
    cx: &mut Cx<'_>,
    action: impl Fn(&mut Root, &mut Window, &mut Cx<'_>) + Clone + 'static,
) -> Stateful<Div> {
    let id = id.into();
    focusable(
        button(id.clone(), label, kind, p),
        &view.choices.focus(id.clone(), cx),
    )
    .debug_selector(move || id.to_string())
    .on_click(cx.listener({
        let action = action.clone();
        move |root, _, window, cx| action(root, window, cx)
    }))
    .on_key_down(
        cx.listener(move |root, event: &gpui::KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                action(root, window, cx);
            }
        }),
    )
}

pub(super) fn choices<T: Clone + PartialEq + 'static>(
    view: &mut SettingsView,
    id: impl Into<SharedString>,
    current: impl Into<SharedString>,
    selected: T,
    options: Vec<Choice<T>>,
    p: Palette,
    cx: &mut Cx<'_>,
    change: impl Fn(&mut Root, T, &mut Cx<'_>) + Clone + 'static,
) -> Div {
    select(
        &mut view.choices,
        |root| &mut root.settings.choices,
        id,
        current,
        selected,
        options,
        ChoiceStyle::Plain,
        p,
        cx,
        change,
    )
}

pub(in crate::gpui_ui) fn model_choices(
    view: &mut ChoiceView,
    access: fn(&mut Root) -> &mut ChoiceView,
    id: impl Into<SharedString>,
    selected: Option<String>,
    models: &[Model],
    p: Palette,
    cx: &mut Cx<'_>,
    change: impl Fn(&mut Root, Option<String>, &mut Cx<'_>) + Clone + 'static,
) -> Div {
    let default = t("Provider default", "По умолчанию у провайдера");
    let current = selected.as_deref().unwrap_or(default).to_owned();
    let options = std::iter::once(Choice::new(None, default))
        .chain(
            models
                .iter()
                .filter(|model| model.id != "default")
                .map(|model| Choice::new(Some(model.id.clone()), model.id.clone())),
        )
        .collect();
    select(
        view,
        access,
        id,
        current,
        selected,
        options,
        ChoiceStyle::Model,
        p,
        cx,
        change,
    )
}

pub(in crate::gpui_ui) fn select<T: Clone + PartialEq + 'static>(
    view: &mut ChoiceView,
    access: fn(&mut Root) -> &mut ChoiceView,
    id: impl Into<SharedString>,
    current: impl Into<SharedString>,
    selected: T,
    options: Vec<Choice<T>>,
    style: ChoiceStyle,
    p: Palette,
    cx: &mut Cx<'_>,
    change: impl Fn(&mut Root, T, &mut Cx<'_>) + Clone + 'static,
) -> Div {
    let id = id.into();
    let current = current.into();
    #[cfg(all(test, feature = "gpui-test-support"))]
    view.captions.insert(id.clone(), current.clone());
    let open = view.open_choice.as_ref().filter(|open| open.id == id);
    let shown = open.is_some();
    let model_menu = matches!(style, ChoiceStyle::Model);
    let (trigger_width, menu_width, active, on_open) = match style {
        ChoiceStyle::Compact {
            menu_width,
            active,
            on_open,
        } => (px(124.), menu_width, active || shown, Some(on_open)),
        _ => (px(CHOICE_WIDTH), px(CHOICE_WIDTH), false, None),
    };
    let compact = on_open.is_some();
    let filter = open.and_then(|open| open.filter.as_ref().map(|(input, _)| input.clone()));
    let query = open.map_or_else(String::new, |open| open.query(cx));
    let options: Rc<[_]> = options.into();
    let visible: Rc<[_]> = options
        .iter()
        .enumerate()
        .filter(|(_, option)| query.is_empty() || option.label.to_lowercase().contains(&query))
        .map(|(index, _)| index)
        .collect();
    let first = (!query.is_empty())
        .then(|| visible.iter().position(|&i| options[i].enabled))
        .flatten();
    let selected_index = visible
        .iter()
        .position(|&i| options[i].enabled && options[i].value == selected);
    let focus = view.focus(id.clone(), cx);
    let confirm = {
        let id = id.clone();
        let options = options.clone();
        let visible = visible.clone();
        let change = change.clone();
        let focus = focus.clone();
        move |root: &mut Root, window: &mut Window, cx: &mut Cx<'_>| {
            let view = access(root);
            let Some(open) = view.open_choice.as_ref().filter(|open| open.id == id) else {
                return;
            };
            let current_query = open.query(cx);
            let option = if current_query == query {
                open.index
                    .or(first)
                    .and_then(|index| visible.get(index).copied())
            } else if current_query.is_empty() {
                None
            } else {
                // Enter can arrive before the first frame with the new filter.
                options.iter().position(|option| {
                    option.enabled && option.label.to_lowercase().contains(&current_query)
                })
            }
            .and_then(|index| options.get(index))
            .filter(|option| option.enabled);
            if option.is_none() && !current_query.is_empty() {
                return;
            }
            view.close();
            if model_menu || compact {
                window.focus(&focus, cx);
            }
            if let Some(option) = option {
                change(root, option.value.clone(), cx);
            }
            cx.notify();
        }
    };
    let mut list = div()
        .flex()
        .flex_col()
        .w(trigger_width)
        .min_w_0()
        .max_w_full();
    let kind = if active {
        ButtonKind::Selected
    } else {
        ButtonKind::Normal
    };
    let toggle = button(id.clone(), "", kind, p)
        .debug_selector({
            let id = id.clone();
            move || id.to_string()
        })
        .w_full()
        .justify_between()
        .when(compact, |toggle| {
            toggle
                .relative()
                .h(px(23.))
                .pr(px(22.))
                .overflow_hidden()
                .focus(move |style| style.border_1().border_color(p.accent))
        })
        .when(model_menu, |toggle| {
            toggle
                .relative()
                .h_auto()
                .min_h(px(28.))
                .pr(px(25.))
                .py_1()
                .overflow_hidden()
                .line_height(px(18.))
                .focus(move |style| style.border_1().border_color(p.accent))
        })
        .child(
            div()
                .debug_selector(|| format!("{id}-value"))
                .min_w_0()
                // Measure wrapped text at the same definite width we paint.
                .when(model_menu, |label| {
                    label.w_full().flex_none().whitespace_normal()
                })
                .when(compact, |label| label.w_full().flex_none())
                .when(!model_menu, |label| label.truncate())
                .child(current),
        )
        .child(
            div()
                .flex_none()
                .when(model_menu || compact, |arrow| {
                    arrow
                        .absolute()
                        .right(px(9.))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                })
                .text_color(p.muted)
                .child(if shown { "▴" } else { "▾" }),
        );
    list = list.child(focusable(toggle, &focus).on_click(cx.listener({
        let id = id.clone();
        let focus = focus.clone();
        move |root, _, window, cx| {
            let view = access(root);
            if view.open_choice.as_ref().is_some_and(|open| open.id == id) {
                view.close();
            } else {
                let index = if compact { selected_index } else { None };
                let open = OpenChoice::new(id.clone(), index, model_menu, access, window, cx);
                if let Some(index) = index {
                    open.scroll.scroll_to_item(index);
                }
                view.open_choice = Some(open);
                if let Some(on_open) = on_open {
                    window.focus(&focus, cx);
                    on_open(root);
                }
            }
            cx.notify();
        }
    })));
    if let Some(open) = view.open_choice.as_ref().filter(|open| open.id == id) {
        // The trigger handles its own click even though it sits outside the menu.
        let trigger = Rc::new(Cell::new(Bounds::default()));
        list = list.on_children_prepainted({
            let trigger = trigger.clone();
            move |children, window, _| {
                trigger.set(children[0].intersect(&window.content_mask().bounds));
            }
        });
        let focused = open.index.or(first);
        let mut results = div()
            .id((gpui::ElementId::from(id.clone()), "options"))
            .debug_selector(|| format!("{id}-results"))
            .track_scroll(&open.scroll)
            .overflow_y_scroll()
            .min_h_0()
            .max_h(px(if model_menu {
                296.
            } else if compact {
                192.
            } else {
                164.
            }))
            .flex()
            .flex_col();
        for (index, &original_index) in visible.iter().enumerate() {
            let option = &options[original_index];
            let item = div()
                .id((id.clone(), original_index))
                .debug_selector(|| format!("{id}-option-{original_index}"))
                .px_2()
                .py_1()
                .flex_shrink_0()
                .rounded_sm()
                .text_color(if option.enabled { p.text } else { p.muted })
                .when(compact, |item| item.whitespace_normal())
                .child(option.label.clone());
            let item = if option.enabled {
                let active =
                    Some(index) == focused || (focused.is_none() && option.value == selected);
                item.when(active, |el| el.bg(p.panel).text_color(p.accent))
                    .cursor_pointer()
                    .hover(move |el| el.bg(p.panel))
                    .on_click(cx.listener({
                        let change = change.clone();
                        let value = option.value.clone();
                        let focus = focus.clone();
                        move |root, _, window, cx| {
                            access(root).close();
                            if model_menu || compact {
                                window.focus(&focus, cx);
                            }
                            change(root, value.clone(), cx);
                            cx.notify();
                        }
                    }))
            } else {
                item
            };
            results = if let Some(title) = option.group {
                results.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .child(
                            div()
                                .debug_selector(|| format!("{id}-group-{title}"))
                                .px_2()
                                .pt_1()
                                .text_size(px(11.))
                                .text_color(p.muted)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(item),
                )
            } else {
                results.child(item)
            };
        }
        let menu = if let Some(filter) = filter {
            let submit = confirm.clone();
            let dismiss_focus = focus.clone();
            div()
                .id((gpui::ElementId::from(id.clone()), "filter-menu"))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex_none()
                        .debug_selector(|| format!("{id}-filter"))
                        .child(filter.clone()),
                )
                .child(results.when(visible.is_empty(), |results| {
                    results.child(
                        div()
                            .debug_selector(|| format!("{id}-no-matches"))
                            .px_2()
                            .py_1()
                            .text_color(p.muted)
                            .child(t("No matching models", "Модели не найдены")),
                    )
                }))
                .capture_action(cx.listener(move |root, _: &Submit, window, cx| {
                    if !filter.read(cx).is_composing() {
                        submit(root, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(move |root, _: &Dismiss, window, cx| {
                    access(root).close();
                    window.focus(&dismiss_focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .capture_action(|_: &SubmitReview, _, cx| cx.stop_propagation())
        } else {
            results
        }
        .w(menu_width)
        .flex_shrink_0()
        .occlude()
        .bg(p.bg)
        .border_1()
        .border_color(p.border)
        .rounded_md()
        .shadow_md()
        .p_1();
        let menu = menu.on_mouse_down_out(cx.listener({
            let id = id.clone();
            move |root, event: &gpui::MouseDownEvent, _, cx| {
                if !trigger.get().contains(&event.position)
                    && access(root)
                        .open_choice
                        .as_ref()
                        .is_some_and(|open| open.id == id)
                {
                    access(root).close();
                    cx.notify();
                }
            }
        }));
        // Keep the popup outside the form's layout and its scrolling clip.
        list = list.child(deferred(
            div()
                .absolute()
                .left_0()
                .top(relative(1.))
                .mt_1()
                .child(anchored().child(menu)),
        ));
    }
    list.when(compact, |list| {
        let id = id.clone();
        list.capture_action(cx.listener(move |root, _: &Dismiss, _, cx| {
            let view = access(root);
            if view.open_choice.as_ref().is_some_and(|open| open.id == id) {
                view.close();
                cx.stop_propagation();
                cx.notify();
            }
        }))
    })
    .on_key_down(
        cx.listener(move |root, event: &gpui::KeyDownEvent, window, cx| {
            let key = event.keystroke.key.as_str();
            let view = access(root);
            let same = view.open_choice.as_ref().is_some_and(|open| open.id == id);
            if key == "escape" && same {
                view.close();
                if model_menu {
                    window.focus(&focus, cx);
                }
            } else if key == "space" && same && model_menu {
                return; // Space belongs to the filter field.
            } else if matches!(key, "enter" | "space") && same {
                confirm(root, window, cx);
            } else if matches!(key, "enter" | "space" | "up" | "down") {
                if !same {
                    view.open_choice = Some(OpenChoice::new(
                        id.clone(),
                        selected_index,
                        model_menu,
                        access,
                        window,
                        cx,
                    ));
                }
                if let Some(open) = &mut view.open_choice {
                    let index = open.index.or(first);
                    open.index = match (key, same) {
                        ("up", true) => (0..index.unwrap_or(visible.len()))
                            .rev()
                            .find(|&i| options[visible[i]].enabled)
                            .or(index),
                        ("down", true) => (index.map_or(0, |i| i + 1)..visible.len())
                            .find(|&i| options[visible[i]].enabled)
                            .or(index),
                        ("up", false) => {
                            index.or_else(|| visible.iter().rposition(|&i| options[i].enabled))
                        }
                        _ => index.or_else(|| visible.iter().position(|&i| options[i].enabled)),
                    };
                    if let Some(index) = open.index {
                        open.scroll.scroll_to_item(index);
                    }
                }
                if !same {
                    if let Some(on_open) = on_open {
                        on_open(root);
                    }
                }
            } else if matches!(key, "tab") && same {
                view.close();
                if model_menu {
                    window.focus(&focus, cx);
                }
                cx.notify();
                return;
            } else {
                return;
            }
            cx.stop_propagation();
            cx.notify();
        }),
    )
}

pub(super) fn row(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_start()
        .justify_between()
        .gap_3()
        .py_1()
        .child(div().pt_1().flex_1().min_w_0().child(label.into()))
        .child(control)
}

pub(super) fn note(text: impl Into<SharedString>, p: Palette) -> Div {
    div()
        .w_full()
        .min_w_0()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(p.muted)
        .child(text.into())
}

pub(super) fn section(
    title: &'static str,
    p: Palette,
    rows: impl IntoIterator<Item = AnyElement>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap_1p5()
        .child(
            div()
                .debug_selector(|| format!("settings-title-{title}"))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .debug_selector(|| format!("settings-card-{title}"))
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .gap_1()
                .px_3()
                .py_2()
                .bg(p.panel)
                .border_1()
                .border_color(p.border)
                .rounded_lg()
                .children(rows),
        )
}
