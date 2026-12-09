use std::path::Path;

use review_buddy_core::ai::{Action, Effort, Failure, Profile, ProfileChoice, Provider};
use review_buddy_core::persistence::AppSettings;

use crate::pr_store::{PRStore, TaskState};
use crate::services::{Catalog, Services};

pub fn invocation(ui: &mut egui::Ui, store: &mut PRStore, action: Action) {
    let cwd = store.worktree().map_or_else(std::env::temp_dir, |w| w.path);
    let settings = store.services.settings();
    let mut profile = store.ai_overrides.get(&action).cloned();
    menu(ui, &store.services, &cwd, action, &settings, &mut profile);
    match profile {
        Some(profile) => {
            store.ai_overrides.insert(action, profile);
        }
        None => {
            store.ai_overrides.remove(&action);
        }
    }
}

pub fn menu(ui: &mut egui::Ui, services: &Services, cwd: &Path, action: Action, settings: &AppSettings, override_: &mut Option<ProfileChoice>) {
    let current = settings.profile(action, override_.as_ref());
    ui.push_id(action, |ui| {
        ui.menu_button(format!("{} ▾", current.provider.label()), |ui| {
            ui.label(action.label());
            if settings.ai_profiles.is_empty() {
                let mut custom = matches!(override_, Some(ProfileChoice::Custom(_)));
                if ui.checkbox(&mut custom, "Override settings for this action here").changed() {
                    *override_ = custom.then(|| current.clone().into());
                }
            } else {
                let name = match override_ {
                    Some(ProfileChoice::Saved(id)) => settings.saved_ai_profile(id).map(|p| p.name.as_str()),
                    Some(ProfileChoice::Custom(_)) => Some("Custom for this run"),
                    None => None,
                }.unwrap_or("Use Settings");
                egui::ComboBox::from_id_salt("saved-profile").selected_text(name).show_ui(ui, |ui| {
                    ui.selectable_value(override_, None, "Use Settings");
                    for entry in &settings.ai_profiles {
                        ui.selectable_value(override_, Some(ProfileChoice::Saved(entry.id.clone())), &entry.name);
                    }
                    if ui.selectable_label(matches!(override_, Some(ProfileChoice::Custom(_))), "Custom for this run").clicked() {
                        *override_ = Some(current.clone().into());
                    }
                });
            }
            if let Some(ProfileChoice::Custom(profile)) = override_ {
                editor(ui, services, cwd, profile);
            } else {
                ui.label(settings.profile(action, override_.as_ref()).label());
            }
            let profile = settings.profile(action, override_.as_ref());
            if let Some(why) = unavailable(ui.ctx(), services, cwd, action, &profile) {
                ui.label(why);
                if ui.button("Recheck access").clicked() {
                    services.action_error(&crate::rt::Wake::from_egui(ui.ctx()), profile.provider, action, true);
                }
            }
        })
        .response
        .on_hover_text(current.label());
    });
}

pub fn unavailable(ctx: &egui::Context, services: &Services, cwd: &Path, action: Action, profile: &Profile) -> Option<String> {
    services
        .action_error(&crate::rt::Wake::from_egui(ctx), profile.provider, action, false)
        .or_else(|| services.validate_selection(profile, cwd).err())
        .map(|error| error.to_string())
}

pub fn editor(ui: &mut egui::Ui, services: &Services, cwd: &Path, profile: &mut Profile) {
    let last = profile.provider;
    egui::ComboBox::from_id_salt("provider").selected_text(last.label()).show_ui(ui, |ui| {
        for provider in Provider::ALL {
            let label: String = if services.adapters.contains_key(&provider) {
                provider.label().into()
            } else {
                format!("{} · unavailable", provider.label())
            };
            ui.selectable_value(&mut profile.provider, provider, label);
        }
    });
    if profile.provider != last {
        profile.model = None;
        profile.effort = None;
    }
    let provider = profile.provider;
    if !services.adapters.contains_key(&provider) {
        ui.label(format!("{} CLI is not available.", provider.label()));
        return;
    }
    let catalog = services.catalog(provider, cwd);
    if catalog.is_none() {
        services.refresh_catalog(&crate::rt::Wake::from_egui(ui.ctx()), provider, cwd);
    }
    let models = match catalog {
        Some(Catalog::Loaded(models)) => Some(models),
        Some(Catalog::Failed(error)) => {
            ui.label(format!("{} catalog · {error}", provider.label()));
            None
        }
        _ => {
            ui.spinner();
            ui.label("Loading model catalog…");
            None
        }
    };
    if ui.button("Refresh catalog").clicked() {
        services.refresh_catalog(&crate::rt::Wake::from_egui(ui.ctx()), provider, cwd);
    }
    let old_model = profile.model.clone();
    let display = profile.model.as_deref().map_or("Provider default", |selected| {
        models.as_ref().and_then(|ms| ms.iter().find(|m| m.id == selected)).map_or(selected, |m| m.label.as_str())
    });
    egui::ComboBox::from_id_salt("model").selected_text(display).show_ui(ui, |ui| {
        ui.selectable_value(&mut profile.model, None, "Provider default");
        if let Some(models) = &models {
            for model in models.iter().filter(|m| m.id != "default") {
                ui.selectable_value(&mut profile.model, Some(model.id.clone()), &model.label);
            }
        }
    });
    if profile.model != old_model {
        profile.effort = None;
    }
    let selected_id = profile.model.as_deref().unwrap_or("default");
    let selected_model = models.as_ref().and_then(|ms| ms.iter().find(|m| m.id == selected_id));
    if models.is_some() && profile.model.is_some() && selected_model.is_none() {
        ui.label("The selected model is no longer in the catalog.");
        if ui.button("Clear unavailable model").clicked() {
            profile.model = None;
            profile.effort = None;
        }
    }
    let fixed = matches!(selected_model.map(|m| &m.effort), Some(Effort::Fixed));
    if fixed {
        ui.label("The model sets its own effort.");
        if profile.effort.is_none() {
            return;
        }
    }
    let selected_levels = selected_model.and_then(|m| match &m.effort {
        Effort::Levels(levels) => Some(levels),
        _ => None,
    });
    egui::ComboBox::from_id_salt("effort").selected_text(profile.effort.as_deref().unwrap_or("Default effort")).show_ui(ui, |ui| {
        ui.selectable_value(&mut profile.effort, None, "Default effort");
        if let Some(levels) = selected_levels {
            for level in levels {
                ui.selectable_value(&mut profile.effort, Some(level.clone()), level);
            }
        }
    });
    if let Some(effort) = &profile.effort {
        if models.is_some() && !selected_levels.is_some_and(|levels| levels.contains(effort)) {
            ui.label("The selected effort is no longer supported.");
        }
    }
}

pub fn failure(ui: &mut egui::Ui, failure: &Failure) {
    ui.label(failure.message());
    if ui.button("Copy error details").clicked() {
        ui.ctx().copy_text(failure.diagnostic());
    }
}

pub fn task_notice(ui: &mut egui::Ui, task: &TaskState) {
    match task {
        TaskState::AiFailed(err) => failure(ui, err),
        TaskState::Failed(err) => {
            ui.label(err);
        }
        TaskState::Cancelled => {
            ui.label("Cancelled");
        }
        _ => {}
    }
}
