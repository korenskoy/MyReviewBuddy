use gpui::{prelude::*, *};
use review_buddy_core::{
    ai::Action, diff::layout::InlineBlockRef, AIFinding, AISummary, FindingState, PRRef, Severity,
};

use crate::{
    app::AppState,
    pr_store::{PRStore, TaskState},
};

#[path = "ai_profiles.rs"]
pub(super) mod profiles;

use super::{
    controls::{ButtonKind, Palette},
    review::markdown,
    settings::font::CodeTypography,
    shell::ReviewBuddyWindow,
};
use profiles::{col, command, notice, row, Target};

type Cx<'a> = Context<'a, ReviewBuddyWindow>;

#[derive(Default)]
pub(crate) struct ViewState {
    action: Option<Action>,
    profile_open: bool,
}

impl ViewState {
    pub(crate) fn show(&mut self, action: Action) {
        if matches!(action, Action::Summary | Action::PreReview) && self.action != Some(action) {
            self.action = Some(action);
            self.profile_open = false;
        }
    }

    pub(crate) fn close(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn selected(&self) -> Option<Action> {
        self.action
    }
}

pub(crate) fn render(
    view: &mut ViewState,
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Cx<'_>,
) -> AnyElement {
    let (Some(action), Some(store)) = (view.selected(), state.current_pr()) else {
        return div().into_any_element();
    };
    let p = Palette::for_window(window);
    let typography = CodeTypography::from_settings(&store.services.settings(), window);
    let is_summary = action == Action::Summary;
    let (task, result_exists) = if is_summary {
        (&store.summary_state, store.summary.is_some())
    } else {
        (&store.pre_review_state, store.findings_run.is_some())
    };
    let running = task.is_running();
    let cancelling = store
        .ai_cancellations
        .get(&action)
        .is_some_and(|c| c.is_cancelled());
    let pr = store.pr_ref.clone();
    let bar = row()
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(if is_summary {
                    "AI summary"
                } else {
                    action.label()
                }),
        )
        .child(command(
            "ai-profile",
            "Run profile",
            if view.profile_open {
                ButtonKind::Selected
            } else {
                ButtonKind::Normal
            },
            p,
            cx,
            move |root, _, _| {
                if root.ai.selected() == Some(action) {
                    root.ai.profile_open = !root.ai.profile_open;
                }
            },
        ))
        .child(command(
            "ai-close",
            "Back to diff",
            ButtonKind::Normal,
            p,
            cx,
            |root, _, _| {
                root.ai.close();
                if let Some(store) = root.state.current_pr_mut() {
                    store.show_overview = false;
                }
            },
        ))
        .when(
            (running && !cancelling) || (!running && store.detail.is_some()),
            |bar| {
                let label = if running {
                    "Cancel"
                } else if *task != TaskState::Idle {
                    "Retry"
                } else if result_exists {
                    "Run again"
                } else if is_summary {
                    "Generate summary"
                } else {
                    "Run pre-review"
                };
                bar.child(command(
                    if running { "ai-cancel" } else { "ai-run" },
                    label,
                    if running {
                        ButtonKind::Normal
                    } else {
                        ButtonKind::Primary
                    },
                    p,
                    cx,
                    move |root, _, _| {
                        if root.ai.selected() != Some(action) {
                            return;
                        }
                        let Some(store) = root.state.current_pr_mut().filter(|s| s.pr_ref == pr)
                        else {
                            return;
                        };
                        match (action, running) {
                            (Action::Summary, false) => store.start_summarize(),
                            (Action::Summary, true) => store.cancel_summarize(),
                            (Action::PreReview, false) => store.start_pre_review(),
                            (Action::PreReview, true) => store.cancel_pre_review(),
                            _ => {}
                        }
                    },
                ))
            },
        );

    let body = if is_summary {
        store
            .summary
            .as_ref()
            .map(|summary| summary_result(summary, store, p, &typography, window, cx))
    } else {
        Some(pre_review_result(store, p, &typography, window, cx))
    };
    col()
        .id("ai-panel")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .bg(p.bg)
        .text_color(p.text)
        .p_4()
        .gap_3()
        .child(bar)
        .children(view.profile_open.then(|| {
            profiles::render(
                Target {
                    pr: store.pr_ref.clone(),
                    thread: None,
                    action,
                },
                store,
                p,
                cx,
            )
        }))
        .children(notice(task, p, cx))
        .children(body)
        .into_any_element()
}

fn summary_result(
    summary: &AISummary,
    store: &PRStore,
    p: Palette,
    font: &CodeTypography,
    window: &Window,
    cx: &mut Cx<'_>,
) -> Div {
    let outdated = store.detail.as_ref().is_some_and(|detail| {
        !summary
            .run
            .as_ref()
            .is_some_and(|run| run.key.matches_revision(detail))
    });
    col()
        .gap_3()
        .when(outdated, |card| {
            card.child(
                div()
                    .text_color(p.danger)
                    .child("Outdated summary. Run it on the current revision."),
            )
        })
        .child(
            div().text_sm().text_color(p.muted).child(
                summary
                    .run
                    .as_ref()
                    .map_or_else(|| "Run profile unknown".into(), |run| run.label()),
            ),
        )
        .child(markdown::render(&summary.summary, p, font, window))
        .when(!summary.reading_order.is_empty(), |card| {
            card.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Suggested reading order"),
            )
            .children(summary.reading_order.iter().enumerate().map(|(i, item)| {
                col()
                    .child(file_link(
                        store,
                        &item.path,
                        format!("ai-order-{i}"),
                        format!("{}. {}", i + 1, item.path),
                        p,
                        cx,
                    ))
                    .when(!item.reason.is_empty(), |card| {
                        card.child(markdown::render(&item.reason, p, font, window))
                    })
            }))
        })
        .when(!summary.risks.is_empty(), |card| {
            card.child(div().font_weight(FontWeight::SEMIBOLD).child("Risky areas"))
                .children(summary.risks.iter().enumerate().map(|(i, risk)| {
                    col()
                        .children(risk.path.as_ref().map(|path| {
                            file_link(store, path, format!("ai-risk-{i}"), path.clone(), p, cx)
                        }))
                        .child(markdown::render(&risk.description, p, font, window))
                }))
        })
}

fn file_link(
    store: &PRStore,
    path: &str,
    id: String,
    label: String,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Div {
    if store
        .diff
        .as_ref()
        .and_then(|d| d.file_index(path))
        .is_none()
    {
        return div().text_color(p.muted).child(label);
    }
    let pr = store.pr_ref.clone();
    let path = path.to_owned();
    row().child(command(
        id,
        label,
        ButtonKind::Normal,
        p,
        cx,
        move |root, _, _| {
            if let Some(store) = current_store(root, &pr) {
                if let Some(file) = store.diff.as_ref().and_then(|d| d.file_index(&path)) {
                    store.scroll_to_file(file);
                    root.ai.close();
                }
            }
        },
    ))
}

fn pre_review_result(
    store: &PRStore,
    p: Palette,
    font: &CodeTypography,
    w: &Window,
    cx: &mut Cx<'_>,
) -> Div {
    let open = store.open_findings();
    col()
        .gap_3()
        .children(
            store
                .findings_run
                .as_ref()
                .map(|run| div().text_sm().text_color(p.muted).child(run.label())),
        )
        .when(store.findings_are_outdated(), |card| {
            card.child(
                div().text_color(p.danger).child(
                    "Outdated findings. Run pre-review on the current revision to act on them.",
                ),
            )
        })
        .when(open.is_empty() && store.findings_run.is_some(), |card| {
            card.child("No open findings.")
        })
        .children(
            open.iter()
                .map(|finding| finding_card(store, finding, true, p, font, w, cx)),
        )
}

pub(crate) fn render_inline_block(
    _view: &mut ViewState,
    block: &InlineBlockRef,
    store: &PRStore,
    window: &mut Window,
    cx: &mut Cx<'_>,
) -> AnyElement {
    let Some(finding) = store
        .findings
        .get(&block.id)
        .filter(|f| f.state == FindingState::Open)
    else {
        return div().into_any_element();
    };
    finding_card(
        store,
        finding,
        false,
        Palette::for_window(window),
        &CodeTypography::from_settings(&store.services.settings(), window),
        window,
        cx,
    )
    .into_any_element()
}

#[derive(Clone, Copy)]
enum FindingAction {
    Jump,
    Accept,
    Discuss,
    Dismiss,
}

fn finding_card(
    store: &PRStore,
    finding: &AIFinding,
    show_jump: bool,
    p: Palette,
    font: &CodeTypography,
    w: &Window,
    cx: &mut Cx<'_>,
) -> Div {
    let stale = store.findings_are_outdated();
    let actions = [
        (
            "jump",
            "Show in diff",
            FindingAction::Jump,
            !stale && show_jump,
        ),
        ("accept", "Accept as draft", FindingAction::Accept, !stale),
        ("discuss", "Discuss", FindingAction::Discuss, !stale),
        ("dismiss", "Dismiss", FindingAction::Dismiss, true),
    ];
    let pr = store.pr_ref.clone();
    col()
        .p_3()
        .bg(p.panel)
        .rounded_md()
        .border_1()
        .border_color(p.border)
        .child(
            row()
                .child(
                    div()
                        .text_color(if finding.severity == Severity::High {
                            p.danger
                        } else {
                            p.muted
                        })
                        .child(finding.severity.as_str()),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(finding.title.clone()),
                ),
        )
        .child(div().text_color(p.muted).child(finding.anchor().label()))
        .when(stale && !show_jump, |card| {
            card.child(div().text_color(p.danger).child("Outdated finding"))
        })
        .child(markdown::render(&finding.body, p, font, w))
        .children(finding.suggestion.as_ref().map(|suggestion| {
            col().child("Suggested change").child(
                div()
                    .font(font.font.clone())
                    .text_size(font.size)
                    .line_height(font.row_height)
                    .child(suggestion.clone()),
            )
        }))
        .child(
            row().children(actions.into_iter().filter(|(_, _, _, show)| *show).map(
                |(action, label, op, _)| {
                    let stamp = store.findings_run.clone();
                    let id = finding.id.clone();
                    let action_id = format!("ai-{action}-{id}");
                    let pr = pr.clone();
                    command(
                        action_id,
                        label,
                        ButtonKind::Normal,
                        p,
                        cx,
                        move |root, _, _| {
                            let Some(store) = current_store(root, &pr) else {
                                return;
                            };
                            let Some(finding) = store.findings.get(&id) else {
                                return;
                            };
                            if store.findings_run != stamp || finding.state != FindingState::Open {
                                return;
                            }
                            if matches!(op, FindingAction::Dismiss) {
                                store.dismiss_finding(&id);
                                return;
                            }
                            if store.findings_are_outdated() {
                                return;
                            }
                            let anchor = finding.anchor();
                            match op {
                                FindingAction::Jump => {
                                    store.scroll_to_anchor(&anchor);
                                    store.scroll_to_block(&id);
                                }
                                FindingAction::Accept => {
                                    store.accept_finding(&id);
                                    store.scroll_to_anchor(&anchor);
                                }
                                FindingAction::Discuss => {
                                    store.discuss_finding(&id);
                                    store.scroll_to_anchor(&anchor);
                                    store.persist();
                                    root.state.ui.show_discuss_panel = true;
                                }
                                FindingAction::Dismiss => unreachable!(),
                            }
                            root.ai.close();
                        },
                    )
                },
            )),
        )
}

pub(super) fn current_store<'a>(
    root: &'a mut ReviewBuddyWindow,
    pr: &PRRef,
) -> Option<&'a mut PRStore> {
    root.state
        .current_pr_mut()
        .filter(|store| &store.pr_ref == pr)
}

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "ai_tests.rs"]
mod tests;
