use std::{sync::mpsc::Receiver, time::Duration};

use gpui::{prelude::*, *};
use review_buddy_core::{ai::Action as AiAction, review::keybindings::ReviewAction, PRRef};

use crate::{
    app::{AppState, InboxFilter, Section},
    pr_store::LoadState,
    rt::Job,
};

use super::{
    controls::{button, ButtonKind, Palette, TextInput, TextInputEvent},
    i18n::{is_russian, plural, set_language, t},
};

mod chrome;
mod sidebars;
#[cfg(all(test, feature = "gpui-test-support"))]
mod inbox_tests;

use sidebars::{Sidebar, Sidebars};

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

fn pr_hint() -> &'static str {
    t(
        "Enter a GitHub pull request URL or owner/repo#number.",
        "Введите ссылку на PR в GitHub или owner/repo#number.",
    )
}

fn inbox_title(section: &Section) -> SharedString {
    match section.id.as_str() {
        "reviewRequested" if is_russian() => "Запросы на ревью".into(),
        "mine" if is_russian() => "Мои PR".into(),
        _ => section.title.clone().into(),
    }
}

fn loading_caption(message: &str) -> &str {
    match message {
        "Loading pull request…" => t(message, "Загрузка PR…"),
        "Preparing the exact diff with Git…" => t(message, "Git готовит точное сравнение…"),
        _ => message,
    }
}

fn banner_caption(message: String) -> String {
    if !is_russian() {
        return message;
    }
    // The model supplies formatted text. Only replace known app-owned text.
    let text = match message.as_str() {
        "Wait for the review action to finish before refreshing." =>
            "Дождитесь завершения действия ревью, затем обновите PR.",
        "Added to the merge queue" => "PR добавлен в очередь на слияние",
        "Wait for the current checkout operation before rebasing." =>
            "Дождитесь завершения текущей операции Git, затем выполните rebase.",
        "Wait for the running fix before deleting its discussion." =>
            "Дождитесь завершения исправления, затем удалите обсуждение.",
        "The draft belongs to an older or unknown PR revision. Its text is available in Review." =>
            "Черновик относится к старой или неизвестной версии PR. Его текст есть в разделе «Ревью».",
        _ => "",
    };
    if !text.is_empty() {
        return text.into();
    }
    for (en, ru) in [
        (
            "Couldn't update viewed state: ",
            "Не удалось изменить отметку «Просмотрено»: ",
        ),
        ("Couldn't load ", "Не удалось загрузить "),
        (
            "Couldn't delete comment: ",
            "Не удалось удалить комментарий: ",
        ),
        (
            "Couldn't update thread: ",
            "Не удалось обновить ветку комментариев: ",
        ),
        (
            "Rebase failed (aborted): ",
            "Не удалось выполнить rebase. Git прервал операцию: ",
        ),
    ] {
        if let Some(detail) = message.strip_prefix(en) {
            return format!("{ru}{detail}");
        }
    }
    if let Some(error) = message
        .strip_prefix("Comment published. Couldn't refresh comments: ")
        .and_then(|tail| tail.strip_suffix(". Use Refresh to reload."))
    {
        return format!("Комментарий опубликован. Не удалось обновить комментарии: {error}. Нажмите «Обновить», чтобы загрузить их снова.");
    }
    if let Some(number) = message
        .strip_prefix("GitHub is still merging #")
        .and_then(|tail| tail.strip_suffix("; refresh in a moment"))
    {
        return format!("GitHub ещё выполняет слияние PR #{number}. Обновите PR чуть позже.");
    }
    if let Some((count, target)) = message
        .strip_prefix("Pushed ")
        .and_then(|tail| tail.split_once(" to "))
        .and_then(|(count, target)| {
            let (count, _) = count.split_once(" commit")?;
            Some((count.parse::<usize>().ok()?, target))
        })
    {
        let commits = plural(count, "commit", "commits", "коммит", "коммита", "коммитов");
        return format!("Отправлено {count} {commits} в {target}");
    }
    message
}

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
    inbox_search: Entity<TextInput>,
    inbox_scroll: ScrollHandle,
    open_invalid: bool,
    compact_inbox: bool,
    description_open: bool,
    pub(super) description: Option<super::review::markdown::Description>,
    sidebars: Sidebars,
    close_error: Option<String>,
    stopped: bool,
    _tasks: [Task<()>; 2],
    _subscriptions: [Subscription; 4],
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
                        if std::mem::take(&mut view.open_invalid) {
                            cx.notify();
                        }
                    }
                    TextInputEvent::Submit => view.submit_open(window, cx),
                },
            );
        let search_placeholder = t("Search PRs…", "Поиск PR…");
        let inbox_search = cx.new(|cx| TextInput::new("", search_placeholder, cx));
        let search_events = cx.subscribe_in(
            &inbox_search,
            window,
            |view, _, event, _, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    view.inbox_scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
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
            window.focus(&open_input.focus_handle(cx), cx);
        } else {
            window.focus(&focus, cx);
        }
        let sidebars = Sidebars::new(state.services.settings().sidebar_widths);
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
            inbox_search,
            inbox_scroll: ScrollHandle::new(),
            open_invalid: invalid_open,
            compact_inbox: false,
            description_open: false,
            description: None,
            sidebars,
            close_error: None,
            stopped: false,
            _tasks: [queue, timers],
            _subscriptions: [open_events, search_events, activation, quit],
        }
    }

    fn drain_jobs(&mut self) {
        let previous = self.state.current.clone();
        while let Ok(job) = self.jobs.try_recv() {
            job(&mut self.state);
        }
        if self.state.current != previous {
            self.ai.reset();
            self.description_open = false;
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
        window.focus(&self.open_input.focus_handle(cx), cx);
        cx.notify();
    }

    fn submit_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pr) = PRRef::parse(self.open_input.read(cx).value()) {
            self.open(pr, window, cx);
            self.open_input
                .update(cx, |input, cx| input.set_value("", cx));
        } else {
            self.open_invalid = true;
            window.focus(&self.open_input.focus_handle(cx), cx);
            cx.notify();
        }
    }

    fn open(&mut self, pr: PRRef, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.current.as_ref() != Some(&pr) {
            self.ai.reset();
            self.description_open = false;
        }
        self.state.open(pr);
        self.state.ui.show_discuss_panel = false;
        self.compact_inbox = false;
        self.dismiss(window, cx);
    }

    fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.ui.show_open_url = false;
        self.state.ui.show_settings = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if super::commands::dismiss(self, window, cx)
            || super::push::dismiss(&mut self.push, &mut self.state, window, cx)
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
        self.open_invalid = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn compact_inbox_layout(&self, width: Pixels) -> bool {
        width < COMPACT_WIDTH || (self.state.ui.show_discuss_panel && width < px(1210.))
    }

    fn workspace_width(&self, width: Pixels) -> Pixels {
        width
            - if self.state.ui.show_sidebar && !self.compact_inbox_layout(width) {
                self.sidebars.width(Sidebar::Inbox, width, self.inbox_max(width)) + sidebars::GRIP
            } else {
                px(0.)
            }
    }

    fn inbox_max(&self, width: Pixels) -> Pixels {
        let reserved = if self.state.ui.show_discuss_panel {
            sidebars::TILED_FILES_MIN + Sidebar::Discuss.min() + sidebars::GRIP
        } else {
            px(450.)
        };
        (width - reserved - sidebars::GRIP).clamp(Sidebar::Inbox.min(), Sidebar::Inbox.max())
    }

    fn toggle_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.compact_inbox_layout(window.viewport_size().width) {
            self.compact_inbox = !self.compact_inbox || self.state.ui.show_settings;
        } else {
            self.state.ui.show_sidebar = !self.state.ui.show_sidebar || self.state.ui.show_settings;
        }
        self.state.ui.show_settings = false;
        window.focus(&self.focus, cx);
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
                self.ai.close_pre_review();
                self.state.ui.show_submit_review = action == Submit;
                self.state.ui.show_push_sheet = action == PushFixes;
                window.focus(&self.focus, cx);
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

    fn open_field(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(palette.border)
            .child(t("Open a pull request", "Открыть PR"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.open_input.clone()))
                    .child(
                        button(
                            "submit-pr",
                            t("Open", "Открыть"),
                            ButtonKind::Primary,
                            palette,
                        )
                        .on_click(cx.listener(|view, _, window, cx| view.submit_open(window, cx))),
                    )
                    .child(
                        button(
                            "cancel-open",
                            t("Cancel", "Отмена"),
                            ButtonKind::Normal,
                            palette,
                        )
                        .on_click(cx.listener(|view, _, window, cx| view.dismiss(window, cx))),
                    ),
            )
            .when(self.open_invalid, |node| {
                node.child(div().text_color(palette.danger).child(pr_hint()))
            })
    }

    fn inbox(&self, width: Option<Pixels>, palette: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let full = width.is_none();
        let placeholder = t("Search PRs…", "Поиск PR…");
        if self.inbox_search.read(cx).placeholder() != placeholder {
            self.inbox_search
                .update(cx, |input, cx| input.set_placeholder(placeholder, cx));
        }
        let filter = InboxFilter::new(self.inbox_search.read(cx).value());
        let filtering = !filter.is_empty();
        let mut total_matches = 0usize;
        let mut any_loading = false;
        let mut any_error = false;
        let mut sections = Vec::new();
        for (section_index, section) in self.state.inbox.sections.iter().enumerate() {
            let visible = filter.section_matches(section);
            if filtering {
                total_matches += visible.len();
                any_loading |= section.is_loading;
                any_error |= section.error.is_some();
                if visible.is_empty() && section.error.is_none() && !section.is_loading {
                    continue;
                }
            }
            let match_count = visible.len();
            let empty_matches = match_count == 0;
            let rows = visible.into_iter().map(|(index, item)| {
                let pr = item.pr_ref.clone();
                let selected = self.state.current.as_ref() == Some(&pr);
                let row_selector = format!("inbox-pr-{section_index}-{index}");
                div()
                    .id(("inbox-pr", ((section_index as u64) << 32) | index as u64))
                    .debug_selector(move || row_selector.clone())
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
            let header = div()
                .px_2()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(inbox_title(section)),
                )
                .child(
                    div()
                        .debug_selector({
                            let id = section.id.clone();
                            move || format!("inbox-count-{id}-{match_count}")
                        })
                        .flex_none()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!("{match_count}")),
                );
            sections.push(
                div()
                    .id(("inbox-section", section_index))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(header)
                    .when(
                        section.is_loading
                            && (section.items.is_empty() || (filtering && empty_matches)),
                        |node| {
                            let loading_selector = format!("inbox-loading-{}", section.id);
                            node.child(
                                div()
                                    .debug_selector(move || loading_selector.clone())
                                    .px_2()
                                    .text_color(palette.muted)
                                    .child(t("Loading…", "Загрузка…")),
                            )
                        },
                    )
                    .when_some(section.error.as_ref(), |node, error| {
                        let error_selector = format!("inbox-error-{}", section.id);
                        node.child(
                            div()
                                .debug_selector(move || error_selector.clone())
                                .px_2()
                                .text_color(palette.danger)
                                .child(error.clone()),
                        )
                    })
                    .when(
                        section.items.is_empty()
                            && section.error.is_none()
                            && !section.is_loading,
                        |node| {
                            node.child(
                                div()
                                    .px_2()
                                    .text_color(palette.muted)
                                    .child(t("No pull requests", "Нет PR")),
                            )
                        },
                    )
                    .children(rows)
                    .into_any_element(),
            );
        }
        let no_results = filtering && total_matches == 0 && !any_loading && !any_error;
        let search_bar = div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .pb_2()
            .child(
                div()
                    .debug_selector(|| "inbox-search".into())
                    .flex_1()
                    .min_w_0()
                    .child(self.inbox_search.clone()),
            )
            .child(
                button(
                    "inbox-search-clear",
                    "×",
                    ButtonKind::Normal,
                    palette,
                )
                .debug_selector(|| "inbox-search-clear".into())
                .when(!filtering, |button| button.opacity(0.45))
                .on_click(cx.listener(|view, _, window, cx| {
                    view.inbox_search
                        .update(cx, |input, cx| input.set_value("", cx));
                    view.inbox_scroll.set_offset(point(px(0.), px(0.)));
                    window.focus(&view.inbox_search.focus_handle(cx), cx);
                    cx.notify();
                })),
            );

        div()
            .id("inbox-pane")
            .debug_selector(|| "inbox-pane".into())
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .h_full()
            .bg(palette.panel)
            .when(full, |node| node.w_full())
            .when_some(width, |node, width| node.w(width).flex_none())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t("Inbox", "Входящие")),
                    )
                    .child(
                        button(
                            "refresh-inbox",
                            t("Refresh", "Обновить"),
                            ButtonKind::Normal,
                            palette,
                        )
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.state.refresh_inbox();
                            cx.notify();
                        })),
                    ),
            )
            .child(search_bar)
            .child(
                div()
                    .id("inbox-scroll")
                    .debug_selector(|| "inbox-scroll".into())
                    .track_scroll(&self.inbox_scroll)
                    .flex()
                    .flex_col()
                    .gap_4()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_3()
                    .children(sections)
                    .when(no_results, |node| {
                        node.child(
                            div()
                                .debug_selector(|| "inbox-no-results".into())
                                .px_2()
                                .py_1()
                                .text_color(palette.muted)
                                .child(format!(
                                    "{} “{}”",
                                    t("No pull requests match", "Нет PR по запросу"),
                                    filter.display()
                                )),
                        )
                    }),
            )
    }

    fn switch_tab(&mut self, overview: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.state.ui.show_submit_review = false;
        self.ai.close_pre_review();
        if sidebars::discuss_limit(self.workspace_width(window.viewport_size().width)).is_none() {
            self.state.ui.show_discuss_panel = false;
        }
        if let Some(pr) = self.state.current_pr_mut() {
            pr.show_overview = overview;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn toggle_discuss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.current_pr().is_none_or(|pr| pr.detail.is_none()) {
            return;
        }
        self.state.ui.show_discuss_panel = !self.state.ui.show_discuss_panel;
        if self.state.ui.show_discuss_panel {
            self.ai.close_pre_review();
            self.state.ui.show_submit_review = false;
            self.state.ui.show_push_sheet = false;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn show_ai(&mut self, action: AiAction, window: &mut Window, cx: &mut Context<Self>) {
        self.state.ui.show_submit_review = false;
        self.state.ui.show_push_sheet = false;
        if action == AiAction::Summary {
            self.switch_tab(false, window, cx);
        }
        self.ai.show(action);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pr) = self.state.current_pr_mut() {
            if pr.diff.is_some() {
                pr.refresh();
            } else {
                pr.load();
                window.focus(&self.focus, cx);
            }
        }
        cx.notify();
    }

    fn pull_request(
        &mut self,
        palette: Palette,
        workspace_width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some((detail, github)) = self.state.current_pr()
            .and_then(|pr| Some((pr.detail.as_ref()?, &pr.services.github)))
        {
            super::review::markdown::Description::update(&mut self.description, detail, github);
        } else {
            self.description = None;
        }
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
                        .child(t("No pull request open", "Нет открытого PR")),
                )
                .child(div().text_color(palette.muted).child(t(
                    "Choose a pull request from the inbox or open it by link.",
                    "Выберите PR во входящих или откройте его по ссылке.",
                )))
                .child(
                    button(
                        "open-first-pr",
                        t("Open PR…", "Открыть PR…"),
                        ButtonKind::Primary,
                        palette,
                    )
                    .on_click(cx.listener(|view, _, window, cx| view.open_prompt(window, cx))),
                )
                .into_any_element();
        };
        let reviewing = self.state.ui.show_submit_review;
        let pre_review = self.ai.selected() == Some(AiAction::PreReview);
        let overview = pr.show_overview;
        let discussing = self.state.ui.show_discuss_panel && pr.detail.is_some();
        let window_width = window.viewport_size().width;
        let discuss_limit = sidebars::discuss_limit(workspace_width);
        let discuss_width = discuss_limit
            .map(|max| self.sidebars.width(Sidebar::Discuss, window_width, max));
        let loaded = if overview || reviewing || pre_review {
            pr.detail.is_some()
        } else {
            pr.diff.is_some()
        };
        let status = match &pr.load_state {
            LoadState::Idle if !loaded => Some(
                div()
                    .p_3()
                    .text_color(palette.muted)
                    .child(t("Waiting to load…", "Ожидание загрузки…")),
            ),
            LoadState::Loading(message) => Some(
                div()
                    .p_3()
                    .text_color(palette.muted)
                    .child(loading_caption(message).to_owned()),
            ),
            LoadState::Failed(error) => Some(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(div().text_color(palette.danger).child(error.clone()))
                    .child(
                        button(
                            "retry-pr",
                            t("Retry", "Повторить"),
                            ButtonKind::Normal,
                            palette,
                        )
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
            .when(
                pr.is_outdated() && (!overview || reviewing || pre_review),
                |node| {
                    node.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .items_center()
                            .px_3()
                            .py_1()
                            .child(t(
                                "This pull request changed on GitHub.",
                                "Этот PR изменился на GitHub.",
                            ))
                            .child(
                                button(
                                    "refresh-pr",
                                    t("Refresh", "Обновить"),
                                    ButtonKind::Normal,
                                    palette,
                                )
                                .on_click(
                                    cx.listener(|view, _, window, cx| view.retry(window, cx)),
                                ),
                            ),
                    )
                },
            )
            .when_some(
                pr.banner.as_ref().filter(|message| {
                    super::review::published_review_banner(message).is_none()
                }),
                |node, message| {
                    node.child(
                        div()
                            .debug_selector(|| "pr-banner".into())
                            .px_3()
                            .py_1()
                            .line_clamp(2)
                            .text_color(palette.danger)
                            .child(banner_caption(message.clone())),
                    )
                },
            )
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
                if pre_review {
                    return node.child(super::ai::render(
                        &mut self.ai,
                        &mut self.state,
                        px(0.),
                        window,
                        cx,
                    ));
                }
                let mut row = div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0();
                if !discussing || discuss_width.is_some() {
                    let primary_width = workspace_width - discuss_width
                        .filter(|_| discussing)
                        .map(|width| width + sidebars::GRIP)
                        .unwrap_or_default();
                    let mut primary = div().flex().flex_col().flex_1().min_h_0().min_w_0();
                    if overview {
                        primary = primary.child(self.overview_pre_review(palette, cx)).child(
                            super::overview::render(
                                &mut self.overview,
                                &mut self.state,
                                self.description.as_ref(),
                                primary_width,
                                window,
                                cx,
                            ),
                        );
                    } else {
                        let tree_max = (primary_width - px(340.) - sidebars::GRIP)
                            .clamp(Sidebar::Files.min(), Sidebar::Files.max());
                        let tree_width = self.sidebars.width(Sidebar::Files, window_width, tree_max);
                        let tree_resize = (tree_max > Sidebar::Files.min()).then(|| {
                            sidebars::grip(Sidebar::Files, tree_width, tree_max, palette, cx)
                                .into_any_element()
                        });
                        let width = primary_width - tree_width -
                            if tree_resize.is_some() { sidebars::GRIP } else { px(0.) };
                        let metadata = self
                            .state
                            .current_pr()
                            .and_then(|pr| pr.detail.as_ref())
                            .map(|detail| self.pr_metadata(detail, width, palette, cx));
                        let header = div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .children(metadata)
                            .children(self.disclosures(palette, window, cx))
                            .into_any_element();
                        primary = primary.child(
                            div()
                                .id("files-surface")
                                .debug_selector(|| "files-surface".into())
                                .flex_1()
                                .min_h_0()
                                .min_w_0()
                                .child(super::files_changed::render(
                                    &mut self.files,
                                    &mut self.state,
                                    window,
                                    cx,
                                    header,
                                    tree_width,
                                    tree_resize,
                                )),
                        );
                    }
                    row = row.child(primary);
                }
                if discussing {
                    self.discuss.set_replaces_diff(discuss_width.is_none());
                    if let Some((width, max)) = discuss_width.zip(discuss_limit) {
                        row = row.child(sidebars::grip(Sidebar::Discuss, width, max, palette, cx));
                    }
                    row = row.child(
                        div()
                            .id("discuss-surface")
                            .debug_selector(|| "discuss-surface".into())
                            .h_full()
                            .min_h_0()
                            .min_w_0()
                            .when_some(discuss_width, |pane, width| pane.w(width).flex_none())
                            .when(discuss_width.is_none(), |pane| pane.flex_1())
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
                            .child(t("Settings", "Настройки")),
                    )
                    .child(
                        button(
                            "done-settings",
                            t("Done", "Готово"),
                            ButtonKind::Normal,
                            palette,
                        )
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
        let language = self.state.services.settings().interface_language.resolve();
        if set_language(language) {
            super::set_menus(cx);
        }
        let palette = Palette::for_window(window);
        let width = window.viewport_size().width;
        let compact = self.compact_inbox_layout(width);
        let sidebar = !compact && self.state.ui.show_sidebar;
        let content = if self.state.ui.show_settings {
            self.settings_panel(palette, window, cx).into_any_element()
        } else if compact && self.compact_inbox {
            self.inbox(None, palette, cx).into_any_element()
        } else {
            let workspace_width = self.workspace_width(width);
            let pr = self.pull_request(palette, workspace_width, window, cx);
            div()
                .flex()
                .size_full()
                .when(sidebar, |node| {
                    let max = self.inbox_max(width);
                    let inbox_width = self.sidebars.width(Sidebar::Inbox, width, max);
                    node.child(self.inbox(Some(inbox_width), palette, cx))
                        .child(sidebars::grip(Sidebar::Inbox, inbox_width, max, palette, cx))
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
            .on_action(|_: &NextFocus, window, cx| window.focus_next(cx))
            .on_action(|_: &PreviousFocus, window, cx| window.focus_prev(cx))
            .child(self.toolbar(width, compact, palette, cx))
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
                        .child(div().text_color(palette.danger).child(format!(
                            "{} {error}",
                            t(
                                "Could not save before closing.",
                                "Не удалось сохранить данные перед закрытием."
                            )
                        )))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    button(
                                        "retry-close",
                                        t("Try again", "Повторить"),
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
                                        t("Close without saving", "Закрыть без сохранения"),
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
            .child(sidebars::release_listener(cx))
    }
}
