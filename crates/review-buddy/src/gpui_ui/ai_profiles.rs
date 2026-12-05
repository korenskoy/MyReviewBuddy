use std::path::PathBuf;

use gpui::{prelude::*, *};
use review_buddy_core::{
    ai::{Action, Effort, Failure, Profile, Provider},
    PRRef,
};

use crate::{
    pr_store::{PRStore, TaskState},
    services::Catalog,
};

use super::super::{
    controls::{button, ButtonKind, Palette},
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
    col()
        .text_color(p.danger)
        .child(failure.message())
        .child(row().child(copy(
            "ai-copy-error",
            "Copy error details",
            failure.diagnostic(),
            p,
            cx,
        )))
}

pub(in crate::gpui_ui) fn notice(task: &TaskState, p: Palette, cx: &mut Cx<'_>) -> Option<Div> {
    match task {
        TaskState::AiFailed(err) => Some(failure(err, p, cx)),
        TaskState::Failed(err) => Some(col().text_color(p.danger).child(err.clone()).child(
            row().child(copy(
                "ai-copy-error",
                "Copy error details",
                err.clone(),
                p,
                cx,
            )),
        )),
        TaskState::Cancelled => Some(div().text_color(p.muted).child("Cancelled")),
        TaskState::Running(status) => Some(div().text_color(p.muted).child(status.clone())),
        _ => None,
    }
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
                "Use Settings"
            } else {
                "Override for this run"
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
        panel = panel.child(div().text_color(p.muted).child(profile.label()));
    } else {
        panel = panel.child(
            row()
                .child("Provider")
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
                None | Some(Catalog::Loading) => row().child("Loading model catalog…"),
                Some(catalog) => {
                    let failed = matches!(catalog, Catalog::Failed(_));
                    let refresh = command(
                        "ai-refresh-catalog",
                        if failed {
                            "Retry catalog"
                        } else {
                            "Refresh catalog"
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
                col().child("Model").child(
                    row()
                        .gap_1()
                        .id("ai-model-catalog")
                        .max_h(px(116.))
                        .overflow_y_scroll()
                        .children(
                            std::iter::once((None, "Provider default"))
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
                panel = panel.child("The selected model sets its own effort.");
            } else {
                let levels = match effort {
                    Some(Effort::Levels(levels)) => levels.as_slice(),
                    _ => &[],
                };
                panel = panel.child(
                    col().child("Effort").child(
                        row().children(
                            std::iter::once(None)
                                .chain(levels.iter().map(|s| Some(s.as_str())))
                                .map(|choice| {
                                    let target = target.clone();
                                    let chosen = choice.map(str::to_owned);
                                    let model = profile.model.clone();
                                    command(
                                        format!("ai-effort-{}", choice.unwrap_or("default")),
                                        choice.unwrap_or("Default effort").to_owned(),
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
                "Recheck access",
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
