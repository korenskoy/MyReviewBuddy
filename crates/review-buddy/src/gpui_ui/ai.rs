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
    controls::{ButtonKind, Palette, Tooltip},
    i18n::{self, t},
    review::markdown,
    selectable_text::Document,
    settings::{font::CodeTypography, input::ChoiceView},
    shell::ReviewBuddyWindow,
};
use profiles::{col, command, notice, row, Target};

type Cx<'a> = Context<'a, ReviewBuddyWindow>;

#[derive(Default)]
pub(crate) struct ViewState {
    summary_open: bool,
    summary_profile_open: bool,
    summary_expanded: bool,
    pre_review_open: bool,
    pre_review_profile_open: bool,
    pub(super) profile_choices: ChoiceView,
}

impl ViewState {
    pub(crate) fn show(&mut self, action: Action) {
        self.profile_choices.close();
        match action {
            Action::Summary => {
                self.close_pre_review();
                self.summary_open = true;
            }
            Action::PreReview => self.pre_review_open = true,
            _ => {}
        }
    }

    pub(crate) fn close(&mut self) {
        self.close_pre_review();
        self.summary_open = false;
        self.summary_profile_open = false;
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn close_pre_review(&mut self) {
        self.profile_choices.close();
        self.pre_review_open = false;
        self.pre_review_profile_open = false;
    }

    pub(super) fn summary_open(&self) -> bool {
        self.summary_open
    }

    pub(super) fn toggle_summary(&mut self) {
        self.profile_choices.close();
        self.summary_open = !self.summary_open;
        self.summary_profile_open = false;
    }

    pub(crate) fn selected(&self) -> Option<Action> {
        if self.pre_review_open {
            Some(Action::PreReview)
        } else {
            self.summary_open.then_some(Action::Summary)
        }
    }

    fn profile_open(&mut self, action: Action) -> &mut bool {
        if action == Action::Summary {
            &mut self.summary_profile_open
        } else {
            &mut self.pre_review_profile_open
        }
    }
}

pub(crate) fn render(
    view: &mut ViewState,
    state: &mut AppState,
    max_summary_height: Pixels,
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
    let profile_open = *view.profile_open(action);
    let cancelling = store
        .ai_cancellations
        .get(&action)
        .is_some_and(|c| c.is_cancelled());
    let pr = store.pr_ref.clone();
    let bar = row()
        .when(!is_summary, |bar| {
            bar.child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(i18n::action(action)),
            )
        })
        .child(command(
            "ai-profile",
            t("Run profile", "Профиль запуска"),
            if profile_open {
                ButtonKind::Selected
            } else {
                ButtonKind::Normal
            },
            p,
            cx,
            move |root, _, _| {
                if root.ai.selected() == Some(action) {
                    let open = root.ai.profile_open(action);
                    *open = !*open;
                    root.ai.profile_choices.close();
                }
            },
        ))
        .when(!is_summary, |bar| {
            bar.child(command(
                "ai-close",
                t("Back to diff", "Назад к изменениям"),
                ButtonKind::Normal,
                p,
                cx,
                |root, _, _| {
                    root.ai.close_pre_review();
                    if let Some(store) = root.state.current_pr_mut() {
                        store.show_overview = false;
                        store.wants_focus = true;
                    }
                },
            ))
        })
        .when(
            (running && !cancelling) || (!running && store.detail.is_some()),
            |bar| {
                let label = if running {
                    t("Cancel", "Отмена")
                } else if *task != TaskState::Idle {
                    t("Retry", "Повторить")
                } else if result_exists {
                    if is_summary {
                        t("Regenerate", "Создать заново")
                    } else {
                        t("Run again", "Запустить снова")
                    }
                } else if is_summary {
                    t("Generate summary", "Создать сводку")
                } else {
                    t("Run pre-review", "Начать предварительную проверку")
                };
                bar.child(command(
                    if running { "ai-cancel" } else { "ai-run" },
                    label,
                    if running || (is_summary && result_exists) {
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
        store.summary.as_ref().map(|summary| {
            summary_result(
                summary,
                store,
                view.summary_expanded,
                p,
                &typography,
                window,
                cx,
            )
        })
    } else {
        Some(pre_review_result(store, p, &typography, window, cx).into_any_element())
    };
    col()
        .id("ai-panel")
        .debug_selector(|| "ai-panel".into())
        .when(is_summary, |panel| {
            panel
                .max_h(max_summary_height)
                .flex_none()
                .bg(p.panel)
                .rounded_md()
                .border_1()
                .border_color(p.border)
                .p_2()
        })
        .when(!is_summary, |panel| panel.flex_1().bg(p.bg).p_4())
        .min_h_0()
        .min_w_0()
        .overflow_y_scroll()
        .text_color(p.text)
        .child(
            col()
                .flex_none()
                .child(bar)
                .children(profile_open.then(|| {
                    profiles::render(
                        Target {
                            pr: store.pr_ref.clone(),
                            thread: None,
                            action,
                        },
                        store,
                        &mut view.profile_choices,
                        p,
                        cx,
                    )
                }))
                .children(notice(task, p, cx))
                .children(body),
        )
        .into_any_element()
}

fn summary_result(
    summary: &AISummary,
    store: &PRStore,
    expanded: bool,
    p: Palette,
    font: &CodeTypography,
    window: &Window,
    cx: &mut Cx<'_>,
) -> AnyElement {
    let outdated = store.detail.as_ref().is_some_and(|detail| {
        !summary
            .run
            .as_ref()
            .is_some_and(|run| run.key.matches_revision(detail))
    });
    let preview_end = summary
        .summary
        .char_indices()
        .nth(180)
        .map_or(summary.summary.len(), |(end, _)| end);
    let preview_end = summary.summary[..preview_end]
        .match_indices('\n')
        .nth(2)
        .map_or(preview_end, |(end, _)| end);
    let more = preview_end < summary.summary.len()
        || summary.reading_order.len() > 5
        || summary.risks.len() > 3;
    let preview = if expanded || preview_end == summary.summary.len() {
        std::borrow::Cow::Borrowed(summary.summary.as_str())
    } else {
        format!("{}…", summary.summary[..preview_end].trim_end()).into()
    };
    let mut document = Document::default();
    let card = col()
        .gap_1()
        .line_height(px(17.))
        .child(
            row()
                .gap_y_0()
                .text_size(px(12.))
                .text_color(p.muted)
                .when(outdated, |meta| {
                    meta.child(
                        div()
                            .id("ai-summary-outdated")
                            .debug_selector(|| "ai-summary-outdated".into())
                            .whitespace_nowrap()
                            .text_color(p.danger)
                            .child(t("Outdated summary", "Сводка устарела")),
                    )
                })
                .child(summary.run.as_ref().map_or_else(
                    || t("Run profile unknown", "Профиль запуска неизвестен").into(),
                    profiles::run_caption,
                )),
        )
        .child(markdown::append_selectable(&preview, p, font, window, &mut document))
        .when(more, |card| {
            card.child(div().flex().child(command(
                "ai-summary-more",
                if expanded {
                    t("Show less", "Свернуть")
                } else {
                    t("Show more", "Развернуть")
                },
                ButtonKind::Normal,
                p,
                cx,
                |root, _, _| root.ai.summary_expanded = !root.ai.summary_expanded,
            )))
        })
        .when(!summary.reading_order.is_empty(), |card| {
            card.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t("Suggested reading order", "Рекомендуемый порядок чтения")),
            )
            .children(
                summary
                    .reading_order
                    .iter()
                    .take(if expanded { usize::MAX } else { 5 })
                    .enumerate()
                    .map(|(i, item)| {
                        summary_row()
                            .child(file_link(
                                store,
                                &item.path,
                                format!("ai-order-{i}"),
                                format!("{}. {}", i + 1, basename(&item.path)),
                                p,
                                window,
                                cx,
                            ))
                            .when(!item.reason.is_empty(), |row| {
                                row.child(summary_reason(
                                    &item.reason,
                                    ("ai-order-reason", i),
                                    p,
                                    font,
                                    window,
                                    &mut document,
                                ))
                            })
                    }),
            )
        })
        .when(!summary.risks.is_empty(), |card| {
            card.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t("Risky areas", "Рискованные участки")),
            )
            .children(
                summary
                    .risks
                    .iter()
                    .take(if expanded { usize::MAX } else { 3 })
                    .enumerate()
                    .map(|(i, risk)| {
                        summary_row()
                            .children(risk.path.as_ref().map(|path| {
                                file_link(
                                    store,
                                    path,
                                    format!("ai-risk-{i}"),
                                    basename(path).into(),
                                    p,
                                    window,
                                    cx,
                                )
                            }))
                            .child(summary_reason(
                                &risk.description,
                                ("ai-risk-reason", i),
                                p,
                                font,
                                window,
                                &mut document,
                            ))
                    }),
            )
        });
    document.finish(format!("summary-selection-{}", store.pr_ref), card)
}

fn basename(path: &str) -> &str {
    path.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

fn summary_row() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .w_full()
        .min_w_0()
        .gap_x_2()
}

fn summary_reason(
    text: &str,
    id: (&'static str, usize),
    p: Palette,
    font: &CodeTypography,
    window: &Window,
    document: &mut Document,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .flex_1()
        .max_w_full()
        .min_w(relative(0.55))
        .child(markdown::append_selectable(text, p, font, window, document))
}

fn file_link(
    store: &PRStore,
    path: &str,
    id: String,
    label: String,
    p: Palette,
    window: &Window,
    cx: &mut Cx<'_>,
) -> AnyElement {
    let availability = summary_file(store, path);
    let label: SharedString = match availability {
        Err(message) => format!("{label} · {message}"),
        Ok(_) => label,
    }
    .replace(['\n', '\r'], " ")
    .into();
    let size = px(13.);
    let style = window.text_style();
    // A wrapping flex row can ask GPUI for min-content width, which may measure text at zero.
    let width = window
        .text_system()
        .shape_line(label.clone(), size, &[style.to_run(label.len())], None)
        .width
        .ceil();
    let link = div()
        .font(style.font())
        .text_size(size)
        .w(width)
        .flex_shrink_0()
        .max_w_full()
        .child(label);
    if availability.is_err() {
        return link.text_color(p.muted).into_any_element();
    }
    let pr = store.pr_ref.clone();
    let path = path.to_owned();
    let full_path: SharedString = path.clone().into();
    let element_id = SharedString::from(id.clone());
    link.id(element_id)
        .debug_selector(move || id.clone())
        .tab_index(0)
        .cursor_pointer()
        .text_color(p.accent)
        .hover(|style| style.underline())
        .focus(move |style| style.bg(p.selected).underline())
        .tooltip(move |_, cx| cx.new(|_| Tooltip(full_path.clone())).into())
        .on_click(cx.listener(move |root, _, _, cx| {
            if let Some(store) = current_store(root, &pr) {
                let Ok(file) = summary_file(store, &path) else {
                    return;
                };
                store.scroll_to_file(file);
                store.wants_focus = true;
                cx.notify();
            }
        }))
        .into_any_element()
}

fn summary_file(store: &PRStore, path: &str) -> Result<usize, &'static str> {
    let file = store
        .diff
        .as_ref()
        .and_then(|d| d.file_index(path))
        .ok_or(t("Not in diff", "Нет в изменениях"))?;
    // Never use the store's reveal behavior for a summary link to a filtered file.
    if store.options.hidden_files.contains(&file)
        || !path
            .to_lowercase()
            .contains(&store.file_filter.to_lowercase())
    {
        return Err(t("Hidden by file filters", "Скрыто фильтрами файлов"));
    }
    Ok(file)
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
        .children(store.findings_run.as_ref().map(|run| {
            div()
                .text_sm()
                .text_color(p.muted)
                .child(profiles::run_caption(run))
        }))
        .when(store.findings_are_outdated(), |card| {
            card.child(div().text_color(p.danger).child(t(
                "Outdated findings. Run pre-review on the current revision to act on them.",
                "Замечания устарели. Запустите предварительную проверку текущей версии PR.",
            )))
        })
        .when(open.is_empty() && store.findings_run.is_some(), |card| {
            card.child(t("No open findings.", "Нет открытых замечаний."))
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
            t("Show in diff", "Показать в изменениях"),
            FindingAction::Jump,
            !stale && show_jump,
        ),
        (
            "accept",
            t("Accept as draft", "Принять как черновик"),
            FindingAction::Accept,
            !stale,
        ),
        (
            "discuss",
            t("Discuss", "Обсудить"),
            FindingAction::Discuss,
            !stale,
        ),
        (
            "dismiss",
            t("Dismiss", "Отклонить"),
            FindingAction::Dismiss,
            true,
        ),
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
                        .child(t(
                            finding.severity.as_str(),
                            match finding.severity {
                                Severity::High => "высокая важность",
                                Severity::Medium => "средняя важность",
                                Severity::Low => "низкая важность",
                                Severity::Nit => "мелочь",
                            },
                        )),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(finding.title.clone()),
                ),
        )
        .child(div().text_color(p.muted).child(finding.anchor().label()))
        .when(stale && !show_jump, |card| {
            card.child(
                div()
                    .text_color(p.danger)
                    .child(t("Outdated finding", "Замечание устарело")),
            )
        })
        .child(markdown::render(&finding.body, p, font, w))
        .children(finding.suggestion.as_ref().map(|suggestion| {
            col()
                .child(t("Suggested change", "Предлагаемое изменение"))
                .child(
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

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "ai_summary_layout_tests.rs"]
mod summary_layout_tests;
