use std::path::PathBuf;

use gpui::{prelude::*, *};
use review_buddy_core::{
    ai::{Action, Effort, Failure, Profile, Provider, RunStamp},
    PRRef,
};

use crate::{
    pr_store::{PRStore, TaskState},
    services::Catalog,
};

use super::super::{
    controls::{button, ButtonKind, Palette},
    i18n::{self, t},
    selectable_text::Document,
    shell::ReviewBuddyWindow,
};

type Cx<'a> = Context<'a, ReviewBuddyWindow>;

pub(in crate::gpui_ui) fn command(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    p: Palette,
    cx: &mut Cx<'_>,
    run: impl Fn(&mut ReviewBuddyWindow, &mut Window, &mut Cx<'_>) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    button(id.clone(), label, kind, p)
        .debug_selector(move || id.to_string())
        .on_click(cx.listener(move |root, _, w, cx| {
            run(root, w, cx);
            cx.notify();
        }))
}

pub(in crate::gpui_ui) fn copy(
    id: impl Into<SharedString>,
    label: &'static str,
    text: String,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Stateful<Div> {
    command(id, label, ButtonKind::Normal, p, cx, move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
}

pub(in crate::gpui_ui) fn failure(failure: &Failure, p: Palette, cx: &mut Cx<'_>) -> Div {
    let message = failure.message();
    let message = if i18n::is_russian() {
        let provider = failure.profile.provider.label();
        let prefix = format!("{provider} · {} · ", failure.action.label());
        let cause = match message.strip_prefix(&prefix).unwrap_or(&message) {
            "The provider CLI was not found." => "CLI провайдера не найден.",
            "The provider returned output that could not be parsed." => {
                "Не удалось разобрать ответ провайдера."
            }
            "The request exceeds the provider's input limit." => {
                "Запрос превышает лимит провайдера."
            }
            "Cancelled" => "Отменено",
            raw => raw,
        };
        format!("{provider} · {} · {cause}", i18n::action(failure.action))
    } else {
        message
    };
    error_notice(
        format!("ai-error-message-{}", failure.action.label()),
        message,
        failure.diagnostic(),
        p,
        cx,
    )
}

fn error_notice(
    id: impl Into<SharedString>,
    message: String,
    diagnostic: String,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Div {
    let mut document = Document::default();
    let message: SharedString = message.into();
    let body = document.part("", message.clone(), StyledText::new(message), Vec::new(), p);
    col()
        .text_color(p.danger)
        .child(document.finish(id, div().w_full().min_w_0().child(body)))
        .child(row().child(copy(
            "ai-copy-error",
            t("Copy error details", "Копировать сведения об ошибке"),
            diagnostic,
            p,
            cx,
        )))
}

pub(in crate::gpui_ui) fn notice(task: &TaskState, p: Palette, cx: &mut Cx<'_>) -> Option<Div> {
    match task {
        TaskState::AiFailed(err) => Some(failure(err, p, cx)),
        TaskState::Failed(err) => Some(error_notice(
            "ai-error-message",
            err.clone(),
            err.clone(),
            p,
            cx,
        )),
        TaskState::Cancelled => Some(div().text_color(p.muted).child(t("Cancelled", "Отменено"))),
        TaskState::Running(status) => Some(div().text_color(p.muted).child(status_caption(status))),
        _ => None,
    }
}

pub(in crate::gpui_ui) fn status_caption(status: &str) -> String {
    if !i18n::is_russian() {
        return status.to_owned();
    }
    // TaskState carries English captions, but can also carry provider text.
    match status {
        "Preparing checkout…" => "Подготовка рабочей копии…".into(),
        "Drafting comment…" => "Подготовка черновика комментария…".into(),
        "Cancelling…" => "Отмена…".into(),
        "Checking changes and creating a local commit…" => {
            "Проверка изменений и создание локального коммита…".into()
        }
        "Checking local changes…" => "Проверка локальных изменений…".into(),
        raw => match raw.strip_suffix(" is reading the diff…") {
            Some(provider)
                if Provider::ALL
                    .iter()
                    .any(|choice| choice.label() == provider) =>
            {
                format!("{provider} читает изменения…")
            }
            _ => raw.to_owned(),
        },
    }
}

fn profile_caption(profile: &Profile) -> String {
    format!(
        "{} · {} · {}",
        profile.provider.label(),
        profile
            .model
            .as_deref()
            .unwrap_or(t("Default model", "Модель по умолчанию")),
        profile
            .effort
            .as_deref()
            .unwrap_or(t("Default effort", "Глубина анализа по умолчанию")),
    )
}

pub(in crate::gpui_ui) fn run_caption(run: &RunStamp) -> String {
    let profile = profile_caption(&run.key.profile);
    let requested = t("requested", "запрошено");
    if run.effective_model.is_none() && run.effective_effort.is_none() {
        return format!("{profile} ({requested})");
    }
    format!(
        "{profile} ({requested}) → {} · {} ({})",
        run.effective_model
            .as_deref()
            .unwrap_or(t("Model unconfirmed", "Модель не подтверждена")),
        run.effective_effort
            .as_deref()
            .unwrap_or(t("Effort unconfirmed", "Глубина анализа не подтверждена")),
        t("reported", "указано провайдером"),
    )
}

pub(in crate::gpui_ui) fn col() -> Div {
    div().flex().flex_col().gap_2().min_w_0()
}

pub(in crate::gpui_ui) fn row() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

#[derive(Clone)]
pub(in crate::gpui_ui) struct Target {
    pub pr: PRRef,
    pub thread: Option<String>,
    pub action: Action,
}

impl Target {
    fn over<'a>(&self, store: &'a PRStore) -> Option<&'a Profile> {
        match &self.thread {
            Some(id) => store.controllers.get(id)?.profiles.get(&self.action),
            None => store.ai_overrides.get(&self.action),
        }
    }

    fn update(
        &self,
        root: &mut ReviewBuddyWindow,
        update: impl FnOnce(Profile) -> Option<Profile>,
    ) {
        let Some(store) = root
            .state
            .current_pr_mut()
            .filter(|store| store.pr_ref == self.pr)
        else {
            return;
        };
        let profile = store
            .services
            .settings()
            .profile(self.action, self.over(store));
        let overrides = match &self.thread {
            Some(id) if store.active_discuss_id.as_ref() == Some(id) => {
                &mut store.controller(id).profiles
            }
            Some(_) => return,
            None if root.ai.selected() == Some(self.action) => &mut store.ai_overrides,
            None => return,
        };
        if let Some(profile) = update(profile) {
            overrides.insert(self.action, profile);
        } else {
            overrides.remove(&self.action);
        }
    }

    fn cwd(store: &PRStore) -> PathBuf {
        store.worktree().map_or_else(std::env::temp_dir, |w| w.path)
    }
}

pub(in crate::gpui_ui) fn render(
    target: Target,
    store: &PRStore,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Div {
    let action = target.action;
    let custom = target.over(store).is_some();
    let profile = store
        .services
        .settings()
        .profile(action, target.over(store));
    let provider = profile.provider;
    let cwd = Target::cwd(store);
    let services = &store.services;
    let wake = store.spawner.wake();
    let mut panel = col()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(p.border)
        .child(row().child(command(
            "ai-profile-override",
            if custom {
                t("Use Settings", "Использовать настройки")
            } else {
                t("Override for this run", "Настроить этот запуск")
            },
            ButtonKind::Normal,
            p,
            cx,
            {
                let target = target.clone();
                move |root, _, _| target.update(root, |profile| (!custom).then_some(profile))
            },
        )));
    if !custom {
        panel = panel.child(div().text_color(p.muted).child(profile_caption(&profile)));
    } else {
        panel = panel.child(
            row()
                .child(t("Provider", "Провайдер"))
                .children(Provider::ALL.map(|choice| {
                    let target = target.clone();
                    command(
                        format!("ai-provider-{}", choice.label()),
                        choice.label(),
                        selected(choice == provider),
                        p,
                        cx,
                        move |root, _, _| {
                            target.update(root, |profile| {
                                Some(if profile.provider == choice {
                                    profile
                                } else {
                                    Profile {
                                        provider: choice,
                                        ..Profile::default()
                                    }
                                })
                            })
                        },
                    )
                })),
        );
        if services.adapters.contains_key(&provider) {
            let catalog = services.catalog(provider, &cwd);
            if catalog.is_none() {
                services.refresh_catalog(wake, provider, &cwd);
            }
            panel = panel.child(match &catalog {
                None | Some(Catalog::Loading) => {
                    row().child(t("Loading model catalog…", "Загрузка списка моделей…"))
                }
                Some(catalog) => {
                    let failed = matches!(catalog, Catalog::Failed(_));
                    let refresh = command(
                        "ai-refresh-catalog",
                        if failed {
                            t("Retry catalog", "Повторить загрузку списка")
                        } else {
                            t("Refresh catalog", "Обновить список моделей")
                        },
                        ButtonKind::Normal,
                        p,
                        cx,
                        {
                            let cwd = cwd.clone();
                            move |root, _, _| {
                                root.state.services.refresh_catalog(
                                    root.state.spawner.wake(),
                                    provider,
                                    &cwd,
                                )
                            }
                        },
                    );
                    match catalog {
                        Catalog::Failed(error) => row()
                            .child(div().text_color(p.danger).child(error.to_string()))
                            .child(refresh),
                        _ => row().child(refresh),
                    }
                }
            });
            let models = match &catalog {
                Some(Catalog::Loaded(models)) => models.as_slice(),
                _ => &[],
            };
            let model = profile.model.as_deref();
            let selected_model = models
                .iter()
                .find(|entry| entry.id == model.unwrap_or("default"));
            panel = panel.child(
                col().child(t("Model", "Модель")).child(
                    row()
                        .gap_1()
                        .id("ai-model-catalog")
                        .max_h(px(116.))
                        .overflow_y_scroll()
                        .children(
                            std::iter::once((
                                None,
                                t("Provider default", "По умолчанию у провайдера"),
                            ))
                            .chain(
                                models
                                    .iter()
                                    .filter(|m| m.id != "default")
                                    .map(|m| (Some(m.id.as_str()), m.label.as_str())),
                            )
                            .map(|(choice, label)| {
                                let target = target.clone();
                                let chosen = choice.map(str::to_owned);
                                command(
                                    format!("ai-model-{}", choice.unwrap_or("default")),
                                    label.to_owned(),
                                    selected(choice == model),
                                    p,
                                    cx,
                                    move |root, _, _| {
                                        target.update(root, |mut profile| {
                                            if profile.provider == provider
                                                && profile.model != chosen
                                            {
                                                profile.model = chosen.clone();
                                                profile.effort = None;
                                            }
                                            Some(profile)
                                        });
                                    },
                                )
                            }),
                        ),
                ),
            );
            let effort = selected_model.map(|m| &m.effort);
            if matches!(effort, Some(Effort::Fixed)) && profile.effort.is_none() {
                panel = panel.child(t(
                    "The selected model sets its own effort.",
                    "Выбранная модель сама выбирает глубину анализа.",
                ));
            } else {
                let levels = match effort {
                    Some(Effort::Levels(levels)) => levels.as_slice(),
                    _ => &[],
                };
                panel = panel.child(
                    col().child(t("Effort", "Глубина анализа")).child(
                        row().children(
                            std::iter::once(None)
                                .chain(levels.iter().map(|s| Some(s.as_str())))
                                .map(|choice| {
                                    let target = target.clone();
                                    let chosen = choice.map(str::to_owned);
                                    let model = profile.model.clone();
                                    command(
                                        format!("ai-effort-{}", choice.unwrap_or("default")),
                                        choice
                                            .unwrap_or(t(
                                                "Default effort",
                                                "Глубина анализа по умолчанию",
                                            ))
                                            .to_owned(),
                                        selected(choice == profile.effort.as_deref()),
                                        p,
                                        cx,
                                        move |root, _, _| {
                                            target.update(root, |mut profile| {
                                                if profile.provider == provider
                                                    && profile.model == model
                                                {
                                                    profile.effort = chosen.clone();
                                                }
                                                Some(profile)
                                            });
                                        },
                                    )
                                }),
                        ),
                    ),
                );
            }
        }
    }
    if let Some(error) = services.validate_selection(&profile, &cwd).err() {
        panel = panel.child(div().text_color(p.danger).child(error.to_string()));
    }
    if let Some(error) = services.action_error(wake, provider, action, false) {
        panel = panel.child(div().text_color(p.danger).child(error.to_string()));
        if services.adapters.contains_key(&provider) {
            panel = panel.child(row().child(command(
                "ai-recheck-access",
                t("Recheck access", "Проверить доступ снова"),
                ButtonKind::Normal,
                p,
                cx,
                move |root, _, _| {
                    root.state.services.action_error(
                        root.state.spawner.wake(),
                        provider,
                        action,
                        true,
                    );
                },
            )));
        }
    }
    panel
}

fn selected(is_selected: bool) -> ButtonKind {
    if is_selected {
        ButtonKind::Selected
    } else {
        ButtonKind::Normal
    }
}
