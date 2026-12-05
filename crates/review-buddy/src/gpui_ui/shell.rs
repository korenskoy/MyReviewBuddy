use std::{sync::mpsc::Receiver, time::Duration};

use gpui::{prelude::*, *};
use review_buddy_core::PRRef;

use crate::{app::AppState, pr_store::LoadState, rt::Job};

use super::controls::{button, ButtonKind, Palette, TextInput, TextInputEvent};

actions!(
    rb_shell,
    [
        OpenPullRequest,
        ShowSettings,
        CloseWindow,
        Quit,
        NextFocus,
        PreviousFocus,
        Dismiss
    ]
);

const COMPACT_WIDTH: Pixels = px(720.);
const PR_HINT: &str = "Enter a GitHub pull request URL or owner/repo#number.";

pub(crate) struct ReviewBuddyWindow {
    pub(crate) state: AppState,
    jobs: Receiver<Job>,
    focus: FocusHandle,
    open_input: Entity<TextInput>,
    open_error: Option<&'static str>,
    compact_inbox: bool,
    close_error: Option<String>,
    stopped: bool,
    _tasks: [Task<()>; 2],
    _subscriptions: [Subscription; 3],
}

impl ReviewBuddyWindow {
    pub(super) fn new(
        mut state: AppState,
        jobs: Receiver<Job>,
        wakeups: async_channel::Receiver<()>,
        invalid_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let open_input = cx.new(|cx| TextInput::new("", "owner/repo#number", cx));
        let open_events =
            cx.subscribe_in(
                &open_input,
                window,
                |view, _, event, window, cx| match event {
                    TextInputEvent::Changed => {
                        if view.open_error.take().is_some() {
                            cx.notify();
                        }
                    }
                    TextInputEvent::Submit => view.submit_open(window, cx),
                },
            );
        let activation = cx.observe_window_activation(window, |view, window, _| {
            if window.is_window_active() {
                view.state.refresh_inbox_if_stale();
                if let Some(pr) = view.state.current_pr_mut().filter(|pr| pr.detail.is_some()) {
                    pr.check_for_updates(false);
                }
            }
        });
        let quit = cx.on_app_quit(|view, _| {
            if let Err(error) = view.save_before_close() {
                eprintln!("Could not save Review Buddy state: {error}");
            }
            view.stop();
            async {}
        });

        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            view.update(cx, |view, cx| view.may_close(cx))
                .unwrap_or(true)
        });

        let queue = cx.spawn(async move |entity, cx| {
            while wakeups.recv().await.is_ok() {
                if entity
                    .update(cx, |view, cx| {
                        view.drain_jobs();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let executor = cx.background_executor().clone();
        let timers = cx.spawn(async move |entity, cx| loop {
            executor.timer(Duration::from_secs(60)).await;
            if entity.update(cx, |view, _| view.state.tick()).is_err() {
                break;
            }
        });

        let focus = cx.focus_handle();
        if invalid_open {
            state.ui.show_open_url = true;
            window.focus(&open_input.focus_handle(cx));
        } else {
            window.focus(&focus);
        }
        Self {
            state,
            jobs,
            focus,
            open_input,
            open_error: invalid_open.then_some(PR_HINT),
            compact_inbox: false,
            close_error: None,
            stopped: false,
            _tasks: [queue, timers],
            _subscriptions: [open_events, activation, quit],
        }
    }

    fn drain_jobs(&mut self) {
        let previous = self.state.current.clone();
        while let Ok(job) = self.jobs.try_recv() {
            job(&mut self.state);
        }
        if self.state.current != previous {
            self.compact_inbox = false;
        }
        self.state.trim_pr_cache();
    }

    fn save_before_close(&mut self) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.drain_jobs();
        for pr in self.state.prs.values() {
            pr.persist();
        }
        self.state.services.store.flush();
        if let Some(error) = self.state.services.store.write_error() {
            return Err(error);
        }
        self.state
            .services
            .flush_settings()
            .map_err(|error| error.to_string())
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.state.spawner.close();
        for pr in self.state.prs.values() {
            pr.spawner.close();
            for cancel in pr.ai_cancellations.values() {
                cancel.cancel();
            }
            for controller in pr.controllers.values() {
                controller.shutdown();
            }
        }
    }

    fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        match self.save_before_close() {
            Ok(()) => {
                self.stop();
                true
            }
            Err(error) => {
                self.close_error = Some(error);
                cx.notify();
                false
            }
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(cx) {
            window.remove_window();
        }
    }

    fn open_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.ui.show_settings = false;
        self.state.ui.show_open_url = true;
        window.focus(&self.open_input.focus_handle(cx));
        cx.notify();
    }

    fn submit_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pr) = PRRef::parse(self.open_input.read(cx).value()) {
            self.open(pr, window, cx);
            self.open_input
                .update(cx, |input, cx| input.set_value("", cx));
        } else {
            self.open_error = Some(PR_HINT);
            window.focus(&self.open_input.focus_handle(cx));
            cx.notify();
        }
    }

    fn open(&mut self, pr: PRRef, window: &mut Window, cx: &mut Context<Self>) {
        self.state.open(pr);
        self.compact_inbox = false;
        self.dismiss(window, cx);
    }

    fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.ui.show_open_url = false;
        self.state.ui.show_settings = true;
        window.focus(&self.focus);
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.ui.show_settings = false;
        self.state.ui.show_open_url = false;
        self.open_error = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn toolbar(&self, compact: bool, palette: Palette, cx: &mut Context<Self>) -> Div {
        let inbox_open = !self.state.ui.show_settings
            && if compact {
                self.compact_inbox
            } else {
                self.state.ui.show_sidebar
            };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .child(
                button(
                    "inbox",
                    "Inbox",
                    if inbox_open {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Normal
                    },
                    palette,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    if compact {
                        view.compact_inbox = !inbox_open;
                    } else {
                        view.state.ui.show_sidebar = !inbox_open;
                    }
                    view.state.ui.show_settings = false;
                    cx.notify();
                })),
            )
            .child(
                button("open-pr", "Open PR…", ButtonKind::Normal, palette)
                    .on_click(cx.listener(|view, _, window, cx| view.open_prompt(window, cx))),
            )
            .child(div().flex_1())
            .child(
                button(
                    "settings",
                    "Settings",
                    if self.state.ui.show_settings {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Normal
                    },
                    palette,
                )
                .on_click(cx.listener(|view, _, window, cx| view.settings(window, cx))),
            )
    }

    fn open_field(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(palette.border)
            .child("Open a pull request")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.open_input.clone()))
                    .child(
                        button("submit-pr", "Open", ButtonKind::Primary, palette).on_click(
                            cx.listener(|view, _, window, cx| view.submit_open(window, cx)),
                        ),
                    )
                    .child(
                        button("cancel-open", "Cancel", ButtonKind::Normal, palette)
                            .on_click(cx.listener(|view, _, window, cx| view.dismiss(window, cx))),
                    ),
            )
            .when_some(self.open_error, |node, error| {
                node.child(div().text_color(palette.danger).child(error))
            })
    }

    fn inbox(&self, full: bool, palette: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let sections =
            self.state
                .inbox
                .sections
                .iter()
                .enumerate()
                .map(|(section_index, section)| {
                    let rows = section.items.iter().enumerate().map(|(index, item)| {
                        let pr = item.pr_ref.clone();
                        let selected = self.state.current.as_ref() == Some(&pr);
                        div()
                            .id(("inbox-pr", index))
                            .tab_index(0)
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .py_2()
                            .px_2()
                            .rounded_md()
                            .border_1()
                            .border_color(if selected {
                                palette.border
                            } else {
                                palette.panel
                            })
                            .when(selected, |node| node.bg(palette.selected))
                            .hover(move |style| style.bg(palette.hover))
                            .focus(move |style| style.border_color(palette.accent))
                            .child(div().truncate().child(item.title.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(palette.muted)
                                    .child(pr.to_string()),
                            )
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open(pr.clone(), window, cx)
                            }))
                    });
                    div()
                        .id(("inbox-section", section_index))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .px_2()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(section.title.clone()),
                        )
                        .when(section.is_loading && section.items.is_empty(), |node| {
                            node.child(div().px_2().text_color(palette.muted).child("Loading…"))
                        })
                        .when_some(
                            section.error.as_ref().filter(|_| !section.is_loading),
                            |node, error| {
                                node.child(
                                    div().px_2().text_color(palette.danger).child(error.clone()),
                                )
                            },
                        )
                        .when(
                            section.items.is_empty()
                                && section.error.is_none()
                                && !section.is_loading,
                            |node| {
                                node.child(
                                    div()
                                        .px_2()
                                        .text_color(palette.muted)
                                        .child("No pull requests"),
                                )
                            },
                        )
                        .children(rows)
                });

        div()
            .id("inbox-pane")
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .h_full()
            .bg(palette.panel)
            .when(full, |node| node.w_full())
            .when(!full, |node| {
                node.w(px(254.))
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(palette.border)
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Inbox"))
                    .child(
                        button("refresh-inbox", "Refresh", ButtonKind::Normal, palette).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.state.refresh_inbox();
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .id("inbox-scroll")
                    .flex()
                    .flex_col()
                    .gap_4()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_3()
                    .children(sections),
            )
    }

    fn switch_tab(&mut self, overview: bool, cx: &mut Context<Self>) {
        if let Some(pr) = self.state.current_pr_mut() {
            pr.show_overview = overview;
        }
        cx.notify();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(pr) = self.state.current_pr_mut() {
            if pr.diff.is_some() {
                pr.refresh();
            } else {
                pr.load();
            }
        }
        cx.notify();
    }

    fn pull_request(&mut self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(pr) = self.state.current_pr() else {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_4()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("No pull request open"),
                )
                .child(
                    div()
                        .text_color(palette.muted)
                        .child("Choose a pull request from the inbox or open it by link."),
                )
                .child(
                    button("open-first-pr", "Open PR…", ButtonKind::Primary, palette)
                        .on_click(cx.listener(|view, _, window, cx| view.open_prompt(window, cx))),
                )
                .into_any_element();
        };
        let overview = pr.show_overview;
        let loaded = if overview {
            pr.detail.is_some()
        } else {
            pr.diff.is_some()
        };
        let title = pr
            .detail
            .as_ref()
            .map_or_else(|| pr.pr_ref.to_string(), |detail| detail.title.clone());
        let current = pr.pr_ref.to_string();
        let status = match &pr.load_state {
            LoadState::Idle if !loaded => Some(
                div()
                    .p_3()
                    .text_color(palette.muted)
                    .child("Waiting to load…"),
            ),
            LoadState::Loading(message) => {
                Some(div().p_3().text_color(palette.muted).child(message.clone()))
            }
            LoadState::Failed(error) => Some(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(div().text_color(palette.danger).child(error.clone()))
                    .child(
                        button("retry-pr", "Retry", ButtonKind::Normal, palette)
                            .on_click(cx.listener(|view, _, _, cx| view.retry(cx))),
                    ),
            ),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        div()
                            .truncate()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when(pr.detail.is_some(), |node| {
                        node.child(div().truncate().text_color(palette.muted).child(current))
                    })
                    .child(
                        div().flex().gap_2().children(
                            [
                                ("files-tab", "Files changed", !overview, false),
                                ("overview-tab", "Overview", overview, true),
                            ]
                            .map(|(id, label, active, target)| {
                                button(
                                    id,
                                    label,
                                    if active {
                                        ButtonKind::Selected
                                    } else {
                                        ButtonKind::Normal
                                    },
                                    palette,
                                )
                                .on_click(
                                    cx.listener(move |view, _, _, cx| view.switch_tab(target, cx)),
                                )
                            }),
                        ),
                    ),
            )
            .when_some(pr.banner.clone(), |node, message| {
                node.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_color(palette.danger)
                        .child(message),
                )
            })
            .children(status)
            .when(loaded, |node| {
                node.child(if overview {
                    self.overview(palette)
                } else {
                    self.files(palette, cx)
                })
            })
            .into_any_element()
    }

    // Replace this baseline list with files_changed::render when the diff panel lands.
    fn files(&self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let count = self.state.current_pr().map_or(0, |pr| pr.files().len());
        if count == 0 {
            return div()
                .p_3()
                .text_color(palette.muted)
                .child("No changed files")
                .into_any_element();
        }
        uniform_list(
            "files-baseline",
            count,
            cx.processor(move |view, range: std::ops::Range<usize>, _, _| {
                let Some(pr) = view.state.current_pr() else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| pr.files().get(index))
                    .map(|file| {
                        div()
                            .flex()
                            .items_center()
                            .h(px(32.))
                            .gap_2()
                            .px_3()
                            .border_b_1()
                            .border_color(palette.border)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(file.path().to_string()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(palette.muted)
                                    .child(format!("+{}  −{}", file.additions, file.deletions)),
                            )
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn overview(&self, palette: Palette) -> AnyElement {
        let detail = self.state.current_pr().and_then(|pr| pr.detail.as_ref());
        div()
            .id("overview-baseline")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_3()
            .when_some(detail, |node, detail| {
                node.child(div().text_color(palette.muted).child(format!(
                    "@{}  ·  {} → {}",
                    detail.author, detail.head_ref_name, detail.base_ref_name
                )))
                .child(if detail.body.trim().is_empty() {
                    "No description".to_owned()
                } else {
                    detail.body.clone()
                })
            })
            .when(detail.is_none(), |node| {
                node.child(
                    div()
                        .text_color(palette.muted)
                        .child("No pull request details")
                        .into_any_element(),
                )
            })
            .into_any_element()
    }

    // Replace the placeholder body with settings::render while keeping the shell chrome.
    fn settings_panel(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(
                        button("done-settings", "Done", ButtonKind::Normal, palette)
                            .on_click(cx.listener(|view, _, window, cx| view.dismiss(window, cx))),
                    ),
            )
            .child(
                div()
                    .p_3()
                    .text_color(palette.muted)
                    .child("The Settings panel is not available in this build."),
            )
    }
}

#[path = "verify.rs"]
mod verification;
pub(super) use verification::verify_window;

impl Render for ReviewBuddyWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window);
        let compact = window.viewport_size().width < COMPACT_WIDTH;
        let content = if self.state.ui.show_settings {
            self.settings_panel(palette, cx).into_any_element()
        } else if compact && self.compact_inbox {
            self.inbox(true, palette, cx).into_any_element()
        } else {
            let pr = self.pull_request(palette, cx);
            div()
                .flex()
                .size_full()
                .when(!compact && self.state.ui.show_sidebar, |node| {
                    node.child(self.inbox(false, palette, cx))
                })
                .child(pr)
                .into_any_element()
        };

        div()
            .id("review-buddy")
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .bg(palette.bg)
            .text_color(palette.text)
            .text_size(px(13.))
            .line_height(px(19.))
            .font_family(".AppleSystemUIFont")
            .on_action(
                cx.listener(|view, _: &OpenPullRequest, window, cx| view.open_prompt(window, cx)),
            )
            .on_action(cx.listener(|view, _: &ShowSettings, window, cx| view.settings(window, cx)))
            .on_action(cx.listener(|view, _: &CloseWindow, window, cx| view.close(window, cx)))
            .on_action(cx.listener(|view, _: &Quit, window, cx| view.close(window, cx)))
            .on_action(cx.listener(|view, _: &Dismiss, window, cx| view.dismiss(window, cx)))
            .on_action(|_: &NextFocus, window, _| window.focus_next())
            .on_action(|_: &PreviousFocus, window, _| window.focus_prev())
            .child(self.toolbar(compact, palette, cx))
            .when(self.state.ui.show_open_url, |node| {
                node.child(self.open_field(palette, cx))
            })
            .when_some(self.close_error.clone(), |node, error| {
                node.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .border_b_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .text_color(palette.danger)
                                .child(format!("Could not save before closing. {error}")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    button(
                                        "retry-close",
                                        "Try again",
                                        ButtonKind::Primary,
                                        palette,
                                    )
                                    .on_click(
                                        cx.listener(|view, _, window, cx| view.close(window, cx)),
                                    ),
                                )
                                .child(
                                    button(
                                        "discard-close",
                                        "Close without saving",
                                        ButtonKind::Normal,
                                        palette,
                                    )
                                    .on_click(cx.listener(
                                        |view, _, window, _| {
                                            view.stop();
                                            window.remove_window();
                                        },
                                    )),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(content),
            )
    }
}
