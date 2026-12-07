use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use gpui::{prelude::*, *};
use review_buddy_core::{
    models::{
        CheckState, CodeAnchor, ConversationComment, ConversationReview, MergeCheck, MergeMethod,
        PRDetail, PRMergeStatus, ReviewRevision, ReviewThread,
    },
    Date, PRRef,
};

use crate::{
    app::AppState,
    pr_store::{LoadState, PRStore},
};

use super::{
    controls::{button, icon, web_link, ButtonKind, Icon, Palette},
    i18n::{is_russian, t},
    markdown_media::avatar,
    review::markdown,
    settings::font::CodeTypography,
    shell::ReviewBuddyWindow,
    text_editor::{TextEditor, TextEditorEvent},
};

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "overview_push_tests.rs"]
mod tests;

#[derive(Default)]
pub(crate) struct ViewState {
    current: Option<PRRef>,
    commits: bool,
    checks: bool,
    method: Option<MergeMethod>,
    confirmation: Option<MergeIntent>,
    operations: HashMap<PRRef, Arc<Mutex<Operations>>>,
    editor: Option<(Entity<TextEditor>, Subscription)>,
    scroll: ScrollHandle,
}

#[derive(Clone, Default)]
struct Operations {
    merging: bool,
    commenting: bool,
    merge_error: Option<String>,
    comment_error: Option<String>,
}

impl Operations {
    fn busy(&self) -> bool {
        self.merging || self.commenting
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct MergeIntent {
    pr_ref: PRRef,
    revision: ReviewRevision,
    base: String,
    head: String,
    method: MergeMethod,
    bypass: bool,
}

impl MergeIntent {
    fn eligible(pr: &PRStore, method: MergeMethod, bypass: bool) -> Option<Self> {
        let detail = pr.detail.as_ref()?;
        let status = detail.status.as_ref()?;
        (pr.load_state == LoadState::Loaded
            && !pr.is_outdated()
            && !pr.review_mutation_running()
            && !pr.push_state.is_running()
            && detail.state == "OPEN"
            && !detail.is_draft
            && detail.viewer_can_push
            && methods(status).contains(&method)
            && if bypass {
                status.can_bypass()
            } else {
                status.can_merge()
            })
        .then(|| Self {
            pr_ref: pr.pr_ref.clone(),
            revision: detail.revision(),
            base: format!("{}:{}", pr.pr_ref.name_with_owner(), detail.base_ref_name),
            head: head_branch(detail),
            method,
            bypass,
        })
    }
}

fn methods(status: &PRMergeStatus) -> &[MergeMethod] {
    status
        .allowed_merge_methods
        .as_deref()
        .unwrap_or(&MergeMethod::ALL)
}

fn merge_method_title(method: MergeMethod, button: bool) -> &'static str {
    let english = if button {
        method.button_title()
    } else {
        method.title()
    };
    t(
        english,
        match (method, button) {
            (MergeMethod::Merge, true) => "Слить PR",
            (MergeMethod::Merge, false) => "Создать коммит слияния",
            (MergeMethod::Squash, _) => "Объединить коммиты и слить",
            (MergeMethod::Rebase, _) => "Перенести коммиты и слить",
        },
    )
}

const MERGE_INTENT_CHANGED: &str =
    "The PR revision or merge permissions changed. Review the current pull request before merging.";

fn head_branch(detail: &PRDetail) -> String {
    detail
        .head_repo_name_with_owner
        .as_ref()
        .map(|repo| format!("{repo}:{}", detail.head_ref_name))
        .unwrap_or_else(|| detail.head_ref_name.clone())
}

/// Cancels the local confirmation without changing the PR or the review draft.
pub(crate) fn dismiss(view: &mut ViewState) -> bool {
    view.confirmation.take().is_some()
}

fn operations(view: &mut ViewState, id: &PRRef) -> Arc<Mutex<Operations>> {
    view.operations.entry(id.clone()).or_default().clone()
}

fn confirm_merge(view: &mut ViewState, pr: &mut PRStore, expected: &MergeIntent) {
    if view.current.as_ref() != Some(&pr.pr_ref) || view.confirmation.as_ref() != Some(expected) {
        return;
    }
    view.confirmation = None;
    let shared = operations(view, &pr.pr_ref);
    {
        let mut op = shared.lock().unwrap();
        if op.busy() {
            return;
        }
        if MergeIntent::eligible(pr, expected.method, expected.bypass).as_ref() != Some(expected) {
            op.merge_error = Some(MERGE_INTENT_CHANGED.into());
            return;
        }
        op.merging = true;
        op.merge_error = None;
    }
    pr.merge_pull_request(expected.method, expected.bypass, move |_, error| {
        let mut op = shared.lock().unwrap();
        op.merging = false;
        op.merge_error = error;
    });
}

fn can_set_closed(d: &PRDetail, closed: bool) -> bool {
    d.state == if closed { "OPEN" } else { "CLOSED" }
        && (d.viewer_can_push || d.author == d.viewer_login)
}

fn update_conversation(view: &mut ViewState, pr: &mut PRStore, closed: Option<bool>) {
    if view.current.as_ref() != Some(&pr.pr_ref)
        || !pr.show_overview
        || pr.review_mutation_running()
    {
        return;
    }
    let Some(detail) = &pr.detail else { return };
    let text = pr.conversation_comment.clone();
    match closed {
        Some(close) if !can_set_closed(detail, close) => return,
        None if text.trim().is_empty() => return,
        _ => {}
    }
    let shared = operations(view, &pr.pr_ref);
    {
        let mut op = shared.lock().unwrap();
        if op.busy() {
            return;
        }
        op.commenting = true;
        op.comment_error = None;
    }
    let finish = move |_: &mut PRStore, error| {
        let mut op = shared.lock().unwrap();
        op.commenting = false;
        op.comment_error = error;
    };
    if closed == Some(false) || (closed == Some(true) && text.trim().is_empty()) {
        pr.set_closed(closed.unwrap(), finish);
    } else {
        pr.add_conversation_comment(&text, move |pr, error| {
            if error.is_none() && closed == Some(true) {
                pr.set_closed(true, finish);
                return;
            }
            finish(pr, error);
        });
    }
}

fn control(
    id: &'static str,
    text: impl Into<SharedString>,
    kind: ButtonKind,
    p: Palette,
) -> Stateful<Div> {
    button(id, text, kind, p).debug_selector(|| id.into())
}

fn column() -> Div {
    div().flex().flex_col().min_w_0().gap_2()
}

fn heading(text: &'static str) -> Div {
    div()
        .text_size(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn muted(text: impl Into<SharedString>, p: Palette) -> Div {
    div().text_color(p.muted).child(text.into())
}

fn rule(p: Palette) -> Div {
    div().w_full().h(px(1.)).bg(p.border)
}

pub(crate) fn render(
    view: &mut ViewState,
    state: &mut AppState,
    description: Option<&markdown::Description>,
    width: Pixels,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    let Some(pr) = state.current_pr() else {
        return div().into_any_element();
    };
    let p = Palette::for_window(window);
    let Some(d) = pr.detail.as_ref() else {
        return muted(t("No pull request details.", "Нет сведений о PR."), p)
            .p_3()
            .into_any_element();
    };
    if view.current.as_ref() != Some(&pr.pr_ref) {
        view.current = Some(pr.pr_ref.clone());
        view.commits = false;
        view.checks = false;
        view.method = None;
        view.confirmation = None;
        view.editor = None;
        view.scroll = ScrollHandle::new();
    }
    let op = operations(view, &pr.pr_ref).lock().unwrap().clone();
    let typography = CodeTypography::from_settings(&pr.services.settings(), window);
    let state_text = match d.state.as_str() {
        "OPEN" if d.is_draft => t("Draft", "Черновик"),
        "OPEN" => t("Open", "Открыт"),
        "MERGED" => t("Merged", "Слит"),
        "CLOSED" => t("Closed", "Закрыт"),
        _ => t("Unknown state", "Неизвестный статус"),
    };
    let head = head_branch(d);
    let n = d.conversation.as_ref().map_or(0, |c| c.commits.len()) + pr.local_commits.len();
    let tabs = [
        (
            "overview-conversation",
            t("Conversation", "Обсуждение").to_owned(),
            false,
        ),
        (
            "overview-commits",
            format!("{} ({n})", t("Commits", "Коммиты")),
            true,
        ),
    ];
    let mut page = column()
        // Give wrapped Markdown a definite width during both measurement and paint.
        .w(width.min(px(900.)))
        .p_4()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .items_center()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(state_text))
                .child(
                    div().flex().min_w_0().items_center().gap_1()
                        .child(avatar(
                            description.map(|d| &d.media),
                            "pr-author",
                            &d.author,
                            d.author_avatar_url.as_deref(),
                            p,
                        ))
                        .child(muted(format!("@{}", d.author), p).min_w_0().truncate()),
                )
                .child(muted(format!("{head} → {}", d.base_ref_name), p))
                .child(web_link(
                    "overview-on-github",
                    format!(
                        "PR #{} {}",
                        pr.pr_ref.number,
                        t("on GitHub ↗", "на GitHub ↗")
                    ),
                    &pr.pr_ref.web_url(),
                    p,
                )),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(tabs.map(|(id, text, commits)| {
                    control(
                        id,
                        text,
                        if view.commits == commits {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Normal
                        },
                        p,
                    )
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.overview.commits = commits;
                        root.overview.scroll.set_offset(point(px(0.), px(0.)));
                        dismiss(&mut root.overview);
                        cx.notify();
                    }))
                })),
        );
    if pr.is_outdated() {
        page = page.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .items_center()
                .child(div().text_color(p.danger).child(t(
                    "This pull request has new commits on GitHub.",
                    "На GitHub появились новые коммиты этого PR.",
                )))
                .child(
                    control(
                        "overview-refresh",
                        t("Refresh", "Обновить"),
                        ButtonKind::Primary,
                        p,
                    )
                    .on_click(cx.listener(|root, _, _, cx| {
                        if let Some(pr) = root.state.current_pr_mut() {
                            pr.refresh();
                        }
                        cx.notify();
                    })),
                ),
        );
    }
    if view.commits {
        page = page.child(commits(pr, d, description, p));
    } else {
        // Keep merge information and checks before the potentially long conversation.
        page = page.child(
            column()
                .id("overview-description")
                .w_full().min_w_0()
                .child(heading(t("Description", "Описание")))
                .child(if d.body.trim().is_empty() {
                    muted(t("No description provided.", "Нет описания."), p).into_any_element()
                } else if let Some(description) = description {
                    description.render(
                        p, &typography, window, format!("overview-description-selection-{}", pr.pr_ref),
                    )
                } else {
                    div().into_any_element()
                }),
        );
        page = page
            .child(rule(p))
            .child(merge_section(pr, d, view, &op, p, cx))
            .child(rule(p))
            .child(timeline(pr, d, description, p, &typography, window, cx))
            .child(rule(p))
            .child(composer(view, pr, d, &op, window, p, cx));
    }
    div()
        .id("overview-scroll")
        .debug_selector(|| "overview-scroll".into())
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&view.scroll)
        .child(page)
        .into_any_element()
}

fn merge_section(
    pr: &PRStore,
    d: &PRDetail,
    view: &ViewState,
    op: &Operations,
    p: Palette,
    cx: &mut Context<ReviewBuddyWindow>,
) -> Div {
    let mut section = column().child(heading(t("Merge and checks", "Слияние и проверки")));
    let Some(status) = d.status.as_ref() else {
        return section.child(muted(
            t(
                "Merge status is not available. Refresh the pull request to retry.",
                "Статус слияния недоступен. Обновите PR и повторите попытку.",
            ),
            p,
        ));
    };
    let (message, color) = match (d.state.as_str(), status.merge_state_status.as_str()) {
        ("MERGED", _) => (t("Pull request merged", "PR слит"), p.text),
        ("CLOSED", _) => (t("Pull request closed", "PR закрыт"), p.muted),
        (_, "DIRTY") => (
            t(
                "Resolve branch conflicts before merging",
                "Устраните конфликты веток перед слиянием",
            ),
            p.danger,
        ),
        _ if status.mergeable == "CONFLICTING" => (
            t(
                "Resolve branch conflicts before merging",
                "Устраните конфликты веток перед слиянием",
            ),
            p.danger,
        ),
        (_, "DRAFT") => (t("Draft pull request", "Черновик PR"), p.muted),
        (_, "CLEAN" | "HAS_HOOKS") => (
            t(
                "Ready to merge · no conflicts with the base branch",
                "Готов к слиянию · нет конфликтов с целевой веткой",
            ),
            p.text,
        ),
        (_, "UNSTABLE") => (
            t(
                "Merge is allowed, but some checks are failing",
                "Слияние разрешено, но не все проверки прошли",
            ),
            p.danger,
        ),
        (_, "BLOCKED") => (
            t(
                "Merge is blocked by repository requirements",
                "Правила репозитория не разрешают слияние",
            ),
            p.danger,
        ),
        (_, "BEHIND") => (
            t(
                "This branch is behind the base branch",
                "Эта ветка отстаёт от целевой",
            ),
            p.muted,
        ),
        _ => (
            t(
                "GitHub has not reported mergeability yet",
                "GitHub ещё не определил, можно ли выполнить слияние",
            ),
            p.muted,
        ),
    };
    let decision = match status.review_decision.as_deref() {
        Some("APPROVED") => t("Changes approved", "Изменения одобрены"),
        Some("CHANGES_REQUESTED") => t("Changes requested", "Запрошены изменения"),
        Some("REVIEW_REQUIRED") => t("Approval required", "Требуется одобрение"),
        _ => t(
            "No required review reported",
            "GitHub не сообщил об обязательном ревью",
        ),
    };
    section = section
        .child(
            div()
                .text_color(color)
                .font_weight(FontWeight::SEMIBOLD)
                .child(message),
        )
        .child(muted(decision, p))
        .child(checks(status, view.checks, p, cx));
    if let Some(error) = &op.merge_error {
        let error = if error == MERGE_INTENT_CHANGED {
            t(
                MERGE_INTENT_CHANGED,
                "Версия PR или права на слияние изменились. Проверьте текущий PR перед слиянием.",
            )
        } else {
            error
        };
        section = section.child(div().text_color(p.danger).child(format!(
            "{error} {}",
            t("Refresh and try again.", "Обновите PR и повторите попытку.")
        )));
    }
    if op.merging {
        return section.child(muted(t("Merging on GitHub…", "Слияние на GitHub…"), p));
    }
    if let Some(expected) = &view.confirmation {
        let valid =
            MergeIntent::eligible(pr, expected.method, expected.bypass).as_ref() == Some(expected);
        let panel = column()
            .p_3()
            .bg(p.panel)
            .rounded_md()
            .child(heading(if expected.bypass {
                t(
                    "Confirm merge without required checks or reviews",
                    "Подтвердите слияние без обязательных проверок или ревью",
                )
            } else {
                t("Confirm merge", "Подтвердить слияние")
            }))
            .child(merge_method_title(expected.method, false))
            .child(format!(
                "{}  {} ({})",
                t("Head", "Исходная ветка"),
                expected.head,
                expected.revision.head_oid
            ))
            .child(format!(
                "{}  {} ({})",
                t("Base", "Целевая ветка"),
                expected.base,
                expected.revision.base_oid
            ))
            .when(!valid, |node| {
                node.child(div().text_color(p.danger).child(t(
                    "The merge conditions changed. Cancel and review the current pull request.",
                    "Условия слияния изменились. Отмените слияние и проверьте текущий PR.",
                )))
            });
        let expected = expected.clone();
        return section.child(
            panel.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(valid && !op.busy(), |node| {
                        node.child(
                            control(
                                "overview-merge-confirm",
                                if expected.bypass {
                                    t("Confirm bypass merge", "Слить в обход правил")
                                } else {
                                    t("Confirm merge", "Подтвердить слияние")
                                },
                                ButtonKind::Primary,
                                p,
                            )
                            .on_click(cx.listener(
                                move |root, _, _, cx| {
                                    if let Some(pr) =
                                        root.state.current_pr_mut().filter(|pr| pr.show_overview)
                                    {
                                        confirm_merge(&mut root.overview, pr, &expected);
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(
                        control(
                            "overview-merge-cancel",
                            t("Cancel", "Отмена"),
                            ButtonKind::Normal,
                            p,
                        )
                        .on_click(cx.listener(|root, _, _, cx| {
                            dismiss(&mut root.overview);
                            cx.notify();
                        })),
                    ),
            ),
        );
    }
    if d.state != "OPEN" || !d.viewer_can_push || d.is_draft || status.merge_state_status == "DRAFT"
    {
        return section;
    }
    let allowed = methods(status);
    let Some(method) = view
        .method
        .filter(|m| allowed.contains(m))
        .or(status.default_merge_method.filter(|m| allowed.contains(m)))
        .or_else(|| allowed.first().copied())
    else {
        return section.child(muted(
            t(
                "This repository does not allow any merge method.",
                "Репозиторий не разрешает ни одного способа слияния.",
            ),
            p,
        ));
    };
    let add_action =
        |id, label: &'static str, kind, bypass, cx: &mut Context<ReviewBuddyWindow>| {
            control(id, label, kind, p).on_click(cx.listener(move |root, _, _, cx| {
                if let Some(pr) = root.state.current_pr().filter(|pr| pr.show_overview) {
                    let ops = operations(&mut root.overview, &pr.pr_ref);
                    let mut op = ops.lock().unwrap();
                    if !op.busy() && root.overview.current.as_ref() == Some(&pr.pr_ref) {
                        root.overview.confirmation = MergeIntent::eligible(pr, method, bypass);
                        if root.overview.confirmation.is_some() {
                            op.merge_error = None;
                        }
                    }
                }
                cx.notify();
            }))
        };
    section.child(
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .when(allowed.len() > 1, |node| {
                node.child(muted(t("Merge method", "Способ слияния"), p))
                    .children(allowed.iter().map(|m| {
                        let m = *m;
                        button(
                            SharedString::from(format!("overview-merge-method-{}", m.as_str())),
                            merge_method_title(m, false),
                            if m == method {
                                ButtonKind::Selected
                            } else {
                                ButtonKind::Normal
                            },
                            p,
                        )
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.overview.method = Some(m);
                            cx.notify();
                        }))
                    }))
            })
            .when(
                !op.busy() && MergeIntent::eligible(pr, method, false).is_some(),
                |node| {
                    node.child(add_action(
                        "overview-merge-start",
                        merge_method_title(method, true),
                        ButtonKind::Primary,
                        false,
                        cx,
                    ))
                },
            )
            .when(
                !op.busy() && MergeIntent::eligible(pr, method, true).is_some(),
                |node| {
                    node.child(add_action(
                        "overview-merge-bypass",
                        t("Merge by bypassing rules…", "Слить в обход правил…"),
                        ButtonKind::Normal,
                        true,
                        cx,
                    ))
                },
            ),
    )
}

fn check_label(state: CheckState) -> &'static str {
    match state {
        CheckState::Failure | CheckState::Error => t("Checks failed", "Проверки не прошли"),
        CheckState::Pending | CheckState::Expected => t("Checks pending", "Проверки не завершены"),
        CheckState::Success => t("Checks passed", "Проверки прошли"),
        CheckState::None => t(
            "No overall check status reported",
            "Общий статус проверок неизвестен",
        ),
    }
}

fn individual_check_label(state: &str) -> String {
    if is_russian() {
        let label = match state {
            "SUCCESS" => "Успешно",
            "NEUTRAL" => "Нейтрально",
            "SKIPPED" => "Пропущено",
            "PENDING" => "Ожидает",
            "FAILURE" => "Не пройдено",
            "ERROR" => "Ошибка",
            "CANCELLED" => "Отменено",
            "TIMED_OUT" => "Время истекло",
            "ACTION_REQUIRED" => "Требуется действие",
            "STALE" => "Устарело",
            "STARTUP_FAILURE" => "Ошибка запуска",
            "UNKNOWN" | "" => "Неизвестно",
            _ => return state.to_lowercase().replace('_', " "),
        };
        label.into()
    } else if state.is_empty() {
        "unknown".into()
    } else {
        state.to_lowercase().replace('_', " ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CheckKind {
    Failing,
    Waiting,
    Passed,
    Neutral,
    Skipped,
    Unknown,
}

impl CheckKind {
    fn from_state(state: &str) -> Self {
        match state {
            "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STALE"
            | "STARTUP_FAILURE" => Self::Failing,
            "PENDING" => Self::Waiting,
            "SUCCESS" => Self::Passed,
            "NEUTRAL" => Self::Neutral,
            "SKIPPED" => Self::Skipped,
            _ => Self::Unknown,
        }
    }

    fn count_label(self) -> &'static str {
        match self {
            Self::Failing => t("failing", "не пройдено"),
            Self::Waiting => t("waiting", "в ожидании"),
            Self::Passed => t("passed", "пройдено"),
            Self::Neutral => t("neutral", "нейтрально"),
            Self::Skipped => t("skipped", "пропущено"),
            Self::Unknown => t("unknown", "неизвестно"),
        }
    }

    fn symbol(self, p: Palette) -> AnyElement {
        let (mark, color) = match self {
            Self::Failing => ("×", p.danger),
            Self::Waiting => ("◷", p.accent),
            Self::Passed => return icon(Icon::Check, p.text).into_any_element(),
            Self::Neutral => ("–", p.muted),
            Self::Skipped => ("↷", p.muted),
            Self::Unknown => ("?", p.muted),
        };
        div()
            .w(px(14.))
            .flex_none()
            .text_center()
            .text_color(color)
            .child(mark)
            .into_any_element()
    }
}

fn checks(
    status: &PRMergeStatus,
    visible: bool,
    p: Palette,
    cx: &mut Context<ReviewBuddyWindow>,
) -> Div {
    use CheckKind::*;
    const PREVIEW_ROWS: usize = 2;
    let mut rows = status
        .checks
        .iter()
        .map(|check| (CheckKind::from_state(&check.state), check))
        .collect::<Vec<_>>();
    rows.sort_by(|(ak, a), (bk, b)| (ak, &a.name, &a.app).cmp(&(bk, &b.name, &b.app)));
    let reported = rows.len();
    let total = status.checks_total;
    let preview = rows
        .iter()
        .take(PREVIEW_ROWS)
        .take_while(|(kind, _)| matches!(kind, Failing | Waiting))
        .count();
    let color = match status.check_state {
        CheckState::Failure | CheckState::Error => p.danger,
        CheckState::Success => p.text,
        _ => p.muted,
    };
    let summary = [Failing, Waiting, Passed, Neutral, Skipped, Unknown]
        .into_iter()
        .map(|kind| (kind, rows.iter().filter(|(row, _)| *row == kind).count()))
        .filter(|&(_, count)| count > 0)
        .map(|(kind, count)| format!("{count} {}", kind.count_label()))
        .collect::<Vec<_>>()
        .join(" · ");
    let disclosure = if visible {
        t("Show fewer checks", "Свернуть проверки").to_owned()
    } else if preview == 0 {
        format!("{} ({reported})", t("Show checks", "Показать проверки"))
    } else {
        format!(
            "{} ({})",
            t("Show more checks", "Показать остальные"),
            reported - preview
        )
    };
    let shown = if visible { reported } else { preview };
    column()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    column()
                        .gap_0()
                        .flex_1()
                        .min_w(px(180.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .child(format!("GitHub · {}", check_label(status.check_state))),
                        )
                        .when(total > reported, |node| {
                            node.child(
                                muted(
                                    if is_russian() {
                                        format!("Загружено {reported} из {total} проверок")
                                    } else {
                                        format!("{reported} of {total} checks fetched")
                                    },
                                    p,
                                )
                                .debug_selector(|| "overview-checks-partial".into())
                                .text_size(px(12.)),
                            )
                        })
                        .when(!summary.is_empty(), |node| {
                            node.child(muted(summary, p).text_size(px(12.)))
                        }),
                )
                .when(reported > preview, |node| {
                    node.child(
                        control("overview-checks", disclosure, ButtonKind::Normal, p).on_click(
                            cx.listener(|root, _, _, cx| {
                                root.overview.checks = !root.overview.checks;
                                cx.notify();
                            }),
                        ),
                    )
                }),
        )
        .when(shown > 0, |node| {
            node.child(
                column().gap_0().children(
                    rows.into_iter()
                        .take(shown)
                        .enumerate()
                        .map(|(index, (kind, check))| check_row(index, kind, check, p)),
                ),
            )
        })
}

fn check_row(index: usize, kind: CheckKind, check: &MergeCheck, p: Palette) -> Div {
    div()
        .debug_selector(|| format!("overview-check-row-{index}"))
        .flex()
        .items_center()
        .gap_2()
        .py_1p5()
        .border_t_1()
        .border_color(p.border)
        .child(kind.symbol(p))
        .child(
            column()
                .flex_1()
                .gap_0()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(check.name.clone()),
                )
                .when_some(check.app.clone(), |node, app| {
                    node.child(muted(app, p).text_size(px(12.)).line_height(px(16.)))
                }),
        )
        .child(
            div()
                .debug_selector(|| format!("overview-check-status-{index}"))
                .flex_none()
                .w(px(88.))
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(if kind == CheckKind::Failing {
                    p.danger
                } else {
                    p.muted
                })
                .child(individual_check_label(&check.state)),
        )
        .child(div().flex_none().w(px(92.)).text_size(px(12.)).whitespace_nowrap().when_some(
            check.url.as_deref(),
            |node, url| {
                node.child(web_link(
                    ("overview-check-details", index),
                    t("Details ↗", "Подробнее ↗"),
                    url,
                    p,
                ))
            },
        ))
}

enum Item<'a> {
    Comment(&'a ConversationComment),
    Review(&'a ConversationReview),
    Thread(&'a ReviewThread),
}

impl Item<'_> {
    fn order(&self) -> (Date, &str) {
        match self {
            Self::Comment(c) => (c.created_at, &c.id),
            Self::Review(r) => (r.submitted_at, &r.id),
            Self::Thread(t) => (t.comments[0].created_at, &t.id),
        }
    }
}

fn timeline(
    pr: &PRStore,
    d: &PRDetail,
    description: Option<&markdown::Description>,
    p: Palette,
    font: &CodeTypography,
    window: &Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> Div {
    let mut items = vec![];
    if let Some(c) = &d.conversation {
        items.extend(c.comments.iter().map(Item::Comment));
        items.extend(c.reviews.iter().map(Item::Review));
    }
    items.extend(
        pr.threads
            .values()
            .filter(|t| !t.comments.is_empty())
            .map(Item::Thread),
    );
    items.sort_by(|a, b| a.order().cmp(&b.order()));
    let mut section = column().gap_3().child(heading(t("Conversation", "Обсуждение")));
    if d.conversation.is_none() {
        section = section.child(muted(
            t(
                "Conversation details are not loaded. Refresh the pull request to retry.",
                "Обсуждение не загружено. Обновите PR и повторите попытку.",
            ),
            p,
        ));
    } else if items.is_empty() {
        section = section.child(muted(
            t(
                "No comments or reviews yet.",
                "Пока нет комментариев и ревью.",
            ),
            p,
        ));
    }
    section.children(items.into_iter().map(|item| {
        div()
            .min_w_0()
            .flex_shrink_0()
            .child(match item {
                Item::Comment(c) => entry(
                    &c.id,
                    &c.author,
                    c.author_avatar_url.as_deref(),
                    t("Comment", "Комментарий"),
                    c.created_at,
                    c.url.as_deref(),
                    &c.body,
                    description,
                    p,
                    font,
                    window,
                ),
                Item::Review(r) => entry(
                    &r.id,
                    &r.author,
                    r.author_avatar_url.as_deref(),
                    match r.state.as_str() {
                        "APPROVED" => t("Approved", "Одобрение изменений"),
                        "CHANGES_REQUESTED" => t("Requested changes", "Запрос изменений"),
                        "DISMISSED" => t("Dismissed review", "Отозванное ревью"),
                        _ => t("Review", "Ревью"),
                    },
                    r.submitted_at,
                    r.url.as_deref(),
                    &r.body,
                    description,
                    p,
                    font,
                    window,
                ),
                Item::Thread(t) => thread(pr, t, description, p, font, window, cx).into_any_element(),
            })
    }))
}

#[allow(clippy::too_many_arguments)]
fn entry(
    id: &str,
    author: &str,
    author_avatar_url: Option<&str>,
    event: &str,
    date: Date,
    url: Option<&str>,
    body: &str,
    description: Option<&markdown::Description>,
    p: Palette,
    font: &CodeTypography,
    window: &Window,
) -> AnyElement {
    let date = date.format("%Y-%m-%d %H:%M UTC").to_string();
    let event_id = format!("overview-event-{id}");
    column()
        .id(SharedString::from(event_id.clone()))
        .debug_selector(|| event_id)
        .w_full()
        .gap_0()
        .border_1()
        .border_color(p.border)
        .rounded_md()
        .overflow_hidden()
        .child(
            div()
                .debug_selector(|| format!("overview-event-header-{id}"))
                .min_w_0()
                .flex()
                .flex_wrap()
                .gap_x_2()
                .gap_y_1()
                .items_center()
                .px_3()
                .py_2()
                .bg(p.panel)
                .when(!body.trim().is_empty(), |header| header.border_b_1().border_color(p.border))
                .child(
                    div()
                        .flex_none()
                        .max_w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(avatar(description.map(|d| &d.media), id, author, author_avatar_url, p))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .debug_selector(|| format!("overview-author-{id}"))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("@{author}")),
                        ),
                )
                .child(
                    muted(event.to_owned(), p).flex_none().whitespace_nowrap().text_size(px(12.)),
                )
                .child(muted(date, p).flex_none().whitespace_nowrap().text_size(px(12.)))
                .when_some(url, |node, url| {
                    node.child(
                        div().flex_none().whitespace_nowrap().text_size(px(12.)).child(web_link(
                            SharedString::from(format!("overview-event-link-{id}")),
                            "GitHub ↗",
                            url,
                            p,
                        )),
                    )
                }),
        )
        .when(!body.trim().is_empty(), |node| {
            let body = if let Some(description) = description {
                description.render_conversation(id, body, p, font, window)
            } else {
                markdown::render_selectable(body, p, font, window, format!("overview-body-{id}"))
            };
            node.child(div().w_full().min_w_0().p_3().child(body))
        })
        .into_any_element()
}

fn thread(
    pr: &PRStore,
    thread: &ReviewThread,
    description: Option<&markdown::Description>,
    p: Palette,
    font: &CodeTypography,
    window: &Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> Div {
    let end = thread.anchor_line();
    let start = thread.start_line.unwrap_or(end);
    let span = if start == end {
        format!("{end}")
    } else {
        format!("{start}–{end}")
    };
    let location = if end > 0 {
        format!("{}:{span}", thread.path)
    } else {
        thread.path.clone()
    };
    let id = thread.id.clone();
    let pr_ref = pr.pr_ref.clone();
    let mut content = column()
        .gap_2()
        .border_l_1()
        .border_color(p.border)
        .pl_3()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id(SharedString::from(format!("overview-thread-{id}")))
                        .debug_selector(|| format!("overview-thread-{id}"))
                        .tab_index(0)
                        .cursor_pointer()
                        .text_color(p.accent)
                        .hover(|style| style.underline())
                        .focus(|style| style.underline())
                        .child(location)
                        .on_click(cx.listener(move |root, _, _, cx| {
                            if let Some(pr) =
                                root.state.current_pr_mut().filter(|pr| pr.pr_ref == pr_ref)
                            {
                                jump_to_thread(pr, &id);
                                dismiss(&mut root.overview);
                            }
                            cx.notify();
                        })),
                )
                .when(thread.is_resolved, |node| {
                    node.child(muted(t("Resolved", "Закрыто"), p))
                })
                .when(thread.is_outdated, |node| {
                    node.child(muted(t("Outdated", "Устарело"), p))
                })
                .when(thread.is_pending(), |node| {
                    node.child(muted(t("Pending review", "Ревью не опубликовано"), p))
                }),
        );
    for (j, c) in thread.comments.iter().enumerate() {
        content = content.child(entry(
            &c.id,
            &c.author,
            c.author_avatar_url.as_deref(),
            if c.is_pending {
                t("Draft comment", "Черновик")
            } else if j == 0 {
                t("Code comment", "Комментарий к коду")
            } else {
                t("Reply", "Ответ")
            },
            c.created_at,
            c.url.as_deref(),
            &c.body,
            description,
            p,
            font,
            window,
        ));
    }
    content
}

fn jump_to_thread(pr: &mut PRStore, id: &str) {
    let Some(t) = pr.threads.get(id) else { return };
    let end = t.anchor_line();
    let has_location = t.line.is_some() && end > 0;
    let anchor = CodeAnchor::new(t.path.clone(), t.side, t.start_line.unwrap_or(end), end);
    pr.scroll_to_anchor(&anchor);
    if let Some(file) = pr
        .diff
        .as_ref()
        .and_then(|diff| diff.file_index(&anchor.path))
    {
        if has_location {
            pr.select(file, anchor.side, anchor.start_line, false, None);
            if anchor.is_multiline() {
                pr.select(file, anchor.side, anchor.end_line, true, None);
            }
        }
        if pr
            .layout
            .as_ref()
            .is_some_and(|layout| layout.blocks.iter().any(|b| b.id == id))
        {
            pr.scroll_to_block(id);
        }
        pr.focused_thread_id = Some(id.to_owned());
    }
    pr.wants_focus = true;
}

fn commits(pr: &PRStore, d: &PRDetail, description: Option<&markdown::Description>, p: Palette) -> Div {
    let mut section = column().child(heading(t("Commits", "Коммиты")));
    if let Some(c) = &d.conversation {
        let url = pr.pr_ref.web_url();
        for commit in &c.commits {
            section = section.child(
                column()
                    .gap_1()
                    .py_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(commit.headline.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(web_link(
                                SharedString::from(format!("overview-commit-{}", commit.oid)),
                                commit.oid.chars().take(7).collect::<String>(),
                                &format!("{url}/commits/{}", commit.oid),
                                p,
                            ))
                            .child(
                                div().flex().min_w_0().items_center().gap_1()
                                    .child(avatar(
                                        description.map(|d| &d.media),
                                        &commit.oid,
                                        &commit.author,
                                        commit.author_avatar_url.as_deref(),
                                        p,
                                    ))
                                    .child(muted(
                                        format!("@{} · {}", commit.author, commit.date.format("%Y-%m-%d")),
                                        p,
                                    ).min_w_0()),
                            )
                            .when(commit.checks != CheckState::None, |node| {
                                node.child(muted(check_label(commit.checks), p))
                            }),
                    ),
            );
        }
    }
    for commit in &pr.local_commits {
        section = section.child(
            column()
                .gap_1()
                .py_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(commit.subject.clone()),
                )
                .child(muted(
                    format!(
                        "{} · @{} · {}",
                        commit.short_sha(),
                        commit.author,
                        t("Local, not pushed", "Локальный, не отправлен")
                    ),
                    p,
                )),
        );
    }
    if pr.local_commits.is_empty() && d.conversation.as_ref().is_none_or(|c| c.commits.is_empty()) {
        section = section.child(muted(
            t("No commits loaded.", "Нет загруженных коммитов."),
            p,
        ));
    }
    section
}

fn composer(
    view: &mut ViewState,
    pr: &PRStore,
    d: &PRDetail,
    op: &Operations,
    window: &mut Window,
    p: Palette,
    cx: &mut Context<ReviewBuddyWindow>,
) -> Div {
    let disabled = op.busy() || pr.review_mutation_running();
    let pr_ref = pr.pr_ref.clone();
    let (editor, _) = view.editor.get_or_insert_with(|| {
        let editor = cx.new(|cx| TextEditor::new(pr.conversation_comment.clone(), cx));
        let events = cx.subscribe_in(&editor, window, move |root, editor, event, _, cx| {
            if let Some(pr) = root
                .state
                .current_pr_mut()
                .filter(|pr| pr.pr_ref == pr_ref && pr.show_overview)
            {
                match event {
                    TextEditorEvent::Changed => {
                        pr.update_conversation_comment(editor.read(cx).value().to_owned());
                    }
                    TextEditorEvent::Submit => update_conversation(&mut root.overview, pr, None),
                }
                cx.notify();
            }
        });
        (editor, events)
    });
    editor.update(cx, |editor, cx| {
        if editor.value() != pr.conversation_comment {
            editor.set_value(pr.conversation_comment.clone(), cx);
        }
        editor.set_submit_enabled(!disabled, cx);
        editor.set_read_only(disabled, cx);
    });
    let closed = d.state == "OPEN";
    let has_text = !pr.conversation_comment.trim().is_empty();
    let mut actions = div().flex().flex_wrap().gap_2().items_center();
    if !disabled && has_text {
        actions = actions.child(
            control(
                "overview-comment",
                t("Post comment", "Опубликовать"),
                ButtonKind::Primary,
                p,
            )
            .on_click(cx.listener(|root, _, _, cx| {
                if let Some(pr) = root.state.current_pr_mut() {
                    update_conversation(&mut root.overview, pr, None);
                }
                cx.notify();
            })),
        );
    }
    if !disabled && can_set_closed(d, closed) {
        let label = if !closed {
            t("Reopen pull request", "Открыть PR снова")
        } else if has_text {
            t("Close with comment", "Закрыть с комментарием")
        } else {
            t("Close pull request", "Закрыть PR")
        };
        actions = actions.child(
            control("overview-set-closed", label, ButtonKind::Normal, p).on_click(cx.listener(
                move |root, _, _, cx| {
                    if let Some(pr) = root.state.current_pr_mut() {
                        update_conversation(&mut root.overview, pr, Some(closed));
                    }
                    cx.notify();
                },
            )),
        );
    }
    column()
        .child(heading(t("Add a comment", "Добавить комментарий")))
        .child(muted(
            t("Posts to GitHub immediately, outside your review. Markdown is supported.", "Комментарий появится на GitHub сразу и не войдёт в ревью. Можно использовать Markdown."),
            p,
        ))
        .child(
            div()
                .id("overview-comment-editor")
                .debug_selector(|| "overview-comment-editor".into())
                .child(editor.clone()),
        )
        .when(op.commenting, |node| {
            node.child(muted(t("Updating the conversation on GitHub…", "Обновление обсуждения на GitHub…"), p))
        })
        .when_some(op.comment_error.clone(), |node, error| {
            node.child(div().text_color(p.danger).child(error))
        })
        .child(actions)
}
