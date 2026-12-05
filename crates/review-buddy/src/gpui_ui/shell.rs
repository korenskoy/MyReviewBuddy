use std::{sync::mpsc::Receiver, time::Duration};

use gpui::{prelude::*, *};
use review_buddy_core::{ai::Action as AiAction, review::keybindings::ReviewAction, PRRef};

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
        Dismiss,
        RefreshPullRequest,
        SubmitReview,
        ToggleInbox,
        ToggleDiscuss
    ]
);

const COMPACT_WIDTH: Pixels = px(720.);
const PR_HINT: &str = "Enter a GitHub pull request URL or owner/repo#number.";

pub(crate) struct ReviewBuddyWindow {
    pub(crate) state: AppState,
    pub(crate) files: super::files_changed::FilesChangedView,
    pub(crate) settings: super::settings::SettingsView,
    pub(crate) review: super::review::ViewState,
    pub(crate) discuss: super::discuss::ViewState,
    pub(crate) ai: super::ai::ViewState,
    pub(crate) overview: super::overview::ViewState,
    pub(crate) push: super::push::ViewState,
    pub(crate) commands: super::commands::CommandsView,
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
            files: Default::default(),
            settings: Default::default(),
            review: Default::default(),
            discuss: Default::default(),
            ai: Default::default(),
            overview: Default::default(),
            push: Default::default(),
            commands: Default::default(),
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
            self.ai.close();
            self.state.ui.show_submit_review = false;
            self.state.ui.show_push_sheet = false;
            self.state.ui.show_discuss_panel = false;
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
        self.state.ui.show_discuss_panel = false;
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
        if super::commands::dismiss(self, window, cx)
            || super::push::dismiss(&mut self.push, &mut self.state, window)
            || super::overview::dismiss(&mut self.overview)
        {
            cx.notify();
            return;
        }
        let closing = self.state.ui.show_settings
            || self.state.ui.show_open_url
            || self.state.ui.show_submit_review
            || self.ai.selected().is_some();
        if !closing {
            if let Some(pr) = self.state.current_pr_mut() {
                pr.clear_selection();
            }
        }
        self.state.ui.show_settings = false;
        self.state.ui.show_open_url = false;
        self.state.ui.show_submit_review = false;
        self.ai.close();
        self.open_error = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn compact_inbox_layout(&self, width: Pixels) -> bool {
        width < COMPACT_WIDTH || (self.state.ui.show_discuss_panel && width < px(1380.))
    }

    fn toggle_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.compact_inbox_layout(window.viewport_size().width) {
            self.compact_inbox = !self.compact_inbox || self.state.ui.show_settings;
        } else {
            self.state.ui.show_sidebar = !self.state.ui.show_sidebar || self.state.ui.show_settings;
        }
        self.state.ui.show_settings = false;
        window.focus(&self.focus);
        cx.notify();
    }

    fn supports_review_command(&self, action: ReviewAction) -> bool {
        use ReviewAction::*;
        if matches!(action, OpenByUrl | ToggleSidebar) {
            return true;
        }
        let Some(pr) = self.state.current_pr() else {
            return false;
        };
        let has_diff = pr.diff.is_some()
            && pr
                .layout
                .as_ref()
                .is_some_and(|layout| layout.row_count() > 0);
        match action {
            Refresh => true,
            Submit | Summarize | PreReview | ToggleDiscussPanel => pr.detail.is_some(),
            PushFixes => !pr.local_commits.is_empty(),
            Comment | Discuss => {
                !pr.is_empty_text_selection()
                    && pr.selection.as_ref().is_some_and(|s| {
                        super::files_changed::visible_file(self, &s.path).is_some()
                            && !pr.options.collapsed.contains(&s.file)
                    })
            }
            ToggleViewed | CollapseFile => pr.files().get(pr.current_file).is_some_and(|file| {
                super::files_changed::visible_file(self, file.path()).is_some()
            }),
            NextThread | PreviousThread | Reply => {
                has_diff
                    && pr
                        .threads
                        .values()
                        .any(|t| super::files_changed::visible_file(self, &t.path).is_some())
            }
            NextFile | PreviousFile | NextHunk | PreviousHunk | ToggleSplit => has_diff,
            OpenByUrl | ToggleSidebar | Cancel | CommandPalette | ExpandAllThreads => false,
        }
    }

    fn dispatch_review_command(
        &mut self,
        action: ReviewAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.supports_review_command(action) {
            return;
        }
        use ReviewAction::*;
        match action {
            OpenByUrl => self.open_prompt(window, cx),
            ToggleSidebar => self.toggle_inbox(window, cx),
            ToggleDiscussPanel => {
                self.state.ui.show_settings = false;
                self.toggle_discuss(window, cx);
            }
            Refresh => self.state.reload_current(),
            Submit | PushFixes => {
                self.state.ui.show_settings = false;
                self.ai.close();
                self.state.ui.show_submit_review = action == Submit;
                self.state.ui.show_push_sheet = action == PushFixes;
                window.focus(&self.focus);
            }
            Summarize | PreReview => {
                self.state.ui.show_settings = false;
                let summary = action == Summarize;
                self.show_ai(
                    if summary {
                        AiAction::Summary
                    } else {
                        AiAction::PreReview
                    },
                    window,
                    cx,
                );
                if let Some(pr) = self.state.current_pr_mut() {
                    if summary {
                        pr.start_summarize();
                    } else {
                        pr.start_pre_review();
                    }
                }
            }
            _ => {
                self.state.ui.show_settings = false;
                self.switch_tab(false, window, cx);
                super::files_changed::review_action(self, action);
            }
        }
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
                .on_click(cx.listener(|view, _, window, cx| view.toggle_inbox(window, cx))),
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

    fn switch_tab(&mut self, overview: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.state.ui.show_submit_review = false;
        self.ai.close();
        if let Some(pr) = self.state.current_pr_mut() {
            pr.show_overview = overview;
        }
        window.focus(&self.focus);
        cx.notify();
    }

    fn toggle_discuss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.current_pr().is_none_or(|pr| pr.detail.is_none()) {
            return;
        }
        self.state.ui.show_discuss_panel = !self.state.ui.show_discuss_panel;
        if self.state.ui.show_discuss_panel {
            self.ai.close();
            self.state.ui.show_submit_review = false;
            self.state.ui.show_push_sheet = false;
        }
        window.focus(&self.focus);
        cx.notify();
    }

    fn show_ai(&mut self, action: AiAction, window: &mut Window, cx: &mut Context<Self>) {
        self.state.ui.show_submit_review = false;
        self.state.ui.show_push_sheet = false;
        self.ai.show(action);
        window.focus(&self.focus);
        cx.notify();
    }

    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pr) = self.state.current_pr_mut() {
            if pr.diff.is_some() {
                pr.refresh();
            } else {
                pr.load();
                window.focus(&self.focus);
            }
        }
        cx.notify();
    }

    fn pull_request(
        &mut self,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        let reviewing = self.state.ui.show_submit_review;
        let ai = self.ai.selected();
        let overview = pr.show_overview;
        let discussing = self.state.ui.show_discuss_panel && pr.detail.is_some();
        let show_push = !pr.local_commits.is_empty();
        let compact_discuss = window.viewport_size().width < px(1000.);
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
                            .on_click(cx.listener(|view, _, window, cx| view.retry(window, cx))),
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
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(
                                [
                                    (
                                        "files-tab",
                                        "Files changed",
                                        !overview && !reviewing && ai.is_none(),
                                        false,
                                    ),
                                    (
                                        "overview-tab",
                                        "Overview",
                                        overview && !reviewing && ai.is_none(),
                                        true,
                                    ),
                                ]
                                .map(
                                    |(id, label, active, target)| {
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
                                            cx.listener(move |view, _, window, cx| {
                                                view.switch_tab(target, window, cx)
                                            }),
                                        )
                                    },
                                ),
                            )
                            .when(pr.detail.is_some(), |row| {
                                row.child(
                                    button(
                                        "review-tab",
                                        "Review",
                                        if reviewing {
                                            ButtonKind::Selected
                                        } else {
                                            ButtonKind::Normal
                                        },
                                        palette,
                                    )
                                    .on_click(cx.listener(
                                        |view, _, window, cx| {
                                            window.focus(&view.focus);
                                            view.ai.close();
                                            view.state.ui.show_submit_review =
                                                !view.state.ui.show_submit_review;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .children(
                                    [
                                        ("ai-summary-tab", "AI summary", AiAction::Summary),
                                        ("ai-pre-review-tab", "AI pre-review", AiAction::PreReview),
                                    ]
                                    .map(
                                        |(id, label, action)| {
                                            button(
                                                id,
                                                label,
                                                if ai == Some(action) {
                                                    ButtonKind::Selected
                                                } else {
                                                    ButtonKind::Normal
                                                },
                                                palette,
                                            )
                                            .on_click(
                                                cx.listener(move |view, _, window, cx| {
                                                    view.show_ai(action, window, cx)
                                                }),
                                            )
                                        },
                                    ),
                                )
                                .child(
                                    button(
                                        "discuss-toggle",
                                        "Discuss",
                                        if discussing {
                                            ButtonKind::Selected
                                        } else {
                                            ButtonKind::Normal
                                        },
                                        palette,
                                    )
                                    .on_click(cx.listener(
                                        |view, _, window, cx| view.toggle_discuss(window, cx),
                                    )),
                                )
                                .when(show_push, |row| {
                                    row.child(
                                        button(
                                            "push-tab",
                                            "Review push…",
                                            ButtonKind::Normal,
                                            palette,
                                        )
                                        .on_click(
                                            cx.listener(|view, _, _, cx| {
                                                view.state.ui.show_push_sheet = true;
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                            }),
                    ),
            )
            .when(
                pr.is_outdated() && (!overview || reviewing || ai.is_some()),
                |node| {
                    node.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .items_center()
                            .p_3()
                            .child("This pull request changed on GitHub.")
                            .child(
                                button("refresh-pr", "Refresh", ButtonKind::Normal, palette)
                                    .on_click(
                                        cx.listener(|view, _, window, cx| view.retry(window, cx)),
                                    ),
                            ),
                    )
                },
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
                if reviewing {
                    return node.child(super::review::render(
                        &mut self.review,
                        &mut self.state,
                        window,
                        cx,
                    ));
                }
                if ai.is_some() {
                    return node.child(super::ai::render(
                        &mut self.ai,
                        &mut self.state,
                        window,
                        cx,
                    ));
                }
                let mut row = div().flex().flex_1().min_w_0().min_h_0().overflow_hidden();
                if !discussing || !compact_discuss {
                    let primary = if overview {
                        super::overview::render(&mut self.overview, &mut self.state, window, cx)
                    } else {
                        super::files_changed::render(&mut self.files, &mut self.state, window, cx)
                    };
                    row = row.child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(primary),
                    );
                }
                if discussing {
                    row = row.child(
                        div()
                            .h_full()
                            .min_h_0()
                            .when(compact_discuss, |pane| pane.flex_1().min_w_0())
                            .when(!compact_discuss, |pane| {
                                pane.w(px(340.))
                                    .flex_shrink_0()
                                    .border_l_1()
                                    .border_color(palette.border)
                            })
                            .child(super::discuss::render(
                                &mut self.discuss,
                                &mut self.state,
                                window,
                                cx,
                            )),
                    );
                }
                node.child(row)
            })
            .into_any_element()
    }

    fn settings_panel(
        &mut self,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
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
            .child(div().flex_1().min_h_0().child(super::settings::render(
                &mut self.settings,
                &mut self.state,
                window,
                cx,
            )))
    }
}

#[path = "verify.rs"]
mod verification;
pub(super) use verification::verify_window;

impl Render for ReviewBuddyWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window);
        let compact = self.compact_inbox_layout(window.viewport_size().width);
        let content = if self.state.ui.show_settings {
            self.settings_panel(palette, window, cx).into_any_element()
        } else if compact && self.compact_inbox {
            self.inbox(true, palette, cx).into_any_element()
        } else {
            let pr = self.pull_request(palette, window, cx);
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
            .on_action(cx.listener(|view, _: &RefreshPullRequest, window, cx| {
                view.dispatch_review_command(ReviewAction::Refresh, window, cx);
            }))
            .on_action(cx.listener(|view, _: &SubmitReview, window, cx| {
                view.dispatch_review_command(ReviewAction::Submit, window, cx);
            }))
            .on_action(
                cx.listener(|view, _: &ToggleInbox, window, cx| view.toggle_inbox(window, cx)),
            )
            .on_action(
                cx.listener(|view, _: &ToggleDiscuss, window, cx| view.toggle_discuss(window, cx)),
            )
            .on_action(
                cx.listener(|view, _: &super::commands::Toggle, window, cx| {
                    if !view.state.ui.show_push_sheet {
                        super::commands::toggle(
                            view,
                            window,
                            cx,
                            Self::supports_review_command,
                            Self::dispatch_review_command,
                        );
                    }
                }),
            )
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
            .child(super::push::render(
                &mut self.push,
                &mut self.state,
                window,
                cx,
            ))
            .children(super::commands::render(self, palette, window, cx))
    }
}
