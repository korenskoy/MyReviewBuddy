use std::collections::HashSet;

use gpui::{prelude::*, *};
use review_buddy_core::{
    ai::{
        transcript::{DiscussMessage, Role},
        Action,
    },
    diff::layout::InlineBlockRef,
    DiscussStatus, DiscussThread, FixStatus, PRRef,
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
    controls::{button, ButtonKind, Palette},
    review::markdown,
    settings::font::CodeTypography,
    shell::ReviewBuddyWindow,
    text_editor::{TextEditor, TextEditorEvent},
};

type Cx<'a> = Context<'a, ReviewBuddyWindow>;

#[derive(Default)]
pub(crate) struct ViewState {
    editor: Option<Editor>,
    scroll: ScrollHandle,
    profile_open: Option<Action>,
    expanded_tools: HashSet<String>,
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
        .p_3()
        .border_b_1()
        .border_color(p.border)
        .when(active.is_some(), |bar| {
            bar.child(command(
                "discuss-back",
                "All conversations",
                ButtonKind::Normal,
                p,
                cx,
                {
                    let pr = store.pr_ref.clone();
                    move |root, _, _| {
                        if let Some(store) = current_store(root, &pr) {
                            store.active_discuss_id = None;
                        }
                    }
                },
            ))
        })
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Discuss"),
        )
        .child(command(
            "discuss-close",
            "Close",
            ButtonKind::Normal,
            p,
            cx,
            |root, _, _| {
                root.state.ui.show_discuss_panel = false;
            },
        ));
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
            list.child("Select lines in the diff, then choose Discuss.")
                .child(
                    div()
                        .text_color(p.muted)
                        .child("Only Fix it can edit files in the private checkout."),
                )
        })
        .children(threads.into_iter().map(|thread| {
            let title = if thread.messages.is_empty() {
                "New conversation".into()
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
                    card.child(div().text_color(p.danger).child("Outdated anchor"))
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
            format!("Discuss · {}", compact(&thread.title())),
            p,
            cx,
        ))
        .when(thread.status == DiscussStatus::Outdated, |row| {
            row.child(div().text_color(p.danger).child("Outdated anchor"))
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
            list.child(
                div()
                    .text_color(p.muted)
                    .child("Ask about the selected lines."),
            )
        })
        .children(c.messages().iter().map(|m| {
            let show_run =
                m.role == Role::Assistant && m.run.is_some() && m.run.as_ref() != previous_run;
            if show_run {
                previous_run = m.run.as_ref();
            }
            message(m, show_run, &view.expanded_tools, p, &font, w, cx)
        }))
        .children(
            c.status
                .as_ref()
                .map(|s| div().text_color(p.muted).child(s.clone())),
        )
        .when(c.status.is_none() && c.reducer.is_running(), |list| {
            list.child(div().text_color(p.muted).child("Waiting for response…"))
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
                    "Start new session",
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

    let mut actions = row();
    if c.can_stop() {
        actions = actions.child(thread_command(
            "discuss-stop",
            "Stop",
            ButtonKind::Primary,
            store,
            thread,
            p,
            cx,
            |store, id| {
                store.with_controller(id, |c, s| c.stop(s));
            },
        ));
    } else if draft {
        actions = actions.child(thread_command(
            "discuss-stop-draft",
            "Stop draft",
            ButtonKind::Normal,
            store,
            thread,
            p,
            cx,
            |store, id| {
                store.with_controller(id, |c, _| c.cancel_draft());
            },
        ));
    }
    if idle && answered {
        actions = actions.child(thread_command(
            "discuss-draft",
            "Draft comment",
            ButtonKind::Normal,
            store,
            thread,
            p,
            cx,
            |store, id| {
                store.with_controller(id, |c, s| c.convert_to_comment(s));
            },
        ));
        if !fixing && !stale {
            actions = actions.child(thread_command(
                "discuss-fix",
                "Fix it",
                ButtonKind::Normal,
                store,
                thread,
                p,
                cx,
                |store, id| {
                    store.with_controller(id, |c, s| c.fix_it(s));
                },
            ));
        }
    }
    let show_profiles = c.transfer.is_none();
    let profile = show_profiles
        .then_some(view.profile_open)
        .flatten()
        .map(|action| {
            col()
                .id("discuss-profile-scroll")
                .max_h(px(185.))
                .overflow_y_scroll()
                .child(profiles::render(
                    Target {
                        pr: store.pr_ref.clone(),
                        thread: Some(id.clone()),
                        action,
                    },
                    store,
                    p,
                    cx,
                ))
        });
    let profiles = show_profiles.then(|| {
        row().children(
            [
                (
                    Action::Discuss,
                    "Discuss profile",
                    "discuss-profile-discuss",
                ),
                (
                    Action::DraftComment,
                    "Draft profile",
                    "discuss-profile-draft",
                ),
                (Action::Fix, "Fix profile", "discuss-profile-fix"),
            ]
            .into_iter()
            .map(|(action, label, cmd)| {
                command(
                    cmd,
                    label,
                    if view.profile_open == Some(action) {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Normal
                    },
                    p,
                    cx,
                    move |root, _, _| {
                        root.discuss.profile_open =
                            (root.discuss.profile_open != Some(action)).then_some(action);
                    },
                )
            }),
        )
    });
    let send = if can_send {
        thread_command(
            "discuss-send",
            "Send",
            ButtonKind::Primary,
            store,
            thread,
            p,
            cx,
            send,
        )
    } else {
        button("discuss-send", "Send", ButtonKind::Normal, p)
            .tab_index(-1)
            .opacity(0.55)
            .cursor_default()
    };
    col()
        .flex_1()
        .min_h_0()
        .gap_0()
        .child(anchor(store, thread, idle, p, &font, w, cx))
        .child(transcript)
        .child(
            col()
                .id("discuss-footer")
                .flex_none()
                .max_h(w.viewport_size().height * 0.58)
                .overflow_y_scroll()
                .p_3()
                .gap_2()
                .border_t_1()
                .border_color(p.border)
                .children(transfer(store, thread, c, p, cx))
                .children(match &c.draft_state {
                    TaskState::Running(_) => notice(&c.draft_state, p, cx),
                    _ => None,
                })
                .child(actions)
                .children(profiles)
                .children(profile)
                .child(editor)
                .child(
                    row()
                        .justify_between()
                        .child(div().text_xs().text_color(p.muted).child(
                            if cfg!(target_os = "macos") {
                                "⌘ Enter to send"
                            } else {
                                "Ctrl Enter to send"
                            },
                        ))
                        .child(send),
                ),
        )
}

fn anchor(
    store: &PRStore,
    t: &DiscussThread,
    idle: bool,
    p: Palette,
    font: &CodeTypography,
    w: &Window,
    cx: &mut Cx<'_>,
) -> Div {
    let lines = if w.viewport_size().height >= px(540.) {
        store.lines_for(&t.anchor)
    } else {
        Vec::new()
    };
    col()
        .flex_none()
        .p_3()
        .border_b_1()
        .border_color(p.border)
        .child(
            div()
                .font(font.font.clone())
                .text_size(font.size)
                .line_height(font.row_height)
                .child(t.anchor.label()),
        )
        .when(t.status == DiscussStatus::Outdated, |card| {
            card.child(div().text_color(p.danger).child("Outdated anchor"))
        })
        .child(
            row()
                .child(thread_command(
                    "discuss-anchor",
                    "Show in diff",
                    ButtonKind::Normal,
                    store,
                    t,
                    p,
                    cx,
                    |store, id| {
                        let anchor = store.discuss_threads[id].anchor.clone();
                        store.scroll_to_anchor(&anchor);
                    },
                ))
                .when(idle, |row| {
                    row.child(thread_command(
                        "discuss-delete",
                        "Delete conversation",
                        ButtonKind::Normal,
                        store,
                        t,
                        p,
                        cx,
                        |store, id| store.delete_discuss(id),
                    ))
                }),
        )
        .when(!lines.is_empty(), |card| {
            card.child(
                div()
                    .p_2()
                    .bg(p.panel)
                    .rounded_md()
                    .font(font.font.clone())
                    .text_size(font.size)
                    .line_height(font.row_height)
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .overflow_hidden()
                    .children(lines.iter().take(2).map(|line| div().child(line.clone())))
                    .when(lines.len() > 2, |snippet| snippet.child("…")),
            )
        })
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
        view.expanded_tools.clear();
        view.scroll = ScrollHandle::new();
        let input = cx.new(|cx| TextEditor::new(c.input.clone(), cx));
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
                input.read(cx).focus(window, cx);
            }
        });
    }
    if view.scroll.max_offset().height + view.scroll.offset().y <= px(24.) {
        view.scroll.scroll_to_bottom();
    }
    input
}

fn message(
    m: &DiscussMessage,
    show_run: bool,
    expanded: &HashSet<String>,
    p: Palette,
    font: &CodeTypography,
    w: &Window,
    cx: &mut Cx<'_>,
) -> Div {
    if m.role == Role::Tool {
        let open = expanded.contains(&m.id);
        let id = m.id.clone();
        let state = if m.tool_failed {
            "Failed"
        } else if m.tool_result.is_none() {
            "Running"
        } else {
            ""
        };
        return col()
            .child(
                row()
                    .child(command(
                        format!("discuss-tool-{id}"),
                        compact(&m.tool_summary()),
                        if open {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Normal
                        },
                        p,
                        cx,
                        move |root, _, _| {
                            if !root.discuss.expanded_tools.remove(&id) {
                                root.discuss.expanded_tools.insert(id.clone());
                            }
                        },
                    ))
                    .child(div().text_color(p.muted).child(state)),
            )
            .when(open, |card| {
                let contents = [m.tool_input.as_deref(), m.tool_result.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n\n");
                card.child(
                    div()
                        .p_2()
                        .bg(p.panel)
                        .font(font.font.clone())
                        .text_size(font.size)
                        .line_height(font.row_height)
                        .child(contents.clone()),
                )
                .child(row().child(copy(
                    format!("discuss-copy-tool-{}", m.id),
                    "Copy tool details",
                    contents,
                    p,
                    cx,
                )))
            });
    }
    let author = match m.role {
        Role::User => "You",
        Role::Assistant => "Assistant",
        Role::Error => "Error",
        Role::System => "Session",
        Role::Tool => unreachable!(),
    };
    col()
        .p_2()
        .rounded_md()
        .bg(if m.role == Role::User { p.panel } else { p.bg })
        .child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .text_color(if m.role == Role::Error {
                            p.danger
                        } else {
                            p.muted
                        })
                        .child(author),
                )
                .when(!m.text.is_empty(), |bar| {
                    bar.child(copy(
                        format!("discuss-copy-{}", m.id),
                        "Copy",
                        m.text.clone(),
                        p,
                        cx,
                    ))
                }),
        )
        .children(
            show_run
                .then(|| m.run.as_ref())
                .flatten()
                .map(|run| div().text_sm().text_color(p.muted).child(run.label())),
        )
        .child(markdown::render(&m.text, p, font, w))
}

fn transfer(
    store: &PRStore,
    t: &DiscussThread,
    c: &DiscussController,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Option<Div> {
    let transfer = c.transfer.as_ref()?;
    Some(
        col()
            .p_2()
            .border_1()
            .border_color(p.border)
            .rounded_md()
            .child(format!(
                "Send this conversation transcript to {}?",
                transfer.run.profile.provider.label()
            ))
            .child(
                col()
                    .id("discuss-transfer-preview")
                    .max_h(px(100.))
                    .overflow_y_scroll()
                    .bg(p.panel)
                    .p_2()
                    .child(transfer.transcript.clone()),
            )
            .child(
                row().children(
                    [
                        ("discuss-transfer-send", "Send transcript", Some(true)),
                        (
                            "discuss-transfer-without",
                            "Start without transcript",
                            Some(false),
                        ),
                        ("discuss-transfer-cancel", "Cancel", None),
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
                            t,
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
        FixStatus::Queued => "Fix queued",
        FixStatus::Running => "Fix running",
        FixStatus::Committed => "Fix committed locally",
        FixStatus::Failed => "Fix failed",
        FixStatus::Cancelled => "Fix cancelled",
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
    t: &DiscussThread,
    c: &DiscussController,
    p: Palette,
    font: &CodeTypography,
    cx: &mut Cx<'_>,
) -> Option<Div> {
    let status = fix_status(store, &t.id, p)?;
    Some(
        col()
            .child(status)
            .children(t.fix_commits.iter().map(|sha| {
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
                    .child("Uncommitted Fix it changes")
                    .child(
                        div()
                            .font(font.font.clone())
                            .text_size(font.size)
                            .line_height(font.row_height)
                            .child(preview.clone()),
                    )
                    .child(row().child(copy(
                        "discuss-copy-fix-preview",
                        "Copy changes",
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
