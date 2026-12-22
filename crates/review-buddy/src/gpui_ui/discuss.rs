use std::collections::HashSet;

use gpui::{prelude::*, *};
use review_buddy_core::{
    ai::{
        transcript::{DiscussMessage, Role},
        Action,
    },
    diff::layout::InlineBlockRef,
    CodeAnchor, DiscussStatus, DiscussThread, FixStatus, PRRef,
};

use crate::{
    app::AppState,
    discuss::DiscussController,
    pr_store::{PRStore, TaskState},
};

use super::{
    ai::{
        current_store,
        profiles::{self, col, command, copy, notice, row, Target},
    },
    controls::{button, ButtonKind, Palette, Tooltip},
    diff_geometry::DisplayLine,
    i18n::{self, t},
    review::markdown,
    settings::{font::CodeTypography, input::ChoiceView},
    shell::ReviewBuddyWindow,
    text_editor::{TextEditor, TextEditorEvent},
};

type Cx<'a> = Context<'a, ReviewBuddyWindow>;

#[cfg(all(test, feature = "gpui-test-support"))]
mod tests;

#[derive(Default)]
pub(crate) struct ViewState {
    editor: Option<Editor>,
    scroll: ScrollHandle,
    profile_open: Option<Action>,
    pub(super) profile_choices: ChoiceView,
    expanded_tools: HashSet<String>,
    replaces_diff: bool,
}

impl ViewState {
    pub(crate) fn set_replaces_diff(&mut self, replaces_diff: bool) {
        self.replaces_diff = replaces_diff;
    }
}

struct Editor {
    pr: PRRef,
    thread: String,
    input: Entity<TextEditor>,
    _events: Subscription,
}

pub(crate) fn start_selected(state: &mut AppState) -> Option<String> {
    let store = state.current_pr_mut()?;
    if store.is_empty_text_selection() {
        return None;
    }
    let id = store.start_discuss(None, None)?;
    state.ui.show_discuss_panel = true;
    Some(id)
}

pub(crate) fn render(
    view: &mut ViewState,
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Cx<'_>,
) -> AnyElement {
    let p = Palette::for_window(window);
    let Some(store) = state.current_pr_mut() else {
        return div().into_any_element();
    };
    let active = store
        .active_discuss_id
        .clone()
        .filter(|id| store.discuss_threads.contains_key(id));
    let bar = row()
        .h(px(38.))
        .gap_1()
        .px_2()
        .border_b_1()
        .border_color(p.border)
        .when(active.is_some(), |bar| {
            bar.child(
                command("discuss-back", "‹", ButtonKind::Normal, p, cx, {
                    let pr = store.pr_ref.clone();
                    move |root, _, _| {
                        if let Some(store) = current_store(root, &pr) {
                            store.active_discuss_id = None;
                        }
                    }
                })
                .h(px(24.))
                .tooltip(|_, cx| {
                    cx.new(|_| Tooltip(t("All conversations", "Все обсуждения").into()))
                        .into()
                }),
            )
        })
        .child(
            div()
                .flex_1()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(t("Discuss", "Обсуждение")),
        )
        .child(
            command(
                "discuss-close",
                "×",
                ButtonKind::Normal,
                p,
                cx,
                |root, _, _| {
                    root.state.ui.show_discuss_panel = false;
                },
            )
            .h(px(24.))
            .tooltip(|_, cx| {
                cx.new(|_| Tooltip(t("Close Discuss", "Закрыть обсуждение").into()))
                    .into()
            }),
        );
    let body = if let Some(id) = active {
        store.controller(&id);
        conversation(view, store, &store.discuss_threads[&id], p, window, cx).into_any_element()
    } else {
        view.editor = None;
        thread_list(store, p, cx).into_any_element()
    };
    col()
        .id("discuss-panel")
        .w_full()
        .h_full()
        .min_h_0()
        .gap_0()
        .bg(p.bg)
        .text_color(p.text)
        .child(bar.flex_none())
        .child(body)
        .into_any_element()
}

fn thread_list(store: &PRStore, p: Palette, cx: &mut Cx<'_>) -> Stateful<Div> {
    let mut threads: Vec<_> = store.discuss_threads.values().collect();
    threads.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    col()
        .id("discuss-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_3()
        .when(store.discuss_threads.is_empty(), |list| {
            list.child(t(
                "Select lines in the diff, then choose Discuss.",
                "Выделите строки в изменениях и нажмите «Обсудить».",
            ))
            .child(div().text_color(p.muted).child(t(
                "Only Fix it can edit files in the private checkout.",
                "Только команда «Исправить» меняет файлы в отдельной рабочей копии.",
            )))
        })
        .children(threads.into_iter().map(|thread| {
            let title = if thread.messages.is_empty() {
                t("New conversation", "Новое обсуждение").into()
            } else {
                thread.title()
            };
            col()
                .pb_2()
                .border_b_1()
                .border_color(p.border)
                .child(
                    div()
                        .text_sm()
                        .text_color(p.muted)
                        .child(thread.anchor.label()),
                )
                .when(thread.status == DiscussStatus::Outdated, |card| {
                    card.child(
                        div()
                            .text_color(p.danger)
                            .child(t("Outdated anchor", "Привязка устарела")),
                    )
                })
                .child(open_thread(store, thread, compact(&title), p, cx))
                .children(fix_status(store, &thread.id, p))
        }))
}

pub(crate) fn render_inline_block(
    _view: &mut ViewState,
    block: &InlineBlockRef,
    store: &PRStore,
    window: &mut Window,
    cx: &mut Cx<'_>,
) -> AnyElement {
    let p = Palette::for_window(window);
    let Some(thread) = store.discuss_threads.get(&block.id) else {
        return div().into_any_element();
    };
    row()
        .p_1()
        .child(open_thread(
            store,
            thread,
            format!(
                "{} · {}",
                t("Discuss", "Обсуждение"),
                compact(&thread.title())
            ),
            p,
            cx,
        ))
        .when(thread.status == DiscussStatus::Outdated, |row| {
            row.child(
                div()
                    .text_color(p.danger)
                    .child(t("Outdated anchor", "Привязка устарела")),
            )
        })
        .into_any_element()
}

fn open_thread(
    store: &PRStore,
    t: &DiscussThread,
    title: String,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Stateful<Div> {
    let pr = store.pr_ref.clone();
    let id = t.id.clone();
    command(
        format!("discuss-open-{id}"),
        title,
        ButtonKind::Normal,
        p,
        cx,
        move |root, _, _| {
            let Some(store) = current_store(root, &pr) else {
                return;
            };
            let Some(anchor) = store.discuss_threads.get(&id).map(|t| t.anchor.clone()) else {
                return;
            };
            store.active_discuss_id = Some(id.clone());
            store.controller(&id).wants_focus = true;
            store.scroll_to_anchor(&anchor);
            store.scroll_to_block(&id);
            root.ai.close();
            root.state.ui.show_discuss_panel = true;
        },
    )
    .max_w_full()
    .text_ellipsis()
    .overflow_hidden()
}

fn conversation(
    view: &mut ViewState,
    store: &PRStore,
    thread: &DiscussThread,
    p: Palette,
    w: &mut Window,
    cx: &mut Cx<'_>,
) -> Div {
    let id = &thread.id;
    let c = &store.controllers[id];
    let font = CodeTypography::from_settings(&store.services.settings(), w);
    let idle = is_idle(c);
    let can_send = idle && store.detail.is_some() && !c.input.trim().is_empty();
    let editor = prepare_editor(view, store, c, can_send, w, cx);
    let answered = c
        .messages()
        .iter()
        .any(|m| m.role == Role::Assistant && !m.text.trim().is_empty());
    let draft = matches!(&c.draft_state, TaskState::Running(status) if status != "Cancelling…");
    let fixing = store
        .fix_status(id)
        .is_some_and(|request| matches!(request.status, FixStatus::Queued | FixStatus::Running));
    let stale = thread.status == DiscussStatus::Outdated;
    let mut previous_run = None;
    let transcript = col()
        .id("discuss-transcript")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&view.scroll)
        .px_3()
        .py_2()
        .gap_3()
        .when(c.messages().is_empty(), |list| {
            list.child(div().text_color(p.muted).child(t(
                "Ask about the selected lines.",
                "Задайте вопрос о выделенных строках.",
            )))
        })
        .children(c.messages().iter().map(|m| {
            let show_run =
                m.role == Role::Assistant && m.run.is_some() && m.run.as_ref() != previous_run;
            if show_run {
                previous_run = m.run.as_ref();
            }
            let scope = format!("discuss-selection-{}-{id}-{}", store.pr_ref, m.id);
            message(m, show_run, &view.expanded_tools, p, &font, w, cx, scope)
        }))
        .children(
            c.status
                .as_ref()
                .map(|s| div().text_color(p.muted).child(profiles::status_caption(s))),
        )
        .when(c.status.is_none() && c.reducer.is_running(), |list| {
            list.child(
                div()
                    .text_color(p.muted)
                    .child(t("Waiting for response…", "Ожидание ответа…")),
            )
        })
        .children(c.failure.as_ref().map(|err| profiles::failure(err, p, cx)))
        .when(
            idle && thread.session_id.is_some()
                && c.failure
                    .as_ref()
                    .is_some_and(|e| e.action == Action::Discuss),
            |list| {
                list.child(row().child(thread_command(
                    "discuss-new-session",
                    t("Start new session", "Начать новый сеанс"),
                    ButtonKind::Normal,
                    store,
                    thread,
                    p,
                    cx,
                    |store, id| {
                        store.with_controller(id, |c, s| c.start_new_session(s));
                    },
                )))
            },
        )
        .children(
            (!matches!(c.draft_state, TaskState::Running(_)))
                .then(|| notice(&c.draft_state, p, cx))
                .flatten(),
        )
        .children(fix_details(store, thread, c, p, &font, cx));

    let stop = if c.can_stop() {
        Some(thread_command(
            "discuss-stop",
            t("Stop", "Остановить"),
            ButtonKind::Primary,
            store,
            thread,
            p,
            cx,
            |store, id| {
                store.with_controller(id, |c, s| c.stop(s));
            },
        ))
    } else if draft {
        Some(thread_command(
            "discuss-stop-draft",
            t("Stop draft", "Остановить черновик"),
            ButtonKind::Normal,
            store,
            thread,
            p,
            cx,
            |store, id| {
                store.with_controller(id, |c, _| c.cancel_draft());
            },
        ))
    } else {
        None
    };
    let actions = row().gap_1().children(answered.then(|| {
        let draft = thread_command(
            "discuss-draft",
            t("Draft comment", "Черновик комментария"),
            ButtonKind::Normal,
            store,
            thread,
            p,
            cx,
            |store, id| {
                store.with_controller(id, |c, s| c.convert_to_comment(s));
            },
        );
        let fix = thread_command(
            "discuss-fix",
            t("Fix it", "Исправить"),
            ButtonKind::Primary,
            store,
            thread,
            p,
            cx,
            |store, id| {
                store.with_controller(id, |c, s| c.fix_it(s));
            },
        );
        row()
            .gap_1()
            .child(if idle {
                draft
            } else {
                disabled("Draft comment", i18n::action(Action::DraftComment), p)
            })
            .child(if idle && !fixing && !stale {
                fix
            } else {
                disabled("Fix it", i18n::action(Action::Fix), p)
            })
    }));
    let send = if can_send {
        thread_command(
            "discuss-send",
            t("Send", "Отправить"),
            ButtonKind::Primary,
            store,
            thread,
            p,
            cx,
            send,
        )
    } else {
        disabled("Send", t("Send", "Отправить"), p)
    };
    let profile = c
        .transfer
        .is_none()
        .then(|| profile_toggle(view.profile_open, p, cx));
    let profile_popup = c
        .transfer
        .is_none()
        .then_some(view.profile_open)
        .flatten()
        .map(|action| profile_popup(&mut view.profile_choices, store, thread, action, p, w, cx));
    col()
        .flex_1()
        .min_h_0()
        .gap_0()
        .child(anchor(store, thread, idle, p, &font, w, cx))
        .child(transcript)
        .child(
            col()
                .id("discuss-footer")
                .relative()
                .flex_none()
                .p_2()
                .gap_1()
                .border_t_1()
                .border_color(p.border)
                .children(transfer(store, thread, c, p, w, cx))
                .children(match &c.draft_state {
                    TaskState::Running(_) => notice(&c.draft_state, p, cx),
                    _ => None,
                })
                .child(actions)
                .child(editor)
                .child(
                    row()
                        .gap_1()
                        .justify_between()
                        .child(row().gap_1().children(profile).child(
                            div().text_xs().text_color(p.muted).child(
                                if cfg!(target_os = "macos") {
                                    t("⌘↵ send", "⌘↵ отправить")
                                } else {
                                    t("Ctrl Enter to send", "Ctrl Enter — отправить")
                                },
                            ),
                        ))
                        .child(row().gap_1().children(stop).child(send)),
                )
                .children(profile_popup),
        )
}

fn disabled(id: &'static str, label: &'static str, p: Palette) -> Stateful<Div> {
    button(
        (ElementId::from("discuss-disabled"), id),
        label,
        ButtonKind::Normal,
        p,
    )
    .tab_index(-1)
    .opacity(0.55)
    .cursor_default()
}

fn profile_toggle(open: Option<Action>, p: Palette, cx: &mut Cx<'_>) -> Stateful<Div> {
    command(
        "discuss-profile-discuss",
        if open.is_some() {
            t("Profiles ▴", "Профили ▴")
        } else {
            t("Profiles ▾", "Профили ▾")
        },
        if open.is_some() {
            ButtonKind::Selected
        } else {
            ButtonKind::Normal
        },
        p,
        cx,
        |root, _, _| {
            root.discuss.profile_choices.close();
            root.discuss.profile_open = root
                .discuss
                .profile_open
                .is_none()
                .then_some(Action::Discuss);
        },
    )
}

fn profile_popup(
    choices: &mut ChoiceView,
    store: &PRStore,
    thread: &DiscussThread,
    selected: Action,
    p: Palette,
    w: &Window,
    cx: &mut Cx<'_>,
) -> Stateful<Div> {
    // The footer paints this last. A deferred parent cannot contain a deferred select menu.
    col()
        .id("discuss-profile-popup")
        .absolute()
        .left_2()
        .right_2()
        .bottom(relative(1.))
        .max_h((w.viewport_size().height * 0.4).min(px(240.)))
        .occlude()
        .p_2()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(p.border)
        .bg(p.bg)
        .shadow_md()
        .child(
            row().gap_1().children(
                [
                    (
                        Action::Discuss,
                        i18n::action(Action::Discuss),
                        "discuss-profile-select-discuss",
                    ),
                    (
                        Action::DraftComment,
                        t("Draft comment", "Черновик комментария"),
                        "discuss-profile-draft",
                    ),
                    (Action::Fix, t("Fix it", "Исправить"), "discuss-profile-fix"),
                ]
                .map(|(action, label, id)| {
                    command(
                        id,
                        label,
                        if action == selected {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Normal
                        },
                        p,
                        cx,
                        move |root, _, _| {
                            root.discuss.profile_choices.close();
                            root.discuss.profile_open = Some(action);
                        },
                    )
                }),
            ),
        )
        .child(
            col()
                .id("discuss-profile-scroll")
                .min_h_0()
                .overflow_y_scroll()
                .child(profiles::render(
                    Target {
                        pr: store.pr_ref.clone(),
                        thread: Some(thread.id.clone()),
                        action: selected,
                    },
                    store,
                    choices,
                    p,
                    cx,
                )),
        )
}

fn anchor(
    store: &PRStore,
    thread: &DiscussThread,
    idle: bool,
    p: Palette,
    font: &CodeTypography,
    w: &Window,
    cx: &mut Cx<'_>,
) -> Div {
    let height = w.viewport_size().height;
    let limit = if height >= px(720.) {
        6
    } else if height >= px(540.) {
        2
    } else {
        0
    };
    let lines = (limit > 0).then(|| {
        // Bound display work without narrowing the actual navigation anchor.
        let excerpt = CodeAnchor {
            end_line: thread
                .anchor
                .end_line
                .min(thread.anchor.start_line.saturating_add(limit - 1)),
            ..thread.anchor.clone()
        };
        (
            store.lines_for(&excerpt),
            excerpt.end_line < thread.anchor.end_line,
        )
    });
    let (pr, id) = (store.pr_ref.clone(), thread.id.clone());
    let label = thread.anchor.label();
    let (file, range) = label.rsplit_once(' ').unwrap_or((&label, ""));
    let link = quiet(
        command(
            "discuss-anchor",
            "",
            ButtonKind::Normal,
            p,
            cx,
            move |root, _, _| {
                if root.state.ui.show_discuss_panel {
                    if let Some(store) =
                        current_store(root, &pr).filter(|store| is_active(store, &id))
                    {
                        let anchor = store.discuss_threads[&id].anchor.clone();
                        store.scroll_to_anchor(&anchor);
                        if root.discuss.replaces_diff {
                            root.state.ui.show_discuss_panel = false;
                        }
                    }
                }
            },
        ),
        p,
    )
    .flex_shrink(1.)
    .min_w_0()
    .gap_1()
    .text_color(p.accent)
    .font(font.font.clone())
    .text_size(px(12.))
    .child(div().truncate().child(file.to_owned()))
    .child(div().flex_none().child(range.to_owned()))
    .tooltip(|_, cx| {
        cx.new(|_| {
            Tooltip(
                t(
                    "Show these lines in the diff",
                    "Показать эти строки в изменениях",
                )
                .into(),
            )
        })
        .into()
    });
    col()
        .flex_none()
        .p_2()
        .gap_1()
        .border_b_1()
        .border_color(p.border)
        .when(thread.status == DiscussStatus::Outdated, |card| {
            card.child(
                div()
                    .text_xs()
                    .text_color(p.danger)
                    .child(t("Outdated anchor", "Привязка устарела")),
            )
        })
        .child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_1()
                .child(link)
                .when(idle, |row| {
                    row.child(
                        quiet(
                            thread_command(
                                "discuss-delete",
                                t("Delete", "Удалить"),
                                ButtonKind::Normal,
                                store,
                                thread,
                                p,
                                cx,
                                |store, id| store.delete_discuss(id),
                            ),
                            p,
                        )
                        .tooltip(|_, cx| {
                            cx.new(|_| {
                                Tooltip(t("Delete conversation", "Удалить обсуждение").into())
                            })
                            .into()
                        }),
                    )
                }),
        )
        .when_some(
            lines.filter(|(lines, _)| !lines.is_empty()),
            |card, (lines, more)| card.child(code_excerpt(lines, more, font.font.clone(), p)),
        )
}

fn code_excerpt(mut lines: Vec<String>, more: bool, font: Font, p: Palette) -> Div {
    if more {
        lines.push("…".into());
    }
    let height = px(14.);
    let total_height = height * lines.len() as f32;
    div()
        .debug_selector(|| "discuss-code-excerpt".into())
        .px_2()
        .py_1()
        .bg(p.panel)
        .rounded_sm()
        .overflow_hidden()
        .child(
            canvas(
                // GPUI measures text before assigning its final width. Fit the excerpt after layout.
                move |bounds, window, cx| {
                    lines
                        .iter()
                        .map(|line| {
                            shape_excerpt_line(line, bounds.size.width, &font, p.muted, window, cx)
                        })
                        .collect::<Vec<_>>()
                },
                move |bounds, lines, window, cx| {
                    for (i, line) in lines.into_iter().enumerate() {
                        let origin = bounds.origin + point(px(0.), height * i as f32);
                        let _ = line.paint(origin, height, TextAlign::Left, None, window, cx);
                    }
                },
            )
            .w_full()
            .h(total_height),
        )
}

fn shape_excerpt_line(
    source: &str,
    width: Pixels,
    font: &Font,
    color: Rgba,
    window: &Window,
    cx: &App,
) -> ShapedLine {
    let text: SharedString = DisplayLine::new(source).text.into();
    let size = px(11.);
    let runs = [TextRun {
        len: text.len(),
        font: font.clone(),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }];
    let shaped = window
        .text_system()
        .shape_line(text.clone(), size, &runs, None);
    if shaped.width <= width {
        return shaped;
    }
    let (text, runs) = cx
        .text_system()
        .line_wrapper(font.clone(), size)
        .truncate_line(text, width, "…", &runs, TruncateFrom::End);
    window.text_system().shape_line(text, size, &runs, None)
}

fn quiet(control: Stateful<Div>, p: Palette) -> Stateful<Div> {
    control
        .h(px(22.))
        .px_2()
        .bg(transparent_black())
        .border_color(transparent_black())
        .text_xs()
        .text_color(p.muted)
}

fn prepare_editor(
    view: &mut ViewState,
    store: &PRStore,
    c: &DiscussController,
    can_send: bool,
    w: &mut Window,
    cx: &mut Cx<'_>,
) -> Entity<TextEditor> {
    let id = &c.thread_id;
    let pr = &store.pr_ref;
    let changed = !view
        .editor
        .as_ref()
        .is_some_and(|editor| editor.thread == *id && editor.pr == *pr);
    if changed {
        view.profile_open = None;
        view.profile_choices.close();
        view.expanded_tools.clear();
        view.scroll = ScrollHandle::new();
        let input =
            cx.new(|cx| TextEditor::new(c.input.clone(), cx).with_prompt(reply_placeholder(), 2));
        let thread = id.clone();
        let target = pr.clone();
        let events = cx.subscribe_in(&input, w, move |root, input, event, _, cx| {
            if !root.state.ui.show_discuss_panel {
                return;
            }
            let Some(store) = current_store(root, &target).filter(|s| is_active(s, &thread)) else {
                return;
            };
            match event {
                TextEditorEvent::Changed => {
                    store.controller(&thread).input = input.read(cx).value().to_owned();
                    store.persist();
                }
                TextEditorEvent::Submit => send(store, &thread),
            }
            cx.notify();
        });
        view.editor = Some(Editor {
            input,
            pr: pr.clone(),
            thread: id.clone(),
            _events: events,
        });
    }
    let input = view.editor.as_ref().unwrap().input.clone();
    input.update(cx, |input, cx| {
        if input.value() != c.input {
            input.set_value(c.input.clone(), cx);
        }
        input.set_placeholder(reply_placeholder(), cx);
        input.set_submit_enabled(can_send, cx);
    });
    if changed || c.wants_focus {
        let input = input.clone();
        let (pr, id) = (pr.clone(), id.clone());
        cx.defer_in(w, move |root, window, cx| {
            if !root.state.ui.show_discuss_panel {
                return;
            }
            if let Some(store) = current_store(root, &pr).filter(|s| is_active(s, &id)) {
                store.controller(&id).wants_focus = false;
                window.focus(&input.focus_handle(cx), cx);
            }
        });
    }
    if view.scroll.max_offset().y + view.scroll.offset().y <= px(24.) {
        view.scroll.scroll_to_bottom();
    }
    input
}

fn reply_placeholder() -> &'static str {
    t("Reply…", "Ответить…")
}

fn message(
    m: &DiscussMessage,
    show_run: bool,
    expanded: &HashSet<String>,
    p: Palette,
    font: &CodeTypography,
    w: &Window,
    cx: &mut Cx<'_>,
    scope: String,
) -> Div {
    if m.role == Role::Tool {
        let open = expanded.contains(&m.id);
        let id = m.id.clone();
        let state = if m.tool_failed {
            t("Failed", "Ошибка")
        } else if m.tool_result.is_none() {
            t("Running", "Выполняется")
        } else {
            ""
        };
        return col()
            .gap_1()
            .pl_2()
            .child(
                quiet(
                    command(
                        format!("discuss-tool-{id}"),
                        "",
                        ButtonKind::Normal,
                        p,
                        cx,
                        move |root, _, _| {
                            if !root.discuss.expanded_tools.remove(&id) {
                                root.discuss.expanded_tools.insert(id.clone());
                            }
                        },
                    ),
                    p,
                )
                .w_full()
                .min_w_0()
                .gap_1()
                .font(font.font.clone())
                .child(if open { "▾" } else { "›" })
                .child(div().truncate().child(compact(&m.tool_summary())))
                .when(!state.is_empty(), |row| {
                    row.child(
                        div()
                            .ml_auto()
                            .flex_none()
                            .text_color(if m.tool_failed { p.danger } else { p.muted })
                            .child(state),
                    )
                }),
            )
            .when(open, |card| {
                let contents = [m.tool_input.as_deref(), m.tool_result.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n\n");
                card.child(
                    div()
                        .id((
                            ElementId::from("discuss-tool-details"),
                            SharedString::from(m.id.clone()),
                        ))
                        .debug_selector(|| "discuss-tool-details".into())
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .p_2()
                        .bg(p.panel)
                        .font(font.font.clone())
                        .text_size(font.size)
                        .line_height(font.row_height)
                        .child(contents.clone()),
                )
                .child(row().child(copy(
                    format!("discuss-copy-tool-{}", m.id),
                    t("Copy tool details", "Копировать сведения об инструменте"),
                    contents,
                    p,
                    cx,
                )))
            });
    }
    let caption = match m.role {
        Role::Error => Some((t("Error", "Ошибка").into(), p.danger)),
        Role::System => Some((t("Session", "Сеанс").into(), p.muted)),
        Role::Assistant if show_run => m
            .run
            .as_ref()
            .map(|run| (profiles::run_caption(run), p.muted)),
        _ => None,
    };
    let user = m.role == Role::User;
    let content = col()
        .gap_0()
        .when(user, |card| {
            card.max_w(relative(0.9))
                .px_2()
                .py_1()
                .rounded_lg()
                .bg(p.selected)
        })
        .children(caption.map(|(label, color)| div().text_xs().text_color(color).child(label)))
        .child(markdown::render_selectable(
            if m.role == Role::System && m.text == "Stopped." {
                t("Stopped.", "Остановлено.")
            } else {
                &m.text
            },
            p,
            font,
            w,
            scope,
        ))
        .when(!m.text.is_empty(), |card| {
            card.child(div().flex().justify_end().child(quiet(
                copy(
                    format!("discuss-copy-{}", m.id),
                    t("Copy", "Копировать"),
                    m.text.clone(),
                    p,
                    cx,
                ),
                p,
            )))
        });
    col().when(user, |outer| outer.items_end()).child(content)
}

fn transfer(
    store: &PRStore,
    thread: &DiscussThread,
    c: &DiscussController,
    p: Palette,
    w: &Window,
    cx: &mut Cx<'_>,
) -> Option<Div> {
    let transfer = c.transfer.as_ref()?;
    Some(
        col()
            .p_2()
            .border_1()
            .border_color(p.border)
            .rounded_md()
            .child({
                let provider = transfer.run.profile.provider.label();
                if i18n::is_russian() {
                    format!("Отправить историю обсуждения провайдеру {provider}?")
                } else {
                    format!("Send this conversation transcript to {provider}?")
                }
            })
            .child(
                col()
                    .id("discuss-transfer-preview")
                    .max_h((w.viewport_size().height * 0.12).min(px(100.)))
                    .overflow_y_scroll()
                    .bg(p.panel)
                    .p_2()
                    .child(transfer.transcript.clone()),
            )
            .child(
                row().children(
                    [
                        (
                            "discuss-transfer-send",
                            t("Send transcript", "Отправить историю"),
                            Some(true),
                        ),
                        (
                            "discuss-transfer-without",
                            t("Start without transcript", "Начать без истории"),
                            Some(false),
                        ),
                        ("discuss-transfer-cancel", t("Cancel", "Отмена"), None),
                    ]
                    .into_iter()
                    .filter(|(_, _, include)| {
                        *include != Some(false) || transfer.run.action == Action::Discuss
                    })
                    .map(|(cmd, label, include)| {
                        let expected = transfer.run.clone();
                        thread_command(
                            cmd,
                            label,
                            ButtonKind::Normal,
                            store,
                            thread,
                            p,
                            cx,
                            move |store, id| {
                                store.with_controller(id, |c, s| {
                                    if c.transfer
                                        .as_ref()
                                        .is_some_and(|pending| pending.run == expected)
                                    {
                                        c.confirm_transfer(s, include);
                                    }
                                });
                                store.persist();
                            },
                        )
                    }),
                ),
            ),
    )
}

fn fix_status(store: &PRStore, id: &str, p: Palette) -> Option<Div> {
    let request = store.fix_status(id)?;
    let status = match request.status {
        FixStatus::Queued => t("Fix queued", "Исправление в очереди"),
        FixStatus::Running => t("Fix running", "Выполняется исправление"),
        FixStatus::Committed => t(
            "Fix committed locally",
            "Исправление сохранено в локальном коммите",
        ),
        FixStatus::Failed => t("Fix failed", "Не удалось исправить"),
        FixStatus::Cancelled => t("Fix cancelled", "Исправление отменено"),
    };
    Some(
        col()
            .text_color(p.muted)
            .child(status)
            .children(request.error.clone()),
    )
}

fn fix_details(
    store: &PRStore,
    thread: &DiscussThread,
    c: &DiscussController,
    p: Palette,
    font: &CodeTypography,
    cx: &mut Cx<'_>,
) -> Option<Div> {
    let status = fix_status(store, &thread.id, p)?;
    Some(
        col()
            .child(status)
            .children(thread.fix_commits.iter().map(|sha| {
                let subject = store
                    .local_commits
                    .iter()
                    .find(|commit| &commit.sha == sha)
                    .map_or_else(String::new, |commit| format!(" {}", commit.subject));
                div()
                    .font(font.font.clone())
                    .text_size(font.size)
                    .line_height(font.row_height)
                    .child(format!(
                        "{}{subject}",
                        sha.chars().take(7).collect::<String>()
                    ))
            }))
            .children(c.fix_preview.as_ref().map(|preview| {
                col()
                    .child(t(
                        "Uncommitted Fix it changes",
                        "Изменения после исправления без коммита",
                    ))
                    .child(
                        div()
                            .font(font.font.clone())
                            .text_size(font.size)
                            .line_height(font.row_height)
                            .child(preview.clone()),
                    )
                    .child(row().child(copy(
                        "discuss-copy-fix-preview",
                        t("Copy changes", "Копировать изменения"),
                        preview.clone(),
                        p,
                        cx,
                    )))
            })),
    )
}

fn is_idle(c: &DiscussController) -> bool {
    !c.is_running() && !c.draft_state.is_running() && c.transfer.is_none()
}

fn is_active(store: &PRStore, id: &str) -> bool {
    store.active_discuss_id.as_deref() == Some(id) && store.discuss_threads.contains_key(id)
}

fn send(store: &mut PRStore, id: &str) {
    if store.detail.is_none() {
        return;
    }
    store.with_controller(id, |c, store| {
        if !is_idle(c) || c.input.trim().is_empty() {
            return;
        }
        let input = std::mem::take(&mut c.input);
        c.send(store, &input);
    });
    store.persist();
}

fn thread_command(
    id: &'static str,
    label: &'static str,
    kind: ButtonKind,
    store: &PRStore,
    t: &DiscussThread,
    p: Palette,
    cx: &mut Cx<'_>,
    run: impl Fn(&mut PRStore, &str) + 'static,
) -> Stateful<Div> {
    let (pr, thread) = (store.pr_ref.clone(), t.id.clone());
    command(id, label, kind, p, cx, move |root, _, _| {
        if !root.state.ui.show_discuss_panel {
            return;
        }
        if let Some(store) = current_store(root, &pr).filter(|store| is_active(store, &thread)) {
            run(store, &thread);
        }
    })
}

fn compact(text: &str) -> String {
    let mut chars = text.chars();
    let mut title: String = chars.by_ref().take(75).collect();
    if chars.next().is_some() {
        title.push('…');
    }
    title
}
