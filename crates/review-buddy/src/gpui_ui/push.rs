use gpui::{prelude::*, *};
use review_buddy_core::{models::ReviewRevision, PRRef};

use crate::{
    app::AppState,
    pr_store::{PRStore, PushReview, TaskState},
};

use super::{
    controls::{button, ButtonKind, Palette},
    i18n::{is_russian, plural, t},
    settings::font::CodeTypography,
    shell::ReviewBuddyWindow,
};

#[derive(Default)]
pub(crate) struct ViewState {
    opened_for: Option<PRRef>,
    selected: Option<String>,
    confirmation: Option<Target>,
    sending: bool,
    focus: Option<FocusHandle>,
    previous_focus: Option<FocusHandle>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Target {
    revision: ReviewRevision,
    repository: String,
    branch: String,
    sha: String,
}

impl Target {
    fn from_plan(plan: &PushReview) -> Self {
        Self {
            revision: plan.revision.clone(),
            repository: plan.repository.clone(),
            branch: plan.branch.clone(),
            sha: plan.sha.clone(),
        }
    }

    fn matches(&self, plan: &PushReview) -> bool {
        self.revision == plan.revision
            && self.repository == plan.repository
            && self.branch == plan.branch
            && self.sha == plan.sha
    }
}

const PLAN_CHANGED: &str = "The push plan changed. Review the latest commits.";

pub(super) fn status_text(message: &str) -> &str {
    if !is_russian() {
        return message;
    }
    match message {
        "Not loaded" => "PR не загружен",
        "Unknown push destination or missing write access to the PR branch." =>
            "Ветка назначения неизвестна или у вас нет прав на запись в ветку PR.",
        "Refresh the pull request before reviewing a push." =>
            "Обновите PR перед проверкой коммитов.",
        "Wait for the current checkout or review operation." =>
            "Дождитесь завершения операции с локальной копией или ревью.",
        "Wait for the current push operation." => "Дождитесь завершения текущего Push.",
        "No push review is available." => "Проверка коммитов недоступна.",
        PLAN_CHANGED => "План Push изменился. Проверьте последние коммиты.",
        "The PR destination or revision changed. Review the latest commits." =>
            "Ветка назначения или версия PR изменилась. Проверьте последние коммиты.",
        "A commit diff could not be loaded. Review the latest commits before pushing." =>
            "Не удалось загрузить изменения коммита. Проверьте последние коммиты перед Push.",
        "Open each commit and wait for its diff before continuing." =>
            "Откройте каждый коммит и дождитесь загрузки его изменений.",
        "No local checkout to review." => "Нет локальной копии для проверки.",
        "No local commits to push." => "Нет локальных коммитов для отправки.",
        "Reading local commits…" => "Загрузка локальных коммитов…",
        "Pushing the confirmed commit…" => "Отправка подтверждённого коммита…",
        "The PR destination, revision or permissions changed. Refresh and review the commits again." =>
            "Ветка назначения, версия PR или права изменились. Обновите PR и снова проверьте коммиты.",
        "Local HEAD changed. Review the commits again before pushing." =>
            "Локальный HEAD изменился. Снова проверьте коммиты перед Push.",
        _ => message,
    }
}

fn confirmation_text(count: usize) -> String {
    if is_russian() {
        let commits = plural(
            count,
            "commit",
            "commits",
            "локальный коммит",
            "локальных коммита",
            "локальных коммитов",
        );
        format!(
            "Отправить в эту ветку {count} {commits}? Разрешён только Push без перезаписи истории."
        )
    } else {
        format!("Push {count} local commit(s) to this branch? The push is fast-forward only.")
    }
}

fn start(view: &mut ViewState, pr: &mut PRStore) {
    view.selected = None;
    view.confirmation = None;
    view.sending = false;
    pr.prepare_push_review();
}

fn reset(view: &mut ViewState, state: &mut AppState) {
    if let Some(pr) = view.opened_for.take().and_then(|id| state.pr_mut(&id)) {
        // A read already in flight may finish after dismissal. Reopening always starts a new review.
        if !pr.push_state.is_running() {
            pr.push_review = None;
            pr.push_state = TaskState::Idle;
            pr.push_sent = false;
        }
    }
    view.selected = None;
    view.confirmation = None;
    view.sending = false;
}

/// Returns true if Escape belonged to Push. A submitted push cannot be cancelled here.
pub(crate) fn dismiss(
    view: &mut ViewState,
    state: &mut AppState,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if !state.ui.show_push_sheet {
        return false;
    }
    if view.sending
        && state
            .current_pr()
            .is_some_and(|pr| pr.push_state.is_running())
    {
        return true;
    }
    state.ui.show_push_sheet = false;
    reset(view, state);
    if let Some(previous) = view.previous_focus.take() {
        window.focus(&previous, cx);
    }
    true
}

fn check_plan(pr: &PRStore) -> Result<&PushReview, String> {
    if let Some(reason) = pr.push_disabled_reason() {
        return Err(reason);
    }
    if pr.push_state.is_running() {
        return Err("Wait for the current push operation.".into());
    }
    if let TaskState::Failed(error) = &pr.push_state {
        return Err(error.clone());
    }
    let plan = pr
        .push_review
        .as_ref()
        .ok_or("No push review is available.")?;
    if plan
        .commits
        .first()
        .is_none_or(|commit| commit.sha != plan.sha)
    {
        return Err(PLAN_CHANGED.into());
    }
    if !matches_destination(pr, plan) {
        return Err("The PR destination or revision changed. Review the latest commits.".into());
    }
    if has_bad_patch(plan) {
        return Err(
            "A commit diff could not be loaded. Review the latest commits before pushing.".into(),
        );
    }
    if !plan
        .commits
        .iter()
        .all(|c| matches!(plan.patches.get(&c.sha), Some(Some(Ok(_)))))
    {
        return Err("Open each commit and wait for its diff before continuing.".into());
    }
    Ok(plan)
}

fn matches_destination(pr: &PRStore, plan: &PushReview) -> bool {
    pr.detail.as_ref().is_some_and(|d| {
        d.revision() == plan.revision
            && d.head_repo_name_with_owner.as_deref() == Some(&plan.repository)
            && d.head_ref_name == plan.branch
    })
}

fn has_bad_patch(plan: &PushReview) -> bool {
    plan.patches
        .values()
        .any(|patch| matches!(patch, Some(Err(_))))
}

fn confirm(view: &mut ViewState, state: &mut AppState, expected: &Target) {
    if !state.ui.show_push_sheet
        || state.current.as_ref() != view.opened_for.as_ref()
        || view.confirmation.as_ref() != Some(expected)
    {
        return;
    }
    view.confirmation = None;
    let Some(pr) = state.current_pr_mut() else {
        return;
    };
    if let Ok(plan) = check_plan(pr) {
        if expected.matches(plan) {
            view.sending = true;
            pr.push(|_, _| {});
        } else {
            pr.push_state = TaskState::Failed(PLAN_CHANGED.into());
        }
    }
}

fn control(id: &'static str, text: &'static str, kind: ButtonKind, p: Palette) -> Stateful<Div> {
    button(id, text, kind, p).debug_selector(|| id.into())
}

pub(crate) fn render(
    view: &mut ViewState,
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    if !state.ui.show_push_sheet {
        if view.opened_for.is_some() {
            reset(view, state);
            view.previous_focus = None;
        }
        return div().absolute().into_any_element();
    }
    if view.opened_for.is_some() && view.opened_for != state.current {
        dismiss(view, state, window, cx);
        return div().absolute().into_any_element();
    }
    let Some(pr) = state.current_pr_mut() else {
        dismiss(view, state, window, cx);
        return div().absolute().into_any_element();
    };
    if view.opened_for.is_none() {
        let focus = view.focus.get_or_insert_with(|| cx.focus_handle());
        if window.focused(cx).as_ref() != Some(focus) && view.previous_focus.is_none() {
            view.previous_focus = window.focused(cx).filter(|previous| previous != focus);
            window.focus(focus, cx);
        }
        if !pr.push_state.is_running() {
            view.opened_for = Some(pr.pr_ref.clone());
            start(view, pr);
        }
    }

    let p = Palette::for_window(window);
    let typography = CodeTypography::from_settings(&pr.services.settings(), window);
    let reason = check_plan(pr)
        .and_then(|plan| {
            if view
                .confirmation
                .as_ref()
                .is_some_and(|target| !target.matches(plan))
            {
                Err(PLAN_CHANGED.into())
            } else {
                Ok(())
            }
        })
        .err();
    let mut body = div().flex().flex_col().gap_3().min_h_0();
    if let Some(plan) = &pr.push_review {
        let (repository, branch, sha) = view.confirmation.as_ref().map_or_else(
            || (&plan.repository, &plan.branch, &plan.sha),
            |target| (&target.repository, &target.branch, &target.sha),
        );
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(format!(
                    "{}  {repository} → {branch}",
                    t("Destination", "Назначение")
                ))
                .child(
                    div()
                        .text_color(p.muted)
                        .font(typography.font.clone())
                        .child(sha.clone()),
                ),
        );
        if view.confirmation.is_none() {
            if view.selected.is_none() {
                if let Some(commit) = plan.commits.last() {
                    view.selected = Some(commit.sha.clone());
                    pr.request_commit_patch(commit.sha.clone());
                }
            }
            if let Some(plan) = &pr.push_review {
                body = body.child(changes(view, plan, &typography, p, cx));
            }
        } else {
            body = body.child(div().child(confirmation_text(plan.commits.len())));
        }
    }

    let mut actions = div().flex().flex_wrap().gap_2();
    let running = pr.push_state.is_running();
    if !running || !view.sending {
        actions = actions.child(
            control("push-close", t("Close", "Закрыть"), ButtonKind::Normal, p).on_click(
                cx.listener(|root, _, window, cx| {
                    dismiss(&mut root.push, &mut root.state, window, cx);
                    cx.notify();
                }),
            ),
        );
    }
    if let Some(expected) = &view.confirmation {
        actions = actions.child(
            control(
                "push-back",
                t("Back to changes", "К изменениям"),
                ButtonKind::Normal,
                p,
            )
            .on_click(cx.listener(|root, _, _, cx| {
                root.push.confirmation = None;
                cx.notify();
            })),
        );
        if reason.is_none() {
            let expected = expected.clone();
            actions = actions.child(
                control(
                    "push-confirm",
                    t("Confirm push", "Подтвердить Push"),
                    ButtonKind::Primary,
                    p,
                )
                .on_click(cx.listener(move |root, _, _, cx| {
                    confirm(&mut root.push, &mut root.state, &expected);
                    cx.notify();
                })),
            );
        }
    } else if reason.is_none() {
        actions = actions.child(
            control(
                "push-continue",
                t("Continue to confirmation", "К подтверждению"),
                ButtonKind::Primary,
                p,
            )
            .on_click(cx.listener(|root, _, _, cx| {
                if root.state.ui.show_push_sheet && root.state.current == root.push.opened_for {
                    root.push.confirmation = root
                        .state
                        .current_pr()
                        .and_then(|pr| check_plan(pr).ok())
                        .map(Target::from_plan);
                }
                cx.notify();
            })),
        );
    } else if !running
        && !pr.push_sent
        && pr.can_push()
        && (matches!(pr.push_state, TaskState::Failed(_))
            || pr
                .push_review
                .as_ref()
                .is_some_and(|plan| has_bad_patch(plan) || !matches_destination(pr, plan)))
    {
        actions = actions.child(
            control(
                "push-retry",
                t("Review latest commits", "Проверить коммиты"),
                ButtonKind::Normal,
                p,
            )
            .on_click(cx.listener(|root, _, _, cx| {
                if root.state.ui.show_push_sheet && root.state.current == root.push.opened_for {
                    if let Some(pr) = root.state.current_pr_mut() {
                        start(&mut root.push, pr);
                    }
                }
                cx.notify();
            })),
        );
    }

    let status = match &pr.push_state {
        TaskState::Running(message) => Some((message.clone(), p.muted)),
        TaskState::Failed(error) => Some((error.clone(), p.danger)),
        _ if pr.push_sent => Some((
            t(
                "The confirmed commits were pushed.",
                "Подтверждённые коммиты отправлены.",
            )
            .into(),
            p.text,
        )),
        _ => reason.map(|r| {
            (
                r,
                if pr.push_disabled_reason().is_some() {
                    p.danger
                } else {
                    p.muted
                },
            )
        }),
    };
    deferred(
        div()
            .id("push-overlay")
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x00000066))
            .flex()
            .items_center()
            .justify_center()
            .p_3()
            .child(
                div()
                    .id("push-sheet")
                    .track_focus(view.focus.as_ref().expect("push focus"))
                    .tab_index(-1)
                    .tab_stop(false)
                    .tab_group()
                    .w_full()
                    .max_w(px(720.))
                    .max_h_full()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .bg(p.bg)
                    .text_color(p.text)
                    .border_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t("Push fix commits", "Отправить коммиты с правками")),
                    )
                    .child(body)
                    .when_some(status, |node, (message, color)| {
                        node.child(
                            div()
                                .text_color(color)
                                .child(status_text(&message).to_owned()),
                        )
                    })
                    .child(actions),
            ),
    )
    .into_any_element()
}

fn changes(
    view: &ViewState,
    plan: &PushReview,
    typography: &CodeTypography,
    p: Palette,
    cx: &mut Context<ReviewBuddyWindow>,
) -> Stateful<Div> {
    let items = plan.commits.iter().rev().map(|commit| {
        let selected = view.selected.as_deref() == Some(commit.sha.as_str());
        let viewed = matches!(plan.patches.get(&commit.sha), Some(Some(Ok(_))));
        let sha = commit.sha.clone();
        button(
            SharedString::from(format!("push-commit-{sha}")),
            format!("{} {}", if viewed { "✓" } else { "○" }, commit.short_sha()),
            if selected {
                ButtonKind::Selected
            } else {
                ButtonKind::Normal
            },
            p,
        )
        .debug_selector(|| format!("push-commit-{sha}"))
        .on_click(cx.listener(move |root, _, _, cx| {
            if root.state.ui.show_push_sheet
                && root.state.current == root.push.opened_for
                && root.push.confirmation.is_none()
            {
                if let Some(pr) = root.state.current_pr_mut() {
                    root.push.selected = Some(sha.clone());
                    pr.request_commit_patch(sha.clone());
                }
            }
            cx.notify();
        }))
    });
    let mut section = div()
        .id("push-changes")
        .flex()
        .flex_col()
        .gap_2()
        .min_h_0()
        .overflow_y_scroll()
        .child(
            div()
                .id("push-commit-picker")
                .flex()
                .gap_1()
                .flex_shrink_0()
                .overflow_x_scroll()
                .children(items),
        );
    if let Some(commit) = plan
        .commits
        .iter()
        .find(|c| view.selected.as_ref() == Some(&c.sha))
    {
        section = section
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(commit.subject.clone()),
            )
            .child(div().text_color(p.muted).child(commit.author.clone()));
        section = section.child(match plan.patches.get(&commit.sha) {
            Some(Some(Ok(diff))) if diff.is_empty() => div()
                .text_color(p.muted)
                .child(t("No file changes.", "Нет изменений в файлах."))
                .into_any_element(),
            Some(Some(Ok(diff))) => div()
                .id(SharedString::from(format!("push-patch-{}", commit.sha)))
                .max_h(px(320.))
                .min_h(px(80.))
                .overflow_scroll()
                .p_2()
                .bg(p.panel)
                .font(typography.font.clone())
                .text_size(typography.size)
                .line_height(typography.row_height)
                .whitespace_nowrap()
                .child(diff.clone())
                .into_any_element(),
            Some(Some(Err(error))) => div()
                .text_color(p.danger)
                .child(error.clone())
                .into_any_element(),
            _ => div()
                .text_color(p.muted)
                .child(t("Loading commit diff…", "Загрузка изменений коммита…"))
                .into_any_element(),
        });
    }
    section
}
