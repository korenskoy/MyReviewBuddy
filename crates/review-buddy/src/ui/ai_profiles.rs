use std::path::Path;

use review_buddy_core::ai::{Action, Effort, Failure, Profile, Provider};

use crate::pr_store::{PRStore, TaskState};
use crate::services::{Catalog, Services};

pub fn invocation(ui: &mut egui::Ui, store: &mut PRStore, action: Action) {
    let cwd = store.worktree().map_or_else(std::env::temp_dir, |w| w.path);
    let inherited = store.services.settings().profile(action, None);
    let mut profile = store.ai_overrides.get(&action).cloned();
    menu(ui, &store.services, &cwd, action, &inherited, &mut profile);
    match profile {
        Some(profile) => {
            store.ai_overrides.insert(action, profile);
        }
        None => {
            store.ai_overrides.remove(&action);
        }
    }
}

pub fn menu(ui: &mut egui::Ui, services: &Services, cwd: &Path, action: Action, inherited: &Profile, override_: &mut Option<Profile>) {
    let provider = override_.as_ref().unwrap_or(inherited).provider;
    let label = override_.as_ref().unwrap_or(inherited).label();
    ui.push_id(action, |ui| {
        ui.menu_button(format!("{} ▾", provider.label()), |ui| {
            ui.label(action.label());
            let mut custom = override_.is_some();
            if ui.checkbox(&mut custom, "Override settings for this action here").changed() {
                *override_ = custom.then(|| inherited.clone());
            }
            if let Some(profile) = override_ {
                editor(ui, services, cwd, profile);
            } else {
                ui.label(inherited.label());
            }
            if let Some(why) = unavailable(ui.ctx(), services, cwd, action, override_.as_ref().unwrap_or(inherited)) {
                ui.label(why);
                if ui.button("Recheck access").clicked() {
                    services.action_error(&crate::rt::Wake::from_egui(ui.ctx()), override_.as_ref().unwrap_or(inherited).provider, action, true);
                }
            }
        })
        .response
        .on_hover_text(label);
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
