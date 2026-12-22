use gpui::prelude::FluentBuilder;
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, Mutex},
};

use gpui::{
    div, px, AnyElement, AppContext, Context, Div, Entity, Focusable, InteractiveElement,
    IntoElement, ParentElement, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window,
};
use review_buddy_core::{
    ai::{Action, Effort, Profile, ProfileChoice, Provider},
    diff::layout::DiffViewMode,
    language::{AiResponseLanguage, InterfaceLanguage},
    persistence::{AppSettings, CODE_LINE_HEIGHT_RANGE, CODE_SIZE_RANGE},
};

use crate::{app::AppState, services::Catalog as ModelCatalog};

use super::{
    ai::profiles::{preset_options, PresetSelection},
    controls::{button, ButtonKind, Palette, TextInput, TextInputEvent},
    i18n::{self, plural, t},
    shell::ReviewBuddyWindow as Root,
};
#[path = "settings_font.rs"]
pub(crate) mod font;
#[path = "settings_input.rs"]
pub(super) mod input;
#[path = "settings_theme.rs"]
mod theme;
#[path = "settings_ai_profiles.rs"]
mod ai_profiles;
#[path = "settings_storage.rs"]
mod storage;
use font::{Catalog, CodeTypography, SYSTEM};
use input::{choices, command, model_choices, note, row, section, Choice, ChoiceView, Cx};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Review,
    Accounts,
    Ai,
    Repositories,
    Storage,
}

impl Tab {
    fn id(self) -> &'static str {
        match self {
            Self::Review => "Review",
            Self::Accounts => "Accounts",
            Self::Ai => "AI",
            Self::Repositories => "Repositories",
            Self::Storage => "Storage",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Review => t("Review", "Ревью"),
            Self::Accounts => t("Accounts", "Аккаунты"),
            Self::Ai => "AI",
            Self::Repositories => t("Repositories", "Репозитории"),
            Self::Storage => t("Storage", "Хранилище"),
        }
    }
}

pub(crate) struct SettingsView {
    tab: Tab,
    scroll: ScrollHandle,
    choices: ChoiceView,
    accounts: Accounts,
    new_repo: Option<Field>,
    repo_error: Option<RepoError>,
    clone_edit: Option<CloneEdit>,
    theme_import_notice: Option<theme::Notice>,
    editing_ai_profile: Option<String>,
    ai_profile_name: Option<Field>,
    storage_confirm: bool,
}

impl Default for SettingsView {
    fn default() -> Self {
        Self::new(Arc::new(OsAccounts))
    }
}

impl SettingsView {
    pub(crate) fn synthetic() -> Self {
        Self::new(Arc::new(SyntheticAccounts::default()))
    }

    fn new(backend: Arc<dyn AccountStore>) -> Self {
        Self {
            tab: Tab::default(),
            scroll: ScrollHandle::new(),
            choices: ChoiceView::default(),
            accounts: Accounts {
                backend,
                field: None,
                status: None,
                saving: false,
                result: None,
            },
            new_repo: None,
            repo_error: None,
            clone_edit: None,
            theme_import_notice: None,
            editing_ai_profile: None,
            ai_profile_name: None,
            storage_confirm: false,
        }
    }

    pub(crate) fn select_ai_tab(&mut self) {
        self.select_tab(Tab::Ai);
    }

    fn select_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.scroll = ScrollHandle::new();
        self.choices.close();
        if tab != Tab::Storage {
            self.storage_confirm = false;
        }
    }
}

#[derive(Clone)]
enum ProfileEditor {
    Default,
    Action(Action),
    Saved(String),
}

pub(crate) fn render(
    view: &mut SettingsView,
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    let p = Palette::for_window(window);
    let nav = div()
        .flex()
        .flex_wrap()
        .gap_1()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(p.border)
        .children(
            [Tab::Review, Tab::Accounts, Tab::Ai, Tab::Repositories, Tab::Storage].map(|tab| {
                let kind = if tab == view.tab {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Normal
                };
                command(
                    view,
                    tab.id(),
                    tab.label(),
                    kind,
                    p,
                    cx,
                    move |root, _, cx| {
                        root.settings.select_tab(tab);
                        if tab == Tab::Storage && !root.state.storage.usage_loading {
                            root.state.storage.usage = None;
                        }
                        cx.notify();
                    },
                )
            }),
        );
    let settings = state.services.settings();
    let content = match view.tab {
        Tab::Review => review_tab(view, &settings, window, p, cx),
        Tab::Accounts => accounts_tab(view, p, cx),
        Tab::Ai => ai_tab(view, state, &settings, p, cx),
        Tab::Repositories => repos_tab(view, &settings, p, cx),
        Tab::Storage => storage::render(view, state, &settings, p, cx),
    }
    // Measure wrapped text at the same width the form will use for painting.
    .w(window.viewport_size().width.min(px(580.)));
    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h_0()
        .bg(p.bg)
        .text_color(p.text)
        .font_family(".SystemUIFont")
        .text_size(px(13.))
        .line_height(px(19.))
        .child(nav)
        .child(
            div()
                .id("settings-scroll")
                .track_scroll(&view.scroll)
                .overflow_y_scroll()
                .min_h_0()
                .flex_1()
                .when(view.choices.is_open(), |scroll| {
                    scroll.on_scroll(cx.listener(|root, _, _, cx| {
                        if root.settings.choices.close() {
                            cx.notify();
                        }
                    }))
                })
                .child(content),
        )
        .into_any_element()
}

fn form() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .mx_auto()
        .p_4()
}

fn review_tab(
    view: &mut SettingsView,
    s: &AppSettings,
    window: &Window,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Div {
    use InterfaceLanguage::*;
    let languages = [
        (System, t("System", "Язык системы")),
        (English, "English"),
        (Russian, "Русский"),
    ];
    let language = row(
        t("Interface language", "Язык интерфейса"),
        language_choices(
            view,
            "interface-language",
            s.interface_language,
            languages,
            p,
            cx,
            |s, value| {
                s.interface_language = value;
            },
        ),
    );
    let catalog = Catalog::installed();
    let saved_face = s.code_font_face.as_deref();
    let saved_style = s.code_font_style.as_deref();
    let family = catalog
        .family(saved_face)
        .or_else(|| font::system_catalog_family(window));
    let style = saved_style.unwrap_or_else(|| font::default_style(family, window));
    let (typography, limit) = CodeTypography::resolve(s, window);
    let mut font_rows = vec![
        row(
            t("Face", "Гарнитура"),
            choices(
                view,
                "code-face",
                saved_face
                    .unwrap_or(t(SYSTEM, "Системный шрифт"))
                    .to_owned(),
                s.code_font_face.clone(),
                std::iter::once(Choice::new(None, t(SYSTEM, "Системный шрифт")))
                    .chain(catalog.families().map(|name| {
                        let item = Choice::new(Some(name.to_owned()), name.to_owned());
                        if catalog
                            .styles(Some(name))
                            .any(|style| font::style_is_selectable(Some(name), style, window))
                        {
                            item
                        } else {
                            item.unavailable()
                        }
                    }))
                    .collect(),
                p,
                cx,
                |root, family, cx| {
                    root.state.update_settings(|s| {
                        if s.code_font_face != family {
                            s.code_font_face = family;
                            s.code_font_style = None;
                        }
                    });
                    cx.notify();
                },
            ),
        )
        .into_any_element(),
        row(
            t("Style", "Начертание"),
            choices(
                view,
                "code-style",
                style.to_owned(),
                style.to_owned(),
                catalog
                    .styles(family)
                    .map(|name| {
                        if font::style_is_selectable(family, name, window) {
                            Choice::new(name.to_owned(), name.to_owned())
                        } else {
                            Choice::new(
                                name.to_owned(),
                                format!("{name} ({})", t("unavailable", "недоступно")),
                            )
                            .unavailable()
                        }
                    })
                    .collect(),
                p,
                cx,
                move |root, style, cx| {
                    root.state.update_settings(|s| {
                        s.code_font_face = Catalog::installed()
                            .family(s.code_font_face.as_deref())
                            .map(str::to_owned);
                        s.code_font_style = Some(style);
                    });
                    cx.notify();
                },
            ),
        )
        .into_any_element(),
        row(
            t("Size", "Размер"),
            stepper(
                view,
                "code-size",
                format!("{:.1} {}", s.code_size(), t("pt", "пт")),
                CODE_SIZE_RANGE,
                0.5,
                AppSettings::code_size,
                |s, value| s.font_size = value,
                s,
                p,
                cx,
            ),
        )
        .into_any_element(),
        row(
            t("Line height", "Высота строки"),
            stepper(
                view,
                "code-spacing",
                format!("{:.2}×", s.code_spacing()),
                CODE_LINE_HEIGHT_RANGE,
                0.05,
                AppSettings::code_spacing,
                |s, value| s.code_line_height = value,
                s,
                p,
                cx,
            ),
        )
        .into_any_element(),
    ];
    font_rows.extend(theme::rows(view, s, typography, p, cx));
    if let Some(limit) = limit {
        font_rows.push(note(limit.message(), p).into_any_element());
    } else if catalog.styles(family).any(|style| {
        catalog
            .exact_face(family, style)
            .is_some_and(|face| !face.coords.is_empty())
    }) {
        font_rows.push(
            note(
                t("GPUI cannot apply the axis values of a named variable style.", "GPUI не поддерживает параметры именованных начертаний вариативных шрифтов."),
                p,
            )
            .into_any_element(),
        );
    }

    form()
        .child(section(
            t("Language", "Язык"),
            p,
            [
                language.into_any_element(),
                note(t(
                    "System uses the first supported language in your system preferences, or English if none match.",
                    "Если ни один системный язык не поддерживается, приложение использует английский.",
                ), p).into_any_element(),
            ],
        ))
        .child(section(t("Code", "Код"), p, font_rows))
        .child(section(
            t("Automation", "Автоматизация"),
            p,
            [
                toggle(
                    view,
                    "auto-summary",
                    t("Summarize pull requests when opened", "Создавать сводку при открытии PR"),
                    s.auto_summarize,
                    p,
                    cx,
                    |s, value| {
                        s.auto_summarize = value;
                    },
                )
                .into_any_element(),
                row(
                    t("Auto pre-review up to", "Предварительная проверка до"),
                    stepper(
                        view,
                        "auto-pre-review",
                        if s.auto_pre_review_max_lines == 0 {
                            t("Off", "Выкл.").to_owned()
                        } else {
                            changed_lines(s.auto_pre_review_max_lines)
                        },
                        0.0..=5000.0,
                        100.0,
                        |s| s.auto_pre_review_max_lines as f64,
                        |s, value| s.auto_pre_review_max_lines = value as i64,
                        s,
                        p,
                        cx,
                    ),
                )
                .into_any_element(),
            ],
        ))
        .child(section(
            t("Diff", "Изменения"),
            p,
            [
                row(
                    t("Default view", "Вид по умолчанию"),
                    choices(
                        view,
                        "diff-mode",
                        match s.view_mode {
                            DiffViewMode::Split => t("Split", "Раздельный"),
                            DiffViewMode::Unified => t("Unified", "Совмещённый"),
                        },
                        s.view_mode,
                        vec![
                            Choice::new(DiffViewMode::Unified, t("Unified", "Совмещённый")),
                            Choice::new(DiffViewMode::Split, t("Split", "Раздельный")),
                        ],
                        p,
                        cx,
                        |root, mode, cx| {
                            root.state.update_settings(|s| s.view_mode = mode);
                            cx.notify();
                        },
                    ),
                )
                .into_any_element(),
                row(
                    t("Collapse files above", "Сворачивать файлы, если больше"),
                    stepper(
                        view,
                        "diff-collapse",
                        changed_lines(s.large_file_threshold),
                        200.0..=20000.0,
                        200.0,
                        |s| s.large_file_threshold as f64,
                        |s, value| s.large_file_threshold = value as i64,
                        s,
                        p,
                        cx,
                    ),
                )
                .into_any_element(),
                toggle(
                    view,
                    "diff-whitespace",
                    t("Ignore whitespace changes", "Игнорировать изменения пробелов"),
                    s.hide_whitespace,
                    p,
                    cx,
                    |s, value| {
                        s.hide_whitespace = value;
                    },
                )
                .into_any_element(),
            ],
        ))
        .child(section(
            t("Notifications", "Уведомления"),
            p,
            [toggle(
                view,
                "review-notifications",
                t("Notify me about new review requests", "Уведомлять о новых запросах на ревью"),
                s.notify_on_review_requests,
                p,
                cx,
                |s, value| s.notify_on_review_requests = value,
            )
            .into_any_element()],
        ))
}

fn changed_lines(n: i64) -> String {
    let lines = plural(
        n.max(0) as usize,
        "changed lines",
        "changed lines",
        "изменённая строка",
        "изменённые строки",
        "изменённых строк",
    );
    format!("{n} {lines}")
}

fn language_choices<T: Copy + PartialEq + 'static, const N: usize>(
    view: &mut SettingsView,
    id: &'static str,
    selected: T,
    options: [(T, &'static str); N],
    p: Palette,
    cx: &mut Cx<'_>,
    edit: impl Fn(&mut AppSettings, T) + Copy + 'static,
) -> Div {
    choices(
        view,
        id,
        options
            .iter()
            .find(|(value, _)| *value == selected)
            .unwrap()
            .1,
        selected,
        options
            .into_iter()
            .map(|(value, label)| Choice::new(value, label))
            .collect(),
        p,
        cx,
        move |root, value, _| root.state.update_settings(|s| edit(s, value)),
    )
}

fn toggle(
    view: &mut SettingsView,
    id: &'static str,
    label: &'static str,
    value: bool,
    p: Palette,
    cx: &mut Cx<'_>,
    set: impl Fn(&mut AppSettings, bool) + Clone + 'static,
) -> Div {
    row(
        label,
        command(
            view,
            id,
            if value {
                t("On", "Вкл.")
            } else {
                t("Off", "Выкл.")
            },
            if value {
                ButtonKind::Selected
            } else {
                ButtonKind::Normal
            },
            p,
            cx,
            move |root, _, cx| {
                root.state.update_settings(|s| set(s, !value));
                cx.notify();
            },
        )
        .w(px(52.)),
    )
}

fn stepper(
    view: &mut SettingsView,
    id: &'static str,
    value: String,
    range: std::ops::RangeInclusive<f64>,
    step: f64,
    get: fn(&AppSettings) -> f64,
    set: fn(&mut AppSettings, f64),
    settings: &AppSettings,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Div {
    let min = *range.start();
    let max = *range.end();
    let display = get(settings);
    let mut button_for = |suffix, label, delta: f64, enabled| {
        let id = format!("{id}-{suffix}");
        if enabled {
            command(
                view,
                id,
                label,
                ButtonKind::Normal,
                p,
                cx,
                move |root, _, cx| {
                    root.state.update_settings(|s| {
                        let next = ((get(s) + delta) * 100.0).round() / 100.0;
                        set(s, next.clamp(min, max));
                    });
                    cx.notify();
                },
            )
        } else {
            button(SharedString::from(id), label, ButtonKind::Normal, p)
                .tab_stop(false)
                .opacity(0.45)
        }
        .w(px(28.))
    };
    div()
        .flex()
        .gap_1()
        .items_center()
        .child(div().px_2().child(value))
        .child(button_for("decrease", "−", -step, display > min))
        .child(button_for("increase", "+", step, display < max))
}

struct Field {
    input: Entity<TextInput>,
    _subscription: Subscription,
}

impl Field {
    fn new(
        value: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        masked: bool,
        cx: &mut Cx<'_>,
        mut event: impl FnMut(&mut Root, &TextInputEvent, &mut Cx<'_>) + 'static,
    ) -> Self {
        let input = cx.new(|cx| {
            let input = TextInput::new(value, placeholder, cx);
            if masked {
                input.masked()
            } else {
                input
            }
        });
        let subscription = cx.subscribe(&input, move |root, _, evt, cx| event(root, evt, cx));
        Self {
            input,
            _subscription: subscription,
        }
    }
}

struct AccountStatus {
    cli: CliStatus,
    token_stored: bool,
}

enum CliStatus {
    Synthetic,
    #[cfg(not(test))]
    NotInstalled,
    #[cfg(not(test))]
    NotLoggedIn,
    LoggedIn(String),
}

impl CliStatus {
    fn caption(&self) -> &str {
        match self {
            Self::Synthetic => t(
                "Not used in synthetic mode",
                "Не используется в тестовом режиме",
            ),
            #[cfg(not(test))]
            Self::NotInstalled => t("Not installed", "Не установлен"),
            #[cfg(not(test))]
            Self::NotLoggedIn => t(
                "Not logged in. Run gh auth login.",
                "Вход не выполнен. Запустите gh auth login.",
            ),
            Self::LoggedIn(output) => output,
        }
    }
}

trait AccountStore: Send + Sync {
    fn inspect(&self) -> AccountStatus;
    fn save(&self, value: &str) -> bool;

    fn is_synthetic(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct SyntheticAccounts {
    token: Mutex<String>,
}

impl AccountStore for SyntheticAccounts {
    fn inspect(&self) -> AccountStatus {
        AccountStatus {
            cli: CliStatus::Synthetic,
            token_stored: !self.token.lock().unwrap().is_empty(),
        }
    }

    fn save(&self, value: &str) -> bool {
        *self.token.lock().unwrap() = value.to_owned();
        true
    }

    fn is_synthetic(&self) -> bool {
        true
    }
}

struct OsAccounts;

#[cfg(not(test))]
impl AccountStore for OsAccounts {
    fn inspect(&self) -> AccountStatus {
        use review_buddy_core::{git::process::ToolLocator, support::keychain::Keychain};
        let cli = ToolLocator::find("gh")
            .and_then(|gh| {
                std::process::Command::new(gh)
                    .args(["auth", "status"])
                    .output()
                    .ok()
            })
            .map_or_else(
                || CliStatus::NotInstalled,
                |out| {
                    let text = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    text.lines()
                        .find(|line| line.contains("Logged in"))
                        .map(|line| {
                            CliStatus::LoggedIn(
                                line.trim()
                                    .trim_start_matches(|c: char| !c.is_alphanumeric())
                                    .to_owned(),
                            )
                        })
                        .unwrap_or(CliStatus::NotLoggedIn)
                },
            );
        AccountStatus {
            cli,
            token_stored: Keychain::read("github-pat").is_some(),
        }
    }

    fn save(&self, value: &str) -> bool {
        review_buddy_core::support::keychain::Keychain::write("github-pat", value)
    }
}

#[cfg(test)]
impl AccountStore for OsAccounts {
    fn inspect(&self) -> AccountStatus {
        AccountStatus {
            cli: CliStatus::LoggedIn("Logged in to github.com account octocat".into()),
            token_stored: false,
        }
    }

    fn save(&self, _: &str) -> bool {
        true
    }
}

struct Accounts {
    backend: Arc<dyn AccountStore>,
    field: Option<Field>,
    status: Option<AccountStatus>,
    saving: bool,
    result: Option<bool>,
}

fn accounts_tab(view: &mut SettingsView, p: Palette, cx: &mut Cx<'_>) -> Div {
    let accounts = &mut view.accounts;
    let placeholder = t("Paste a token", "Вставьте токен");
    let field = accounts
        .field
        .get_or_insert_with(|| {
            let backend = accounts.backend.clone();
            cx.spawn(async move |root, cx| {
                let status = cx
                    .background_executor()
                    .spawn(async move { backend.inspect() })
                    .await;
                let _ = root.update(cx, |root, cx| {
                    root.settings.accounts.status = Some(status);
                    cx.notify();
                });
            })
            .detach();
            Field::new("", placeholder, true, cx, |root, event, cx| match event {
                TextInputEvent::Changed => {
                    root.settings.accounts.result = None;
                    cx.notify();
                }
                TextInputEvent::Submit => save_token(root, false, cx),
            })
        })
        .input
        .clone();
    field.update(cx, |field, cx| field.set_placeholder(placeholder, cx));
    let mut buttons = div().flex().flex_wrap().gap_2();
    let enabled =
        !accounts.saving && accounts.status.is_some() && !field.read(cx).value().trim().is_empty();
    let stored = accounts
        .status
        .as_ref()
        .is_some_and(|status| status.token_stored);
    let status = accounts
        .status
        .as_ref()
        .map(|status| status.cli.caption().to_owned());
    let synthetic = accounts.backend.is_synthetic();
    let result = accounts.result;
    let saving = accounts.saving;
    buttons = buttons.child(if enabled {
        command(
            view,
            "save-token",
            t("Save token", "Сохранить токен"),
            ButtonKind::Primary,
            p,
            cx,
            |root, _, cx| save_token(root, false, cx),
        )
    } else {
        button(
            "save-token",
            if saving {
                t("Saving…", "Сохранение…")
            } else {
                t("Save token", "Сохранить токен")
            },
            ButtonKind::Normal,
            p,
        )
        .tab_stop(false)
        .opacity(0.45)
    });
    if stored && !saving {
        buttons = buttons.child(command(
            view,
            "remove-token",
            t("Remove token", "Удалить токен"),
            ButtonKind::Normal,
            p,
            cx,
            |root, _, cx| {
                save_token(root, true, cx);
            },
        ));
    }
    let message = match result {
        Some(true) if synthetic && stored => Some(t(
            "Token saved for this session.",
            "Токен сохранён до конца сеанса.",
        )),
        Some(true) if synthetic => Some(t("Session token removed.", "Токен сеанса удалён.")),
        Some(false) if synthetic => Some(t(
            "Couldn't update the session token.",
            "Не удалось обновить токен сеанса.",
        )),
        None if synthetic && stored => Some(t(
            "A token is stored for this session.",
            "Токен хранится до конца сеанса.",
        )),
        Some(true) if stored => Some(t(
            "Token saved to Keychain.",
            "Токен сохранён в «Связке ключей».",
        )),
        Some(true) => Some(t(
            "Token removed. Review Buddy now uses GitHub CLI.",
            "Токен удалён. Теперь Review Buddy использует GitHub CLI.",
        )),
        Some(false) => Some(t(
            "Couldn't update the Keychain.",
            "Не удалось обновить «Связку ключей».",
        )),
        None if stored => Some(t(
            "A token is stored in Keychain.",
            "Токен хранится в «Связке ключей».",
        )),
        None => None,
    };
    let mut rows = vec![
        div()
            .flex()
            .items_start()
            .gap_3()
            .py_1()
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .child("GitHub CLI"),
            )
            .child(
                note(
                    status.unwrap_or_else(|| t("Checking…", "Проверка…").into()),
                    p,
                )
                .w_auto()
                .flex_1()
                .pt(px(1.))
                .debug_selector(|| "github-cli-status".into()),
            )
            .into_any_element(),
        row(
            t("Personal access token", "Персональный токен доступа"),
            div().w(px(250.)).max_w_full().child(field),
        )
        .debug_selector(|| "github-token-row".into())
        .into_any_element(),
        note(
            if synthetic {
                t(
                    "The token stays in memory. It is not sent to GitHub.",
                    "Токен остаётся в памяти. Приложение не отправляет его в GitHub.",
                )
            } else {
                t(
                    "A saved token takes priority for the GitHub API and HTTPS Git.",
                    "Приложение использует сохранённый токен для GitHub API и Git по HTTPS.",
                )
            },
            p,
        )
        .into_any_element(),
        buttons.into_any_element(),
    ];
    if let Some(message) = message {
        rows.push(
            note(message, p)
                .when(result == Some(false), |el| el.text_color(p.danger))
                .into_any_element(),
        );
    }
    form().child(section("GitHub", p, rows))
}

fn save_token(root: &mut Root, remove: bool, cx: &mut Cx<'_>) {
    let accounts = &mut root.settings.accounts;
    if accounts.saving || accounts.status.is_none() {
        return;
    }
    let Some(field) = accounts.field.as_ref().map(|field| field.input.clone()) else {
        return;
    };
    let value = if remove {
        String::new()
    } else {
        field.read(cx).value().trim().to_owned()
    };
    if value.is_empty() && !remove {
        return;
    }
    accounts.saving = true;
    accounts.result = None;
    cx.notify();
    let backend = accounts.backend.clone();
    let stored = !value.is_empty();
    cx.spawn(async move |root, cx| {
        let (saved, value) = cx
            .background_executor()
            .spawn(async move { (backend.save(&value), value) })
            .await;
        let _ = root.update(cx, |root, cx| {
            if saved {
                if let Some(status) = &mut root.settings.accounts.status {
                    status.token_stored = stored;
                }
                if stored && field.read(cx).value().trim() == value {
                    field.update(cx, |field, cx| field.set_value("", cx));
                }
            }
            root.settings.accounts.saving = false;
            root.settings.accounts.result = Some(saved);
            cx.notify();
        });
    })
    .detach();
}

struct CloneEdit {
    repo: String,
    field: Field,
    invalid_path: bool,
}

#[derive(Clone, Copy)]
enum RepoError {
    Invalid,
    AlreadyPinned,
}

fn repos_tab(view: &mut SettingsView, s: &AppSettings, p: Palette, cx: &mut Cx<'_>) -> Div {
    let entry = view
        .new_repo
        .get_or_insert_with(|| {
            Field::new("", "owner/repo", false, cx, |root, event, cx| match event {
                TextInputEvent::Changed => {
                    root.settings.repo_error = None;
                    cx.notify();
                }
                TextInputEvent::Submit => pin_repo(root, cx),
            })
        })
        .input
        .clone();
    let mut pins: Vec<_> = s
        .pinned_repos
        .iter()
        .map(|repo| {
            row(
                repo.clone(),
                command(
                    view,
                    format!("unpin-{repo}"),
                    t("Remove", "Удалить"),
                    ButtonKind::Normal,
                    p,
                    cx,
                    {
                        let repo = repo.clone();
                        move |root, _, cx| {
                            root.state
                                .update_settings(|s| s.pinned_repos.retain(|name| name != &repo));
                            if !root
                                .state
                                .services
                                .settings()
                                .repo_clones
                                .contains_key(&repo)
                                && root
                                    .settings
                                    .clone_edit
                                    .as_ref()
                                    .is_some_and(|edit| edit.repo == repo)
                            {
                                root.settings.clone_edit = None;
                            }
                            cx.notify();
                        }
                    },
                ),
            )
            .into_any_element()
        })
        .collect();
    pins.push(
        div()
            .flex()
            .gap_2()
            .items_center()
            .child(div().flex_1().min_w_0().child(entry))
            .child(command(
                view,
                "pin-repo",
                t("Add repository", "Добавить репозиторий"),
                ButtonKind::Primary,
                p,
                cx,
                |root, _, cx| pin_repo(root, cx),
            ))
            .into_any_element(),
    );
    if let Some(error) = view.repo_error {
        let caption = match error {
            RepoError::Invalid => t(
                "Enter a repository as owner/repo.",
                "Введите репозиторий в формате owner/repo.",
            ),
            RepoError::AlreadyPinned => t(
                "This repository is already pinned.",
                "Этот репозиторий уже закреплён.",
            ),
        };
        pins.push(note(caption, p).text_color(p.danger).into_any_element());
    }

    let repos: BTreeSet<_> = s.pinned_repos.iter().chain(s.repo_clones.keys()).collect();
    let mut clones = vec![note(
        t("Use a local clone to reuse its objects. Review Buddy works in a separate worktree.", "Укажите локальный клон, чтобы использовать его объекты Git. Review Buddy работает в отдельном рабочем дереве."),
        p,
    )
    .into_any_element()];
    if repos.is_empty() {
        clones.push(
            note(
                t(
                    "Pin a repository to set its clone path.",
                    "Закрепите репозиторий, чтобы указать путь к клону.",
                ),
                p,
            )
            .into_any_element(),
        );
    }
    for repo in repos {
        let saved = s.repo_clones.get(repo);
        let controls = if let Some((field, invalid_path)) = view
            .clone_edit
            .as_ref()
            .filter(|edit| &edit.repo == repo)
            .map(|edit| (edit.field.input.clone(), edit.invalid_path))
        {
            field.update(cx, |field, cx| {
                field.set_placeholder(t("/path/to/your/clone", "/путь/к/клону"), cx)
            });
            clones.push(div().pt_1().child(repo.clone()).into_any_element());
            let mut editor = div().flex().flex_col().gap_1().child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().flex_1().child(field))
                    .child(command(
                        view,
                        "save-clone-path",
                        t("Save", "Сохранить"),
                        ButtonKind::Primary,
                        p,
                        cx,
                        |root, _, cx| save_clone(root, cx),
                    ))
                    .child(command(
                        view,
                        "cancel-clone-path",
                        t("Cancel", "Отмена"),
                        ButtonKind::Normal,
                        p,
                        cx,
                        |root, _, cx| {
                            root.settings.clone_edit = None;
                            cx.notify();
                        },
                    )),
            );
            if invalid_path {
                editor = editor.child(
                    note(
                        t("That folder doesn't exist.", "Эта папка не существует."),
                        p,
                    )
                    .text_color(p.danger),
                );
            }
            editor
        } else {
            let mut buttons = div()
                .flex()
                .flex_wrap()
                .gap_1()
                .items_center()
                .child(command(
                    view,
                    format!("edit-clone-{repo}"),
                    t("Set path…", "Указать путь…"),
                    ButtonKind::Normal,
                    p,
                    cx,
                    {
                        let repo = repo.clone();
                        let value = saved.cloned().unwrap_or_default();
                        move |root, window, cx| {
                            let field = Field::new(
                                value.clone(),
                                t("/path/to/your/clone", "/путь/к/клону"),
                                false,
                                cx,
                                |root, event, cx| match event {
                                    TextInputEvent::Changed => {
                                        if let Some(edit) = &mut root.settings.clone_edit {
                                            edit.invalid_path = false;
                                        }
                                        cx.notify();
                                    }
                                    TextInputEvent::Submit => save_clone(root, cx),
                                },
                            );
                            window.focus(&field.input.focus_handle(cx), cx);
                            root.settings.clone_edit = Some(CloneEdit {
                                repo: repo.clone(),
                                field,
                                invalid_path: false,
                            });
                            cx.notify();
                        }
                    },
                ));
            if saved.is_some() {
                buttons = buttons.child(command(
                    view,
                    format!("reset-clone-{repo}"),
                    t("Use managed clone", "Использовать клон приложения"),
                    ButtonKind::Normal,
                    p,
                    cx,
                    {
                        let repo = repo.clone();
                        move |root, _, cx| {
                            root.state.update_settings(|s| {
                                s.repo_clones.remove(&repo);
                            });
                            cx.notify();
                        }
                    },
                ));
            }
            div()
                .flex()
                .flex_col()
                .child(row(repo.clone(), buttons))
                .child(
                    note(
                        saved
                            .cloned()
                            .unwrap_or_else(|| t("Managed clone", "Клон приложения").into()),
                        p,
                    )
                    .truncate(),
                )
        };
        clones.push(controls.into_any_element());
    }
    form()
        .child(section(
            t("Pinned repositories", "Закреплённые репозитории"),
            p,
            pins,
        ))
        .child(section(t("Local clones", "Локальные клоны"), p, clones))
}

fn pin_repo(root: &mut Root, cx: &mut Cx<'_>) {
    let Some(entry) = root
        .settings
        .new_repo
        .as_ref()
        .map(|field| field.input.clone())
    else {
        return;
    };
    let repo = entry.read(cx).value().trim();
    if !valid_repo(repo) {
        root.settings.repo_error = Some(RepoError::Invalid);
    } else if root
        .state
        .services
        .settings()
        .pinned_repos
        .iter()
        .any(|name| name == repo)
    {
        root.settings.repo_error = Some(RepoError::AlreadyPinned);
    } else {
        let repo = repo.to_owned();
        root.state.update_settings(|s| s.pinned_repos.push(repo));
        entry.update(cx, |input, cx| input.set_value("", cx));
        root.settings.repo_error = None;
    }
    cx.notify();
}

fn valid_repo(repo: &str) -> bool {
    repo.split_once('/').is_some_and(|(owner, name)| {
        !owner.is_empty()
            && !name.is_empty()
            && !name.contains('/')
            && !repo.contains(char::is_whitespace)
    })
}

fn save_clone(root: &mut Root, cx: &mut Cx<'_>) {
    let Some(edit) = &mut root.settings.clone_edit else {
        return;
    };
    let path = expand_tilde(edit.field.input.read(cx).value().trim());
    if Path::new(&path).is_dir() {
        let repo = edit.repo.clone();
        root.state.update_settings(|s| {
            s.repo_clones.insert(repo, path);
        });
        root.settings.clone_edit = None;
    } else {
        edit.invalid_path = true;
    }
    cx.notify();
}

fn expand_tilde(path: &str) -> String {
    match (path.strip_prefix('~'), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{home}{rest}")
        }
        _ => path.to_owned(),
    }
}

fn ai_tab(
    view: &mut SettingsView,
    state: &AppState,
    s: &AppSettings,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Div {
    use AiResponseLanguage::*;
    let languages = [
        (Automatic, t("Automatic", "Автоматически")),
        (Interface, t("Same as interface", "Как в интерфейсе")),
        (English, "English"),
        (Russian, "Русский"),
    ];
    let language = row(
        t("AI response language", "Язык ответов AI"),
        language_choices(
            view,
            "ai-response-language",
            s.ai_response_language,
            languages,
            p,
            cx,
            |s, value| {
                s.ai_response_language = value;
            },
        ),
    );
    let cwd = std::env::temp_dir();
    let mut selected = PresetSelection::from_choice(s, s.ai_profile.as_ref());
    if selected == PresetSelection::Inherit {
        selected = PresetSelection::Custom;
    }
    let custom = t("Custom profile", "Свой профиль");
    let (caption, options) = preset_options(s, &selected, None, custom);
    let mut defaults = vec![row(
        t("Profile", "Профиль"),
        choices(
            view,
            "default-profile",
            caption,
            selected.clone(),
            options,
            p,
            cx,
            |root, selected, _| {
                root.state.update_settings(|s| {
                    s.ai_profile = selected.apply(s, s.global_ai_profile());
                });
            },
        ),
    )
    .into_any_element()];
    if selected == PresetSelection::Custom {
        defaults.extend(profile_rows(
            view,
            state,
            &cwd,
            ProfileEditor::Default,
            &s.global_ai_profile(),
            p,
            cx,
        ));
    }
    let mut overrides = Vec::new();
    for action in Action::ALL {
        let selected = PresetSelection::from_choice(s, s.ai_actions.get(&action));
        let (caption, options) = preset_options(
            s,
            &selected,
            Some(t("Use default", "Профиль по умолчанию")),
            custom,
        );
        overrides.push(
            row(
                i18n::action(action),
                choices(
                    view,
                    format!("action-profile-{}", action.label()),
                    caption,
                    selected,
                    options,
                    p,
                    cx,
                    move |root, selected, _| {
                        root.state.update_settings(|s| {
                            match selected.apply(s, s.profile(action, None)) {
                                Some(choice) => {
                                    s.ai_actions.insert(action, choice);
                                }
                                None => {
                                    s.ai_actions.remove(&action);
                                }
                            }
                        });
                    },
                ),
            )
            .into_any_element(),
        );
        if let Some(ProfileChoice::Custom(profile)) = s.ai_actions.get(&action) {
            overrides.push(
                div()
                    .pl_3()
                    .border_l_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(profile_rows(
                        view,
                        state,
                        &cwd,
                        ProfileEditor::Action(action),
                        profile,
                        p,
                        cx,
                    ))
                    .into_any_element(),
            );
        }
    }
    form()
        .child(section(
            t("Language", "Язык"),
            p,
            [
                language.into_any_element(),
                note(t(
                    "Automatic does not force a language. Changes apply to future answers and do not rewrite existing content.",
                    "Автоматический режим не задаёт язык. Настройка влияет только на будущие ответы и не меняет существующие.",
                ), p)
                .debug_selector(|| "ai-response-language-note".into())
                .into_any_element(),
            ],
        ))
        .child(ai_profiles::render(view, state, s, &cwd, p, cx))
        .child(section(t("Default profile", "Профиль по умолчанию"), p, defaults))
        .child(section(t("Profiles by action", "Профили действий"), p, overrides))
}

fn profile_rows(
    view: &mut SettingsView,
    state: &AppState,
    cwd: &Path,
    target: ProfileEditor,
    profile: &Profile,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Vec<AnyElement> {
    let provider = profile.provider;
    let services = &state.services;
    let wake = state.spawner.wake();
    let id = match &target {
        ProfileEditor::Default => "default",
        ProfileEditor::Action(action) => action.label(),
        ProfileEditor::Saved(_) => "saved-profile-editor",
    };
    let installed = services.adapters.contains_key(&provider);
    let mut rows = vec![row(
        t("Provider", "Провайдер"),
        choices(
            view,
            format!("{id}-provider"),
            provider.label(),
            provider,
            Provider::ALL
                .into_iter()
                .map(|provider| {
                    let label = if services.adapters.contains_key(&provider) {
                        provider.label().to_owned()
                    } else {
                        format!(
                            "{} ({})",
                            provider.label(),
                            t("CLI unavailable", "CLI недоступен")
                        )
                    };
                    Choice::new(provider, label)
                })
                .collect(),
            p,
            cx,
            {
                let target = target.clone();
                move |root, provider, cx| {
                    edit_profile(root, &target, cx, |profile| {
                        if profile.provider != provider {
                            *profile = Profile {
                                provider,
                                ..Profile::default()
                            };
                        }
                    })
                }
            },
        ),
    )
    .into_any_element()];
    if !installed {
        rows.push(
            note(
                format!(
                    "{} {}",
                    provider.label(),
                    t("CLI is not available.", "CLI недоступен.")
                ),
                p,
            )
            .into_any_element(),
        );
        return rows;
    }
    let catalog = services.catalog(provider, cwd);
    if catalog.is_none() {
        services.refresh_catalog(wake, provider, cwd);
    }
    let models = match &catalog {
        Some(ModelCatalog::Loaded(models)) => Some(models.as_slice()),
        _ => None,
    };
    let selected_id = profile.model.as_deref().unwrap_or("default");
    let selected = models.and_then(|models| models.iter().find(|model| model.id == selected_id));
    rows.push(
        row(
            t("Model", "Модель"),
            model_choices(
                &mut view.choices,
                |root| &mut root.settings.choices,
                format!("{id}-model"),
                profile.model.clone(),
                models.unwrap_or_default(),
                p,
                cx,
                {
                    let target = target.clone();
                    move |root, model, cx| {
                        edit_profile(root, &target, cx, |profile| {
                            if profile.model != model {
                                profile.model = model;
                                profile.effort = None;
                            }
                        })
                    }
                },
            ),
        )
        .into_any_element(),
    );
    let effort = selected.map(|model| &model.effort);
    if matches!(effort, Some(Effort::Fixed)) && profile.effort.is_none() {
        rows.push(
            note(
                t(
                    "The model sets its own effort.",
                    "Модель сама выбирает глубину анализа.",
                ),
                p,
            )
            .into_any_element(),
        );
    } else {
        let levels: &[_] = match effort {
            Some(Effort::Levels(levels)) => levels,
            _ => &[],
        };
        rows.push(
            row(
                t("Effort", "Глубина анализа"),
                choices(
                    view,
                    format!("{id}-effort"),
                    profile
                        .effort
                        .as_deref()
                        .unwrap_or(t("Provider default", "По умолчанию у провайдера"))
                        .to_owned(),
                    profile.effort.clone(),
                    std::iter::once(Choice::new(
                        None,
                        t("Provider default", "По умолчанию у провайдера"),
                    ))
                    .chain(
                        levels
                            .iter()
                            .map(|level| Choice::new(Some(level.clone()), level.clone())),
                    )
                    .collect(),
                    p,
                    cx,
                    {
                        let target = target.clone();
                        move |root, effort, cx| {
                            edit_profile(root, &target, cx, |profile| profile.effort = effort)
                        }
                    },
                ),
            )
            .into_any_element(),
        );
    }
    let cwd = cwd.to_path_buf();
    match catalog {
        None | Some(ModelCatalog::Loading) => rows.push(
            note(t("Loading model catalog…", "Загрузка списка моделей…"), p).into_any_element(),
        ),
        Some(status) => {
            let refresh = if let ModelCatalog::Failed(error) = status {
                rows.push(
                    note(error.to_string(), p)
                        .text_color(p.danger)
                        .into_any_element(),
                );
                t("Retry catalog", "Повторить загрузку списка")
            } else {
                t("Refresh catalog", "Обновить список моделей")
            };
            rows.push(
                div()
                    .flex()
                    .child(command(
                        view,
                        format!("{id}-catalog"),
                        refresh,
                        ButtonKind::Normal,
                        p,
                        cx,
                        {
                            let cwd = cwd.clone();
                            move |root, _, cx| {
                                root.state.services.refresh_catalog(
                                    root.state.spawner.wake(),
                                    provider,
                                    &cwd,
                                );
                                cx.notify();
                            }
                        },
                    ))
                    .into_any_element(),
            );
        }
    }
    if let Some(error) = services.validate_selection(profile, &cwd).err() {
        rows.push(
            note(error.to_string(), p)
                .text_color(p.danger)
                .into_any_element(),
        );
    }
    if let ProfileEditor::Action(action) = target {
        if let Some(error) = services.action_error(wake, provider, action, false) {
            rows.push(
                note(error.to_string(), p)
                    .text_color(p.danger)
                    .into_any_element(),
            );
            rows.push(
                div()
                    .flex()
                    .child(command(
                        view,
                        format!("{id}-access"),
                        t("Recheck access", "Проверить доступ снова"),
                        ButtonKind::Normal,
                        p,
                        cx,
                        move |root, _, cx| {
                            root.state.services.action_error(
                                root.state.spawner.wake(),
                                provider,
                                action,
                                true,
                            );
                            cx.notify();
                        },
                    ))
                    .into_any_element(),
            );
        }
    }
    rows
}

fn edit_profile(
    root: &mut Root,
    target: &ProfileEditor,
    cx: &mut Cx<'_>,
    edit: impl FnOnce(&mut Profile),
) {
    root.state.update_settings(|s| match target {
        ProfileEditor::Action(action) => {
            if let Some(ProfileChoice::Custom(profile)) = s.ai_actions.get_mut(action) {
                edit(profile);
            }
        }
        ProfileEditor::Default => {
            if !matches!(&s.ai_profile, Some(ProfileChoice::Saved(id)) if s.saved_ai_profile(id).is_some()) {
                let mut profile = s.global_ai_profile();
                let before = profile.clone();
                edit(&mut profile);
                if profile != before {
                    s.ai_profile = Some(profile.into());
                }
            }
        }
        ProfileEditor::Saved(id) => {
            if let Some(entry) = s.ai_profiles.iter_mut().find(|entry| &entry.id == id) {
                edit(&mut entry.profile);
            }
        }
    });
    cx.notify();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_accounts_start_empty_and_store_tokens_only_for_the_view() {
        let view = SettingsView::synthetic();
        let backend = &view.accounts.backend;
        assert!(backend.is_synthetic());
        let status = backend.inspect();
        assert!(matches!(status.cli, CliStatus::Synthetic));
        assert!(!status.token_stored);

        assert!(backend.save("synthetic-token"));
        assert!(backend.inspect().token_stored);
        assert!(
            !SettingsView::synthetic()
                .accounts
                .backend
                .inspect()
                .token_stored
        );
        assert!(backend.save(""));
        assert!(!backend.inspect().token_stored);
    }

    #[test]
    fn validates_pinned_repository_as_owner_and_name() {
        assert!(valid_repo("owner/repo"));
        for invalid in [
            "",
            "/",
            "owner/",
            "/repo",
            "owner/repo/extra",
            "one two/repo",
            "owner/ repo",
        ] {
            assert!(!valid_repo(invalid), "{invalid}");
        }
    }

    #[cfg(feature = "gpui-test-support")]
    mod layout {
        use super::*;
        use crate::{
            rt::Spawner,
            tests::support::{Harness, Opts},
        };
        use gpui::{
            point, size, Modifiers, Render, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase,
            VisualTestContext,
        };

        struct Scene {
            root: Entity<Root>,
            _observe: Subscription,
        }

        impl Render for Scene {
            fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.root.update(cx, |root, cx| {
                    i18n::set_language(root.state.services.settings().interface_language.resolve());
                    render(&mut root.settings, &mut root.state, w, cx)
                })
            }
        }

        fn draw(cx: &mut VisualTestContext) {
            cx.update(|window, app| {
                window.refresh();
                window.draw(app).clear(app);
            });
        }

        fn click(cx: &mut VisualTestContext, id: &'static str) {
            draw(cx);
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("Missing control {id}"));
            let width = cx.update(|window, _| window.viewport_size().width);
            assert!(
                bounds.left() >= px(0.) && bounds.right() <= width,
                "{id}: {bounds:?}"
            );
            cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.run_until_parked();
        }

        fn attach<'a>(
            cx: &'a mut TestAppContext,
            fixture: &Harness,
        ) -> (Entity<Scene>, &'a mut VisualTestContext) {
            cx.add_window_view(|w, cx| {
                let (_wake, idle) = async_channel::bounded(1);
                let (spawner, jobs) = Spawner::inline();
                let app = AppState::new(fixture.services.clone(), spawner);
                let root = cx.new(|cx| Root::new(app, jobs, idle, false, w, cx));
                let observe = cx.observe(&root, |_, _, cx| cx.notify());
                Scene {
                    root,
                    _observe: observe,
                }
            })
        }

        #[gpui::test]
        fn diff_theme_picker_imports_selects_and_removes_without_a_restart(cx: &mut TestAppContext) {
            use review_buddy_core::highlight::theme::ThemeChoice;

            let tmp = tempfile::tempdir().unwrap();
            let fixture = Harness::with(Opts {
                root: Some(tmp.path().to_owned()),
                settings: AppSettings {
                    interface_language: InterfaceLanguage::English,
                    ..AppSettings::default()
                },
                ..Opts::default()
            });
            let file = tmp.path().join("custom.jsonc");
            std::fs::write(&file, r##"{
                "name": "Custom Test",
                "colors": {"editor.background": "#223344"},
                "tokenColors": [{"scope": "keyword", "settings": {"foreground": "#ffeeaa"}}],
            }"##).unwrap();
            let bad = tmp.path().join("bad.json");
            std::fs::write(&bad, "{}").unwrap();
            let platform = cx.clone();
            let (scene, cx) = attach(cx, &fixture);
            let root = scene.read_with(cx, |s, _| s.root.clone());
            cx.simulate_resize(size(px(800.), px(900.)));

            click(cx, "diff-syntax-theme");
            draw(cx);
            assert!(cx.debug_bounds("diff-syntax-theme-group-Light").is_some());
            assert!(cx.debug_bounds("diff-syntax-theme-group-Dark").is_some());
            cx.simulate_keystrokes("down down down down down down down down enter");
            assert_eq!(fixture.services.settings().diff_theme, ThemeChoice::Dracula);
            assert!(cx.debug_bounds("diff-theme-preview").is_some());
            click(cx, "diff-syntax-theme");
            cx.simulate_keystrokes("down down down enter");
            assert_eq!(fixture.services.settings().diff_theme, ThemeChoice::LightPlus);

            click(cx, "download-diff-themes");
            assert_eq!(platform.opened_url().as_deref(), Some(theme::THEME_FILES_URL));

            let import = |path, cx: &mut VisualTestContext| {
                root.update(cx, |_, cx| {
                    cx.spawn(async move |root, cx| theme::load_path(path, root, cx).await).detach();
                });
                cx.run_until_parked();
                draw(cx);
            };
            import(file, cx);
            assert_eq!(
                fixture.services.settings().diff_theme,
                ThemeChoice::Imported(0)
            );
            root.read_with(cx, |root, _| {
                assert_eq!(
                    root.settings.choices.captions["diff-syntax-theme"],
                    "Custom Test"
                );
            });
            import(bad, cx);
            assert_eq!(
                fixture.services.settings().diff_theme,
                ThemeChoice::Imported(0)
            );
            root.read_with(cx, |root, _| {
                assert!(root.settings.theme_import_notice.is_some())
            });

            click(cx, "remove-diff-theme");
            let settings = fixture.services.settings();
            assert_eq!(settings.diff_theme, ThemeChoice::Default);
            assert!(settings.imported_diff_themes.is_empty());
        }

        #[gpui::test]
        fn accounts_status_does_not_squeeze_the_cli_label(cx: &mut TestAppContext) {
            let fixture = Harness::new();
            let (scene, cx) = attach(cx, &fixture);
            let root = scene.read_with(cx, |s, _| s.root.clone());
            root.update(cx, |root, _| {
                root.settings = SettingsView::synthetic();
                root.settings.select_tab(Tab::Accounts);
            });
            draw(cx);
            cx.run_until_parked();
            root.update(cx, |root, cx| {
                root.settings.accounts.status = Some(AccountStatus {
                    cli: CliStatus::LoggedIn(
                        "Logged in to github.com account long-account-name-for-layout-testing (keyring)"
                            .into(),
                    ),
                    token_stored: false,
                });
                cx.notify();
            });

            for width in [800., 400.] {
                cx.simulate_resize(size(px(width), px(680.)));
                draw(cx);
                let card = cx.debug_bounds("settings-card-GitHub").unwrap();
                let status = cx.debug_bounds("github-cli-status").unwrap();
                let token = cx.debug_bounds("github-token-row").unwrap();
                assert!(status.left() - card.left() >= px(80.), "{card:?} {status:?}");
                assert!(status.right() + px(12.) <= card.right(), "{card:?} {status:?}");
                assert!(status.bottom() < token.top(), "{status:?} {token:?}");
                if width == 400. {
                    assert!(status.size.height >= px(34.), "Expected wrapping: {status:?}");
                }
            }
        }

        #[gpui::test]
        fn storage_controls_save_and_confirm_before_cleanup(cx: &mut TestAppContext) {
            let tmp = tempfile::tempdir().unwrap();
            let fixture = Harness::with(Opts {
                root: Some(tmp.path().to_owned()),
                settings: AppSettings {
                    interface_language: InterfaceLanguage::English,
                    ..AppSettings::default()
                },
                ..Opts::default()
            });
            let services = fixture.services.clone();
            let (scene, cx) = attach(cx, &fixture);
            cx.simulate_resize(size(px(720.), px(760.)));
            let root = scene.read_with(cx, |s, _| s.root.clone());
            click(cx, "Storage");
            draw(cx);
            assert!(cx.debug_bounds("settings-title-Automatic cleanup").is_some());
            assert!(cx.debug_bounds("settings-title-Manual cleanup").is_some());

            click(cx, "storage-auto-cleanup");
            assert!(!services.settings().storage_auto_cleanup);
            click(cx, "storage-auto-cleanup");
            assert!(services.settings().storage_auto_cleanup);

            click(cx, "storage-retention-days-increase");
            assert_eq!(services.settings().storage_retention_days, 8);
            click(cx, "storage-retention-days-decrease");
            assert_eq!(services.settings().storage_retention_days, 7);

            click(cx, "storage-repo-limit-increase");
            assert_eq!(services.settings().storage_repo_limit_bytes, 5 * 1024 * 1024 * 1024 + 512 * 1024 * 1024);
            click(cx, "storage-repo-limit-decrease");
            assert_eq!(services.settings().storage_repo_limit_bytes, 5 * 1024 * 1024 * 1024);

            assert!(cx.debug_bounds("storage-cleanup").is_some());
            click(cx, "storage-cleanup");
            draw(cx);
            assert!(cx.debug_bounds("storage-cleanup-confirm").is_some());
            assert!(cx.debug_bounds("storage-cleanup-cancel").is_some());
            click(cx, "storage-cleanup-cancel");
            draw(cx);
            assert!(cx.debug_bounds("storage-cleanup").is_some());
            assert!(root.read_with(cx, |root, _| !root.settings.storage_confirm));
        }

        #[gpui::test]
        fn language_controls_save_independently_and_refresh_captions(cx: &mut TestAppContext) {
            let root_dir = tempfile::tempdir().unwrap();
            let fixture = Harness::with_adapters(
                Opts {
                    root: Some(root_dir.path().to_owned()),
                    settings: AppSettings {
                        interface_language: InterfaceLanguage::English,
                        ..AppSettings::default()
                    },
                    ..Opts::default()
                },
                |services| services.adapters.clear(),
            );
            let services = fixture.services.clone();
            let (scene, cx) = attach(cx, &fixture);
            cx.simulate_resize(size(px(800.), px(680.)));
            let root = scene.read_with(cx, |s, _| s.root.clone());

            click(cx, "AI");
            draw(cx);
            let hint = cx.debug_bounds("ai-response-language-note").unwrap();
            let wide_card = cx.debug_bounds("settings-card-Language").unwrap();
            assert!(hint.size.height >= px(34.), "{hint:?}");
            assert!(hint.bottom() + px(8.) <= wide_card.bottom(), "{hint:?} {wide_card:?}");

            cx.simulate_resize(size(px(420.), px(680.)));
            draw(cx);
            let toggle = cx.debug_bounds("ai-response-language").unwrap();
            let card = cx.debug_bounds("settings-card-Language").unwrap();
            let saved_title = cx.debug_bounds("settings-title-Saved profiles").unwrap();
            let saved_card = cx.debug_bounds("settings-card-Saved profiles").unwrap();
            let title = cx.debug_bounds("settings-title-Default profile").unwrap();
            let provider = cx.debug_bounds("default-provider").unwrap();
            let profile = cx.debug_bounds("settings-card-Default profile").unwrap();
            let actions = cx.debug_bounds("settings-title-Profiles by action").unwrap();
            assert_eq!(saved_title.top() - card.bottom(), px(12.));
            assert_eq!(title.top() - saved_card.bottom(), px(12.));
            assert_eq!(actions.top() - profile.bottom(), px(12.));

            click(cx, "ai-response-language");
            draw(cx);
            assert_eq!(cx.debug_bounds("ai-response-language"), Some(toggle));
            assert_eq!(cx.debug_bounds("settings-card-Language"), Some(card));
            assert_eq!(cx.debug_bounds("settings-card-Saved profiles"), Some(saved_card));
            assert_eq!(
                cx.debug_bounds("settings-title-Default profile"),
                Some(title)
            );
            assert_eq!(cx.debug_bounds("default-provider"), Some(provider));
            let first_option = cx.debug_bounds("ai-response-language-option-0").unwrap();
            assert!(first_option.top() > toggle.bottom());
            assert!(first_option.left() >= toggle.left() && first_option.right() <= toggle.right());
            let assert_closed = |cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| {
                    assert!(!root.settings.choices.is_open())
                });
            };
            click(cx, "ai-response-language");
            assert_closed(cx);
            click(cx, "ai-response-language");
            let outside = point(card.left() - px(2.), toggle.center().y);
            cx.simulate_mouse_move(outside, None, Modifiers::none());
            cx.simulate_click(outside, Modifiers::none());
            assert_closed(cx);

            click(cx, "ai-response-language");
            cx.simulate_mouse_move(outside, None, Modifiers::none());
            cx.simulate_event(ScrollEvent {
                source: gpui::ScrollSource::Pointer,
                position: outside,
                delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
            });
            assert_closed(cx);

            cx.simulate_resize(size(px(420.), px(200.)));
            click(cx, "ai-response-language");
            draw(cx);
            assert!(cx.debug_bounds("ai-response-language-option-0").unwrap().top() >= px(0.));
            assert!(
                cx.debug_bounds("ai-response-language-option-3").unwrap().bottom() <= px(200.)
            );
            click(cx, "ai-response-language-option-1");
            cx.simulate_resize(size(px(420.), px(680.)));
            let after_ai = services.settings();
            assert_eq!(after_ai.interface_language, InterfaceLanguage::English);
            assert_eq!(after_ai.ai_response_language, AiResponseLanguage::Interface);
            root.read_with(cx, |root, _| {
                assert_eq!(
                    root.settings.choices.captions["ai-response-language"],
                    "Same as interface"
                );
            });

            click(cx, "Review");
            click(cx, "interface-language");
            cx.simulate_keystrokes("down down down enter");
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(
                    root.settings.choices.captions["interface-language"],
                    "Русский"
                );
            });
            click(cx, "AI");
            root.read_with(cx, |root, _| {
                assert_eq!(
                    root.settings.choices.captions["ai-response-language"],
                    "Как в интерфейсе"
                );
            });

            services.flush_settings().unwrap();
            let saved = services.store.load_settings();
            assert_eq!(saved.interface_language, InterfaceLanguage::Russian);
            assert_eq!(saved.ai_response_language, AiResponseLanguage::Interface);
            i18n::set_language(InterfaceLanguage::English.resolve());
        }
    }
}
