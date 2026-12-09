use super::*;

pub(super) fn render(
    view: &mut SettingsView,
    state: &AppState,
    settings: &AppSettings,
    cwd: &Path,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Div {
    let active = view
        .editing_ai_profile
        .as_deref()
        .and_then(|id| settings.saved_ai_profile(id))
        .or_else(|| settings.ai_profiles.first());
    let add = command(
        view,
        "ai-add-profile",
        t("New profile", "Новый профиль"),
        ButtonKind::Normal,
        p,
        cx,
        |root, _, cx| {
            let mut selected = None;
            root.state.update_settings(|s| {
                let base = t("Profile", "Профиль");
                let name = (1..)
                    .map(|n| format!("{base} {n}"))
                    .find(|name| name_available(s, "", name))
                    .unwrap();
                selected = Some(s.add_ai_profile(name, s.global_ai_profile()));
            });
            root.settings.editing_ai_profile = selected;
            root.settings.ai_profile_name = None;
            root.settings.choices.close();
            cx.notify();
        },
    );
    let title = t("Saved profiles", "Сохранённые профили");
    let Some(active) = active else {
        return section(
            title,
            p,
            [
                note(t(
                    "Save a provider, model, and effort as a profile you can reuse.",
                    "Сохраните провайдера, модель и глубину анализа в профиле. Его можно выбрать для любого действия AI.",
                ), p).into_any_element(),
                div().flex().child(add).into_any_element(),
            ],
        );
    };
    if view.editing_ai_profile.as_ref() != Some(&active.id) {
        view.editing_ai_profile = Some(active.id.clone());
        view.ai_profile_name = None;
    }
    let picker = choices(
        view,
        "ai-edit-profile",
        active.name.clone(),
        active.id.clone(),
        settings
            .ai_profiles
            .iter()
            .map(|entry| Choice::new(entry.id.clone(), entry.name.clone()))
            .collect(),
        p,
        cx,
        |root, id, _| {
            if root.settings.editing_ai_profile.as_ref() != Some(&id) {
                root.settings.editing_ai_profile = Some(id);
                root.settings.ai_profile_name = None;
            }
        },
    );
    let name = view
        .ai_profile_name
        .get_or_insert_with(|| {
            Field::new(
                active.name.clone(),
                t("Profile name", "Название профиля"),
                false,
                cx,
                |root, event, cx| match event {
                    TextInputEvent::Changed => cx.notify(),
                    TextInputEvent::Submit => save_name(root, cx),
                },
            )
        })
        .input
        .clone();
    let proposed = name.read(cx).value().trim();
    let valid = name_available(settings, &active.id, proposed);
    let changed = proposed != active.name;
    let save = command(
        view,
        "ai-save-profile-name",
        t("Rename", "Переименовать"),
        ButtonKind::Normal,
        p,
        cx,
        |root, _, cx| save_name(root, cx),
    )
    .when(!changed || !valid, |button| button.opacity(0.45));
    let remove = command(
        view,
        "ai-remove-profile",
        t("Delete profile", "Удалить профиль"),
        ButtonKind::Normal,
        p,
        cx,
        {
            let id = active.id.clone();
            move |root, _, cx| {
                root.state.update_settings(|s| s.remove_ai_profile(&id));
                root.settings.editing_ai_profile = None;
                root.settings.ai_profile_name = None;
                root.settings.choices.close();
                cx.notify();
            }
        },
    );
    let mut rows = vec![
        div().flex().child(add).into_any_element(),
        row(t("Edit profile", "Редактировать профиль"), picker).into_any_element(),
        row(
            t("Name", "Название"),
            div()
                .w(px(250.))
                .max_w_full()
                .min_w_0()
                .debug_selector(|| "ai-profile-name".into())
                .child(name),
        )
        .into_any_element(),
    ];
    if changed && !valid {
        rows.push(
            note(
                t(
                    "Use a unique name from 1 to 80 characters.",
                    "Укажите уникальное название длиной от 1 до 80 символов.",
                ),
                p,
            )
            .text_color(p.danger)
            .into_any_element(),
        );
    }
    rows.push(div().flex().child(save).into_any_element());
    rows.extend(profile_rows(
        view,
        state,
        cwd,
        ProfileEditor::Saved(active.id.clone()),
        &active.profile,
        p,
        cx,
    ));
    rows.push(div().flex().child(remove).into_any_element());
    section(title, p, rows)
}

fn name_available(settings: &AppSettings, id: &str, name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 80 && {
        let folded = name.to_lowercase();
        !settings
            .ai_profiles
            .iter()
            .any(|entry| entry.id != id && entry.name.to_lowercase() == folded)
    }
}

fn save_name(root: &mut Root, cx: &mut Cx<'_>) {
    let (Some(id), Some(field)) = (
        &root.settings.editing_ai_profile,
        &root.settings.ai_profile_name,
    ) else {
        return;
    };
    let name = field.input.read(cx).value().trim().to_owned();
    root.state.update_settings(|s| {
        if name_available(s, id, &name) {
            if let Some(entry) = s.ai_profiles.iter_mut().find(|entry| &entry.id == id) {
                entry.name = name;
            }
        }
    });
    cx.notify();
}
