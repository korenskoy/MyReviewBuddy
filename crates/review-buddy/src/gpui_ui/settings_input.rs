use std::{cell::Cell, rc::Rc};

use gpui::prelude::FluentBuilder;
use gpui::{
    anchored, deferred, div, px, relative, AnyElement, Bounds, Context, Div, FocusHandle,
    InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window,
};

use super::super::{
    controls::{button, ButtonKind, Palette},
    shell::ReviewBuddyWindow as Root,
};
use super::SettingsView;

pub(super) type Cx<'a> = Context<'a, Root>;

const CHOICE_WIDTH: f32 = 250.;

pub(super) struct OpenChoice {
    id: SharedString,
    index: Option<usize>,
    scroll: ScrollHandle,
}

pub(super) struct Choice<T> {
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
        &view.focus(id.clone(), cx),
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
    let id = id.into();
    let current = current.into();
    #[cfg(all(test, feature = "gpui-test-support"))]
    view.choice_captions.insert(id.clone(), current.clone());
    let open = view.open_choice.as_ref().filter(|open| open.id == id);
    let shown = open.is_some();
    let mut list = div()
        .flex()
        .flex_col()
        .w(px(CHOICE_WIDTH))
        .min_w_0()
        .max_w_full();
    let toggle = button(id.clone(), "", ButtonKind::Normal, p)
        .debug_selector({
            let id = id.clone();
            move || id.to_string()
        })
        .w_full()
        .justify_between()
        .child(div().min_w_0().truncate().child(current))
        .child(
            div()
                .flex_none()
                .text_color(p.muted)
                .child(if shown { "▴" } else { "▾" }),
        );
    list = list.child(
        focusable(toggle, &view.focus(id.clone(), cx)).on_click(cx.listener({
            let id = id.clone();
            move |root, _, _, cx| {
                if root
                    .settings
                    .open_choice
                    .as_ref()
                    .is_some_and(|open| open.id == id)
                {
                    root.settings.open_choice = None;
                } else {
                    root.settings.open_choice = Some(OpenChoice {
                        id: id.clone(),
                        index: None,
                        scroll: ScrollHandle::new(),
                    });
                }
                cx.notify();
            }
        })),
    );
    if let Some(open) = view.open_choice.as_ref().filter(|open| open.id == id) {
        // The trigger handles its own click even though it sits outside the menu.
        let trigger = Rc::new(Cell::new(Bounds::default()));
        list = list.on_children_prepainted({
            let trigger = trigger.clone();
            move |children, window, _| {
                trigger.set(children[0].intersect(&window.content_mask().bounds));
            }
        });
        let focused = open.index;
        let mut menu = div()
            .id((gpui::ElementId::from(id.clone()), "options"))
            .track_scroll(&open.scroll)
            .overflow_y_scroll()
            .w(px(CHOICE_WIDTH))
            .max_h(px(164.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .occlude()
            .bg(p.bg)
            .border_1()
            .border_color(p.border)
            .rounded_md()
            .shadow_md()
            .p_1();
        for (index, option) in options.iter().enumerate() {
            let item = div()
                .id((id.clone(), index))
                .debug_selector(|| format!("{id}-option-{index}"))
                .px_2()
                .py_1()
                .flex_shrink_0()
                .rounded_sm()
                .text_color(if option.enabled { p.text } else { p.muted })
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
                        move |root, _, _, cx| {
                            root.settings.open_choice = None;
                            change(root, value.clone(), cx);
                            cx.notify();
                        }
                    }))
            } else {
                item
            };
            menu = if let Some(title) = option.group {
                menu.child(
                    div().flex().flex_col().flex_shrink_0().child(
                        div()
                            .debug_selector(|| format!("{id}-group-{title}"))
                            .px_2()
                            .pt_1()
                            .text_size(px(11.))
                            .text_color(p.muted)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    ).child(item),
                )
            } else {
                menu.child(item)
            };
        }
        let menu = menu.on_mouse_down_out(cx.listener({
            let id = id.clone();
            move |root, event: &gpui::MouseDownEvent, _, cx| {
                if !trigger.get().contains(&event.position)
                    && root
                        .settings
                        .open_choice
                        .as_ref()
                        .is_some_and(|open| open.id == id)
                {
                    root.settings.open_choice = None;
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
    list.on_key_down(cx.listener(move |root, event: &gpui::KeyDownEvent, _, cx| {
        let key = event.keystroke.key.as_str();
        let same = root
            .settings
            .open_choice
            .as_ref()
            .is_some_and(|open| open.id == id);
        if key == "escape" && same {
            root.settings.open_choice = None;
        } else if matches!(key, "enter" | "space") && same {
            if let Some(index) = root.settings.open_choice.take().and_then(|open| open.index) {
                if let Some(option) = options.get(index).filter(|option| option.enabled) {
                    change(root, option.value.clone(), cx);
                }
            }
        } else if matches!(key, "enter" | "space" | "up" | "down") {
            if !same {
                root.settings.open_choice = Some(OpenChoice {
                    id: id.clone(),
                    index: options
                        .iter()
                        .position(|option| option.enabled && option.value == selected),
                    scroll: ScrollHandle::new(),
                });
            }
            if let Some(open) = &mut root.settings.open_choice {
                open.index = match (key, same) {
                    ("up", true) => (0..open.index.unwrap_or(options.len()))
                        .rev()
                        .find(|&i| options[i].enabled)
                        .or(open.index),
                    ("down", true) => ((open.index.map_or(0, |i| i + 1))..options.len())
                        .find(|&i| options[i].enabled)
                        .or(open.index),
                    ("up", false) => open
                        .index
                        .or_else(|| options.iter().rposition(|option| option.enabled)),
                    _ => open
                        .index
                        .or_else(|| options.iter().position(|option| option.enabled)),
                };
                if let Some(index) = open.index {
                    open.scroll.scroll_to_item(index);
                }
            }
        } else if matches!(key, "tab") && same {
            root.settings.open_choice = None;
            cx.notify();
            return;
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }))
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
