use gpui::{prelude::*, *};
use review_buddy_core::review::keybindings::{KeyBindings, ReviewAction};

use super::{
    controls::{Palette, TextInput, TextInputEvent},
    i18n::{is_russian, t},
    shell::ReviewBuddyWindow as Root,
};

actions!(rb_commands, [Toggle, Previous, Next, Close, KeepSearch]);

type Supports = fn(&Root, ReviewAction) -> bool;
type Dispatch = fn(&mut Root, ReviewAction, &mut Window, &mut Context<Root>);

#[derive(Default)]
pub(crate) struct CommandsView {
    open: Option<OpenPalette>,
}

impl CommandsView {
    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

struct OpenPalette {
    search: Entity<TextInput>,
    previous_focus: Option<FocusHandle>,
    supports: Supports,
    dispatch: Dispatch,
    // Keep the command, not its index: a change in availability must not retarget Enter.
    selected: Option<ReviewAction>,
    scroll: ScrollHandle,
    _events: Subscription,
}

fn title(action: ReviewAction) -> &'static str {
    let translated = match action {
        ReviewAction::NextFile => "Следующий файл",
        ReviewAction::PreviousFile => "Предыдущий файл",
        ReviewAction::NextHunk => "Следующий блок изменений",
        ReviewAction::PreviousHunk => "Предыдущий блок изменений",
        ReviewAction::NextThread => "Следующая ветка комментариев",
        ReviewAction::PreviousThread => "Предыдущая ветка комментариев",
        ReviewAction::ToggleViewed => "Отметить или снять отметку «Просмотрено»",
        ReviewAction::Comment => "Прокомментировать выделенное",
        ReviewAction::Discuss => "Обсудить выделенное",
        ReviewAction::Reply => "Ответить в ветке комментариев",
        ReviewAction::ToggleSplit => "Переключить вид изменений",
        ReviewAction::OpenByUrl => "Открыть PR по ссылке…",
        ReviewAction::CommandPalette => "Палитра команд",
        ReviewAction::Submit => "Отправить ревью",
        ReviewAction::ToggleSidebar => "Показать или скрыть входящие",
        ReviewAction::ToggleDiscussPanel => "Показать или скрыть обсуждение",
        ReviewAction::Cancel => "Отмена",
        ReviewAction::Summarize => "Создать сводку AI для PR",
        ReviewAction::PreReview => "Запустить предварительную проверку AI",
        ReviewAction::Refresh => "Обновить",
        ReviewAction::PushFixes => "Отправить коммиты с исправлениями…",
        ReviewAction::ExpandAllThreads => "Развернуть все ветки комментариев",
        ReviewAction::CollapseFile => "Свернуть или развернуть файл",
    };
    t(action.title(), translated)
}

fn search_hint() -> &'static str {
    t("Search commands…", "Найти команду…")
}

pub(crate) fn bind_keys(cx: &mut App) {
    // Match at the input's depth. Register after the shell's unscoped bindings.
    let context = Some("ReviewBuddyCommands > ReviewBuddyInput");
    cx.bind_keys([
        KeyBinding::new("cmd-k", Toggle, None),
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("down", Next, context),
        KeyBinding::new("escape", Close, context),
        KeyBinding::new("tab", KeepSearch, context),
        KeyBinding::new("shift-tab", KeepSearch, context),
        KeyBinding::new("cmd-enter", KeepSearch, context),
    ]);
}

pub(crate) fn toggle(
    root: &mut Root,
    window: &mut Window,
    cx: &mut Context<Root>,
    supports: Supports,
    dispatch: Dispatch,
) {
    if dismiss(root, window, cx) {
        return;
    }
    let previous_focus = window.focused(cx);
    let search = cx.new(|cx| TextInput::new("", search_hint(), cx));
    let events = cx.subscribe_in(&search, window, |root, _, event, window, cx| {
        let Some(open) = &root.commands.open else {
            return;
        };
        match event {
            TextInputEvent::Changed => {
                let selected = matching_actions(root, open.search.read(cx).value(), open.supports)
                    .first()
                    .copied();
                let open = root.commands.open.as_mut().unwrap();
                open.selected = selected;
                open.scroll.scroll_to_top_of_item(0);
                cx.notify();
            }
            TextInputEvent::Submit => {
                if let Some(action) = open.selected {
                    run(root, action, window, cx);
                }
            }
        }
    });
    window.focus(&search.focus_handle(cx), cx);
    root.commands.open = Some(OpenPalette {
        search,
        previous_focus,
        supports,
        dispatch,
        selected: matching_actions(root, "", supports).first().copied(),
        scroll: ScrollHandle::new(),
        _events: events,
    });
    cx.notify();
}

pub(crate) fn dismiss(root: &mut Root, window: &mut Window, cx: &mut Context<Root>) -> bool {
    let Some(open) = root.commands.open.take() else {
        return false;
    };
    if let Some(previous) = open.previous_focus {
        window.focus(&previous, cx);
    } else {
        window.blur(cx);
    }
    cx.notify();
    true
}

fn matching_actions(root: &Root, query: &str, supports: Supports) -> Vec<ReviewAction> {
    let query = query.trim();
    let mut ranked: Vec<_> = ReviewAction::ALL
        .into_iter()
        .filter(|&action| {
            !matches!(action, ReviewAction::CommandPalette | ReviewAction::Cancel)
                && supports(root, action)
        })
        .filter_map(|action| {
            let score = if query.is_empty() {
                Some(0)
            } else {
                let english = KeyBindings::fuzzy_score(query, action.title());
                let localized = is_russian()
                    .then(|| KeyBindings::fuzzy_score(query, title(action)))
                    .flatten();
                english
                    .max(localized)
                    .or_else(|| KeyBindings::fuzzy_score(query, action.id()))
            };
            score.map(|score| (action, score))
        })
        .collect();
    ranked.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
    ranked.into_iter().map(|(action, _)| action).collect()
}

fn step(root: &mut Root, down: bool, cx: &mut Context<Root>) {
    let Some(open) = &root.commands.open else {
        return;
    };
    let actions = matching_actions(root, open.search.read(cx).value(), open.supports);
    let index = actions
        .iter()
        .position(|&action| Some(action) == open.selected)
        .map_or(0, |index| {
            if down {
                (index + 1).min(actions.len() - 1)
            } else {
                index.saturating_sub(1)
            }
        });
    let open = root.commands.open.as_mut().unwrap();
    open.selected = actions.get(index).copied();
    if open.selected.is_some() {
        open.scroll.scroll_to_item(index);
    }
    cx.notify();
}

fn run(root: &mut Root, action: ReviewAction, window: &mut Window, cx: &mut Context<Root>) {
    let Some(open) = &root.commands.open else {
        return;
    };
    if !(open.supports)(root, action) {
        return;
    }
    let dispatch = open.dispatch;
    dismiss(root, window, cx);
    dispatch(root, action, window, cx);
}

pub(crate) fn render(
    root: &Root,
    palette: Palette,
    _: &mut Window,
    cx: &mut Context<Root>,
) -> Option<AnyElement> {
    let open = root.commands.open.as_ref()?;
    let hint = search_hint();
    if open.search.read(cx).placeholder() != hint {
        open.search
            .update(cx, |search, cx| search.set_placeholder(hint, cx));
    }
    let actions = matching_actions(root, open.search.read(cx).value(), open.supports);
    let results = div()
        .id("command-results")
        .flex()
        .flex_col()
        .min_h_0()
        .max_h(px(260.))
        .overflow_y_scroll()
        .track_scroll(&open.scroll)
        .when(actions.is_empty(), |results| {
            results.child(
                div()
                    .id("no-matching-commands")
                    .debug_selector(|| "no-matching-commands".into())
                    .px_2()
                    .py_1()
                    .text_color(palette.muted)
                    .child(t("No matching commands", "Команды не найдены")),
            )
        })
        .children(actions.into_iter().map(|action| {
            div()
                .id(action.id())
                .debug_selector(|| action.id().into())
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .h(px(26.))
                .flex_shrink_0()
                .rounded_sm()
                .cursor_pointer()
                .when(open.selected == Some(action), |div| {
                    div.bg(palette.selected)
                })
                .hover(move |style| style.bg(palette.hover))
                .on_click(cx.listener(move |root, _, window, cx| run(root, action, window, cx)))
                .child(div().min_w_0().truncate().child(title(action)))
                .child(
                    div()
                        .flex_none()
                        .text_color(palette.muted)
                        .child(action.shortcut().unwrap_or("")),
                )
        }));
    Some(
        div()
            .id("command-palette")
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .p_3()
            .occlude()
            .key_context("ReviewBuddyCommands")
            .on_action(cx.listener(|root, _: &Previous, _, cx| step(root, false, cx)))
            .on_action(cx.listener(|root, _: &Next, _, cx| step(root, true, cx)))
            .on_action(cx.listener(|root, _: &Close, window, cx| {
                dismiss(root, window, cx);
            }))
            .on_action(|_: &KeepSearch, _, _| {})
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w(px(440.))
                    .max_w_full()
                    .max_h_full()
                    .p_2()
                    .bg(palette.panel)
                    .text_color(palette.text)
                    .border_1()
                    .border_color(palette.border)
                    .rounded_md()
                    .child(open.search.clone())
                    .child(results),
            )
            .into_any_element(),
    )
}

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "commands_tests.rs"]
mod tests;
