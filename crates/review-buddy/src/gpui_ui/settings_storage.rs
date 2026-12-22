use gpui::{div, prelude::*, px, Div};
use review_buddy_core::{
    git::storage::{
        CleanupItemKind, CleanupSkipReason, StorageUsage, MAX_STORAGE_REPO_LIMIT_BYTES,
        MAX_STORAGE_RETENTION_DAYS, MIN_STORAGE_REPO_LIMIT_BYTES, MIN_STORAGE_RETENTION_DAYS,
    },
    persistence::AppSettings,
};

use crate::storage::{CleanupTrigger, StorageCleanupOutcome};

use super::{
    command, form,
    i18n::{plural, t},
    note, row, section, stepper, toggle, ButtonKind, Cx, Palette, SettingsView,
};

const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;

fn retention_days(s: &AppSettings) -> f64 {
    f64::from(s.storage_retention_days)
}

fn set_retention_days(s: &mut AppSettings, value: f64) {
    s.storage_retention_days =
        (value.round() as u32).clamp(MIN_STORAGE_RETENTION_DAYS, MAX_STORAGE_RETENTION_DAYS);
}

fn repo_limit_gb(s: &AppSettings) -> f64 {
    s.storage_repo_limit_bytes as f64 / BYTES_PER_GB
}

fn set_repo_limit_gb(s: &mut AppSettings, value: f64) {
    let bytes = (value * BYTES_PER_GB).round().max(0.0) as u64;
    s.storage_repo_limit_bytes =
        bytes.clamp(MIN_STORAGE_REPO_LIMIT_BYTES, MAX_STORAGE_REPO_LIMIT_BYTES);
}

pub(super) fn format_bytes(bytes: u64) -> String {
    let units: [&str; 5] = if super::i18n::is_russian() {
        ["Б", "КБ", "МБ", "ГБ", "ТБ"]
    } else {
        ["B", "KB", "MB", "GB", "TB"]
    };
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", units[unit])
    } else if value >= 100.0 {
        format!("{value:.0} {}", units[unit])
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

fn skip_reason(reason: CleanupSkipReason) -> &'static str {
    match reason {
        CleanupSkipReason::Active => t(
            "in use by an open PR or operation",
            "используется открытым PR или операцией",
        ),
        CleanupSkipReason::Recent => t("used recently", "использовалась недавно"),
        CleanupSkipReason::Dirty => t(
            "uncommitted or untracked changes",
            "есть незакоммиченные или неотслеживаемые изменения",
        ),
        CleanupSkipReason::UnsafeCheckout => t(
            "Git could not confirm it is disposable",
            "Git не подтвердил безопасность удаления",
        ),
        CleanupSkipReason::LocalCommits => t("unpushed commits", "есть неотправленные коммиты"),
        CleanupSkipReason::MissingHead => {
            t("the PR head was not fetched", "голова PR не загружена")
        }
        CleanupSkipReason::NotManaged => t(
            "not an app-managed checkout",
            "не управляемая приложением рабочая копия",
        ),
        CleanupSkipReason::SymbolicLink => t("symbolic link", "символическая ссылка"),
        CleanupSkipReason::WorktreesPresent => t(
            "linked worktrees remain",
            "остались связанные рабочие копии",
        ),
        CleanupSkipReason::UnexpectedRefs => t("unexpected Git refs", "неожиданные ссылки Git"),
        CleanupSkipReason::UnexpectedContents => {
            t("unexpected files inside", "неожиданные файлы внутри")
        }
        CleanupSkipReason::NotBare => t("not a bare repository", "не bare-репозиторий"),
        CleanupSkipReason::Unprovenanced => t(
            "not confirmed as an app-managed cache",
            "не подтверждён как кеш приложения",
        ),
    }
}

pub(super) fn render(
    view: &mut SettingsView,
    state: &mut crate::app::AppState,
    settings: &AppSettings,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Div {
    if state.storage.usage.is_none() && !state.storage.usage_loading {
        state.refresh_storage_usage();
    }
    let usage = state.storage.usage;
    let usage_text = |value: Option<u64>| -> String {
        if let Some(bytes) = value {
            format_bytes(bytes)
        } else if state.storage.usage_loading {
            t("Scanning…", "Сканирование…").to_owned()
        } else {
            "—".to_owned()
        }
    };
    let repos = usage_text(usage.map(|u: StorageUsage| u.repos));
    let worktrees = usage_text(usage.map(|u| u.worktrees));
    let total = usage_text(usage.map(|u| u.total()));
    let sizes = section(
        t("Managed storage", "Хранилище приложения"),
        p,
        [
            row(t("Repositories", "Репозитории"), div().debug_selector(|| "storage-repos-size".into()).child(repos))
                .into_any_element(),
            row(t("Worktrees", "Рабочие копии"), div().debug_selector(|| "storage-worktrees-size".into()).child(worktrees))
                .into_any_element(),
            row(
                t("Total", "Всего"),
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .debug_selector(|| "storage-total-size".into())
                    .child(total),
            )
            .into_any_element(),
            note(
                t(
                    "Only Review Buddy's managed repositories and PR checkouts are measured. Local clones, drafts and settings are separate.",
                    "Учитываются только управляемые репозитории и рабочие копии PR. Локальные клоны, черновики и настройки считаются отдельно.",
                ),
                p,
            )
            .into_any_element(),
        ],
    );

    let retention = format!(
        "{} {}",
        settings.storage_retention_days,
        plural(
            settings.storage_retention_days as usize,
            "day",
            "days",
            "день",
            "дня",
            "дней",
        )
    );
    let automation = section(
        t("Automatic cleanup", "Автоматическая очистка"),
        p,
        [
            toggle(
                view,
                "storage-auto-cleanup",
                t("Clean up unused copies automatically", "Очищать неиспользуемые копии автоматически"),
                settings.storage_auto_cleanup,
                p,
                cx,
                |s, value| s.storage_auto_cleanup = value,
            )
            .into_any_element(),
            row(
                t("Keep unused checkouts for", "Хранить неиспользуемые копии"),
                stepper(
                    view,
                    "storage-retention-days",
                    retention,
                    f64::from(MIN_STORAGE_RETENTION_DAYS)..=f64::from(MAX_STORAGE_RETENTION_DAYS),
                    1.0,
                    retention_days,
                    set_retention_days,
                    settings,
                    p,
                    cx,
                ),
            )
            .into_any_element(),
            row(
                t("Repository cache limit", "Лимит кеша репозиториев"),
                stepper(
                    view,
                    "storage-repo-limit",
                    format_bytes(settings.storage_repo_limit_bytes),
                    0.5..=100.0,
                    0.5,
                    repo_limit_gb,
                    set_repo_limit_gb,
                    settings,
                    p,
                    cx,
                ),
            )
            .into_any_element(),
            note(
                t(
                    "Review Buddy checks for expired copies at startup and when a PR leaves the cache. If the cache exceeds the limit, it removes eligible repositories starting with the oldest.",
                    "Review Buddy проверяет срок хранения при запуске и при выгрузке PR из памяти. Если кеш превышает лимит, очистка начинается с самых старых копий репозиториев.",
                ),
                p,
            )
            .into_any_element(),
        ],
    );

    let mut manual_rows = Vec::new();
    if state.storage.cleanup_running {
        manual_rows.push(
            note(
                t("Cleaning in the background…", "Очистка выполняется в фоне…"),
                p,
            )
            .into_any_element(),
        );
    } else if view.storage_confirm {
        manual_rows.push(
            note(
                t(
                    "Cleanup removes unused PR checkouts regardless of age and repository caches only above the limit. Dirty checkouts, unpushed commits, active PRs, drafts and files outside managed storage are kept.",
                    "Review Buddy удалит неактивные рабочие копии независимо от срока хранения. Кеши репозиториев удалит только при превышении лимита. Открытые PR, локальные изменения, неотправленные коммиты и черновики сохранятся.",
                ),
                p,
            )
            .into_any_element(),
        );
        manual_rows.push(
            div()
                .flex()
                .gap_2()
                .child(command(
                    view,
                    "storage-cleanup-cancel",
                    t("Cancel", "Отмена"),
                    ButtonKind::Normal,
                    p,
                    cx,
                    |root, _, cx| {
                        root.settings.storage_confirm = false;
                        cx.notify();
                    },
                ))
                .child(command(
                    view,
                    "storage-cleanup-confirm",
                    t("Clean up", "Очистить"),
                    ButtonKind::Primary,
                    p,
                    cx,
                    |root, _, cx| {
                        root.settings.storage_confirm = false;
                        root.state.start_storage_cleanup(CleanupTrigger::Manual);
                        cx.notify();
                    },
                ))
                .into_any_element(),
        );
    } else {
        manual_rows.push(
            div()
                .flex()
                .gap_2()
                .child(
                    command(
                        view,
                        "storage-cleanup",
                        t("Clean up now…", "Очистить сейчас…"),
                        ButtonKind::Normal,
                        p,
                        cx,
                        |root, _, cx| {
                            root.settings.storage_confirm = true;
                            cx.notify();
                        },
                    )
                    .debug_selector(|| "storage-cleanup".into()),
                )
                .into_any_element(),
        );
    }
    manual_rows.extend(cleanup_details(state, p));
    let cleanup = section(t("Manual cleanup", "Ручная очистка"), p, manual_rows);

    form().child(sizes).child(automation).child(cleanup)
}

fn cleanup_details(state: &crate::app::AppState, p: Palette) -> Vec<gpui::AnyElement> {
    use gpui::IntoElement;

    let mut rows = Vec::new();
    if let Some(error) = &state.storage.cleanup_error {
        rows.push(
            note(
                format!(
                    "{}: {error}",
                    t("Cleanup failed", "Не удалось выполнить очистку")
                ),
                p,
            )
            .text_color(p.danger)
            .into_any_element(),
        );
    }
    let Some(StorageCleanupOutcome { trigger, report }) = &state.storage.last_cleanup else {
        return rows;
    };
    if state.storage.cleanup_running {
        return rows;
    }
    let worktrees = report.removed_of(CleanupItemKind::Worktree);
    let repos = report.removed_of(CleanupItemKind::Repository);
    let freed = format_bytes(report.freed_bytes());
    let source = match trigger {
        CleanupTrigger::Manual => t("Manual cleanup", "Ручная очистка"),
        CleanupTrigger::Launch => t("Startup cleanup", "Очистка при запуске"),
        CleanupTrigger::PrClosed => t("Background cleanup", "Фоновая очистка"),
    };
    let summary = if worktrees == 0 && repos == 0 && report.errors.is_empty() {
        format!(
            "{source}: {}",
            t("nothing removable was found.", "удалять нечего.")
        )
    } else {
        let copies = t("Worktrees removed", "Удалено рабочих копий");
        let caches = t("repository caches removed", "удалено кешей репозиториев");
        let saved = t("freed", "освобождено");
        format!("{source}. {copies}: {worktrees}, {caches}: {repos}, {saved}: {freed}.")
    };
    rows.push(
        div()
            .debug_selector(|| "storage-cleanup-summary".into())
            .text_size(px(12.))
            .line_height(px(17.))
            .child(summary)
            .into_any_element(),
    );
    if !report.skipped.is_empty() {
        rows.push(
            div()
                .debug_selector(|| "storage-cleanup-skipped".into())
                .flex()
                .flex_col()
                .gap_0p5()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(p.muted)
                .child(t("Kept files:", "Сохранённые файлы:"))
                .children(report.skipped.iter().map(|skip| {
                    div().whitespace_normal().child(format!(
                        "{} — {}",
                        skip.path.display(),
                        skip_reason(skip.reason)
                    ))
                }))
                .into_any_element(),
        );
    }
    if !report.errors.is_empty() {
        rows.push(
            div()
                .debug_selector(|| "storage-cleanup-errors".into())
                .flex()
                .flex_col()
                .gap_0p5()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(p.danger)
                .child(t("Errors:", "Ошибки:"))
                .children(report.errors.iter().map(|error| {
                    div().whitespace_normal().child(format!(
                        "{} — {}",
                        error.path.display(),
                        error.message
                    ))
                }))
                .into_any_element(),
        );
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes_in_binary_units() {
        super::super::i18n::set_language(review_buddy_core::language::Language::English);
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5.0 GB");
        super::super::i18n::set_language(review_buddy_core::language::Language::Russian);
        assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5.0 ГБ");
        super::super::i18n::set_language(review_buddy_core::language::Language::English);
    }

    #[test]
    fn setting_conversions_clamp() {
        let mut s = AppSettings::default();
        set_retention_days(&mut s, 0.0);
        assert_eq!(s.storage_retention_days, MIN_STORAGE_RETENTION_DAYS);
        set_retention_days(&mut s, 999.0);
        assert_eq!(s.storage_retention_days, MAX_STORAGE_RETENTION_DAYS);
        set_repo_limit_gb(&mut s, 0.0);
        assert_eq!(s.storage_repo_limit_bytes, MIN_STORAGE_REPO_LIMIT_BYTES);
        set_repo_limit_gb(&mut s, 999.0);
        assert_eq!(s.storage_repo_limit_bytes, MAX_STORAGE_REPO_LIMIT_BYTES);
        set_repo_limit_gb(&mut s, 5.0);
        assert_eq!(s.storage_repo_limit_bytes, 5 * 1024 * 1024 * 1024);
    }
}
