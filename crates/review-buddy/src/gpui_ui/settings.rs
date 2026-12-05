use gpui::prelude::FluentBuilder;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex},
};

use gpui::{
    div, px, AnyElement, AppContext, Context, Div, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window,
};
use review_buddy_core::{
    ai::{Action, Effort, Profile, Provider},
    diff::layout::DiffViewMode,
    persistence::{AppSettings, CODE_LINE_HEIGHT_RANGE, CODE_SIZE_RANGE},
};

use crate::{app::AppState, services::Catalog as ModelCatalog};

use super::{
    controls::{button, ButtonKind, Palette, TextInput, TextInputEvent},
    shell::ReviewBuddyWindow as Root,
};
#[path = "settings_font.rs"]
pub(crate) mod font;
#[path = "settings_input.rs"]
mod input;
use font::{Catalog, CodeTypography, SYSTEM};
use input::{choices, command, note, row, section, Choice, Cx, OpenChoice};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Review,
    Accounts,
    Ai,
    Repositories,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::Review => "Review",
            Self::Accounts => "Accounts",
            Self::Ai => "AI",
            Self::Repositories => "Repositories",
        }
    }
}

pub(crate) struct SettingsView {
    tab: Tab,
    focus: HashMap<SharedString, FocusHandle>,
    scroll: ScrollHandle,
    open_choice: Option<OpenChoice>,
    accounts: Accounts,
    new_repo: Option<Field>,
    repo_error: Option<&'static str>,
    clone_edit: Option<CloneEdit>,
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
            focus: HashMap::new(),
            scroll: ScrollHandle::new(),
            open_choice: None,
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
        }
    }

    pub(crate) fn select_ai_tab(&mut self) {
        self.select_tab(Tab::Ai);
    }

    fn select_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.scroll = ScrollHandle::new();
        self.open_choice = None;
    }

    fn focus(&mut self, id: SharedString, cx: &mut Cx<'_>) -> FocusHandle {
        self.focus
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
            .clone()
    }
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
        .gap_1()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(p.border)
        .children(
            [Tab::Review, Tab::Accounts, Tab::Ai, Tab::Repositories].map(|tab| {
                let kind = if tab == view.tab {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Normal
                };
                command(
                    view,
                    tab.label(),
                    tab.label(),
                    kind,
                    p,
                    cx,
                    move |root, _, cx| {
                        root.settings.select_tab(tab);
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
    };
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
                .child(content),
        )
        .into_any_element()
}

fn form() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .w_full()
        .max_w(px(580.))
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
            "Face",
            choices(
                view,
                "code-face",
                saved_face.unwrap_or(SYSTEM).to_owned(),
                s.code_font_face.clone(),
                std::iter::once(Choice::new(None, SYSTEM))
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
            "Style",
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
                            Choice::new(name.to_owned(), format!("{name} (unavailable)"))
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
            "Size",
            stepper(
                view,
                "code-size",
                format!("{:.1} pt", s.code_size()),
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
            "Line height",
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
        code_sample(typography, p).into_any_element(),
    ];
    if let Some(limit) = limit {
        font_rows.push(note(limit.message(), p).into_any_element());
    } else if catalog.styles(family).any(|style| {
        catalog
            .exact_face(family, style)
            .is_some_and(|face| !face.coords.is_empty())
    }) {
        font_rows.push(
            note(
                "GPUI 0.2.2 cannot apply the axis values of a named variable style.",
                p,
            )
            .into_any_element(),
        );
    }

    form()
        .child(section("Code font", p, font_rows))
        .child(section(
            "Automation",
            p,
            [
                toggle(
                    view,
                    "auto-summary",
                    "Summarize pull requests when opened",
                    s.auto_summarize,
                    p,
                    cx,
                    |s, value| {
                        s.auto_summarize = value;
                    },
                )
                .into_any_element(),
                row(
                    "Auto pre-review up to",
                    stepper(
                        view,
                        "auto-pre-review",
                        if s.auto_pre_review_max_lines == 0 {
                            "Off".to_owned()
                        } else {
                            format!("{} changed lines", s.auto_pre_review_max_lines)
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
            "Diff",
            p,
            [
                row(
                    "Default view",
                    choices(
                        view,
                        "diff-mode",
                        match s.view_mode {
                            DiffViewMode::Split => "Split",
                            DiffViewMode::Unified => "Unified",
                        },
                        s.view_mode,
                        vec![
                            Choice::new(DiffViewMode::Unified, "Unified"),
                            Choice::new(DiffViewMode::Split, "Split"),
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
                    "Collapse files above",
                    stepper(
                        view,
                        "diff-collapse",
                        format!("{} changed lines", s.large_file_threshold),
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
                    "Ignore whitespace changes",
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
            "Notifications",
            p,
            [toggle(
                view,
                "review-notifications",
                "Notify me about new review requests",
                s.notify_on_review_requests,
                p,
                cx,
                |s, value| s.notify_on_review_requests = value,
            )
            .into_any_element()],
        ))
}

fn code_sample(typography: CodeTypography, p: Palette) -> impl IntoElement {
    div()
        .id("code-font-sample")
        .flex()
        .flex_col()
        .flex_shrink_0()
        .overflow_hidden()
        .mt_1()
        .px_3()
        .py_2()
        .bg(p.bg)
        .border_1()
        .border_color(p.border)
        .rounded_md()
        .font(typography.font)
        .text_size(typography.size)
        .line_height(typography.row_height)
        .children(
            ["let rows = lines.iter();", "// Review the diff"].map(|line| {
                div()
                    .h(typography.row_height)
                    .whitespace_nowrap()
                    .child(line)
            }),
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
            if value { "On" } else { "Off" },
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
    cli: String,
    token_stored: bool,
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
            cli: "Not used in synthetic mode".into(),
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
                || "Not installed".into(),
                |out| {
                    let text = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    text.lines()
                        .find(|line| line.contains("Logged in"))
                        .map(|line| {
                            line.trim()
                                .trim_start_matches(|c: char| !c.is_alphanumeric())
                                .to_owned()
                        })
                        .unwrap_or_else(|| "Not logged in. Run gh auth login.".into())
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
            cli: "Logged in to github.com account octocat".into(),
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
            Field::new(
                "",
                "Paste a token",
                true,
                cx,
                |root, event, cx| match event {
                    TextInputEvent::Changed => {
                        root.settings.accounts.result = None;
                        cx.notify();
                    }
                    TextInputEvent::Submit => save_token(root, false, cx),
                },
            )
        })
        .input
        .clone();
    let mut buttons = div().flex().gap_2();
    let enabled =
        !accounts.saving && accounts.status.is_some() && !field.read(cx).value().trim().is_empty();
    let stored = accounts
        .status
        .as_ref()
        .is_some_and(|status| status.token_stored);
    let status = accounts.status.as_ref().map(|status| status.cli.clone());
    let synthetic = accounts.backend.is_synthetic();
    let result = accounts.result;
    let saving = accounts.saving;
    buttons = buttons.child(if enabled {
        command(
            view,
            "save-token",
            "Save token",
            ButtonKind::Primary,
            p,
            cx,
            |root, _, cx| save_token(root, false, cx),
        )
    } else {
        button(
            "save-token",
            if saving { "Saving…" } else { "Save token" },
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
            "Remove token",
            ButtonKind::Normal,
            p,
            cx,
            |root, _, cx| {
                save_token(root, true, cx);
            },
        ));
    }
    let message = match result {
        Some(true) if synthetic && stored => Some("Token saved for this session."),
        Some(true) if synthetic => Some("Session token removed."),
        Some(false) if synthetic => Some("Couldn't update the session token."),
        None if synthetic && stored => Some("A token is stored for this session."),
        Some(true) if stored => Some("Token saved to Keychain."),
        Some(true) => Some("Token removed. Review Buddy now uses GitHub CLI."),
        Some(false) => Some("Couldn't update the Keychain."),
        None if stored => Some("A token is stored in Keychain."),
        None => None,
    };
    let mut rows = vec![
        row(
            "GitHub CLI",
            note(status.unwrap_or_else(|| "Checking…".into()), p).pt_1(),
        )
        .into_any_element(),
        row(
            "Personal access token",
            div().w(px(250.)).max_w_full().child(field),
        )
        .into_any_element(),
        note(
            if synthetic {
                "The token stays in memory. It is not sent to GitHub."
            } else {
                "A saved token takes priority for the GitHub API and HTTPS Git."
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
    error: Option<&'static str>,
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
                    "Remove",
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
                "Add repository",
                ButtonKind::Primary,
                p,
                cx,
                |root, _, cx| pin_repo(root, cx),
            ))
            .into_any_element(),
    );
    if let Some(error) = view.repo_error {
        pins.push(note(error, p).text_color(p.danger).into_any_element());
    }

    let repos: BTreeSet<_> = s.pinned_repos.iter().chain(s.repo_clones.keys()).collect();
    let mut clones = vec![note(
        "Use a local clone to reuse its objects. Review Buddy works in a separate worktree.",
        p,
    )
    .into_any_element()];
    if repos.is_empty() {
        clones.push(note("Pin a repository to set its clone path.", p).into_any_element());
    }
    for repo in repos {
        let saved = s.repo_clones.get(repo);
        let controls = if let Some((field, error)) = view
            .clone_edit
            .as_ref()
            .filter(|edit| &edit.repo == repo)
            .map(|edit| (edit.field.input.clone(), edit.error))
        {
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
                        "Save",
                        ButtonKind::Primary,
                        p,
                        cx,
                        |root, _, cx| save_clone(root, cx),
                    ))
                    .child(command(
                        view,
                        "cancel-clone-path",
                        "Cancel",
                        ButtonKind::Normal,
                        p,
                        cx,
                        |root, _, cx| {
                            root.settings.clone_edit = None;
                            cx.notify();
                        },
                    )),
            );
            if let Some(error) = error {
                editor = editor.child(note(error, p).text_color(p.danger));
            }
            editor
        } else {
            let mut buttons = div().flex().gap_1().items_center().child(command(
                view,
                format!("edit-clone-{repo}"),
                "Set path…",
                ButtonKind::Normal,
                p,
                cx,
                {
                    let repo = repo.clone();
                    let value = saved.cloned().unwrap_or_default();
                    move |root, window, cx| {
                        let field = Field::new(
                            value.clone(),
                            "/path/to/your/clone",
                            false,
                            cx,
                            |root, event, cx| match event {
                                TextInputEvent::Changed => {
                                    if let Some(edit) = &mut root.settings.clone_edit {
                                        edit.error = None;
                                    }
                                    cx.notify();
                                }
                                TextInputEvent::Submit => save_clone(root, cx),
                            },
                        );
                        window.focus(&field.input.focus_handle(cx));
                        root.settings.clone_edit = Some(CloneEdit {
                            repo: repo.clone(),
                            field,
                            error: None,
                        });
                        cx.notify();
                    }
                },
            ));
            if saved.is_some() {
                buttons = buttons.child(command(
                    view,
                    format!("reset-clone-{repo}"),
                    "Use managed clone",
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
                .child(note(saved.cloned().unwrap_or_else(|| "Managed clone".into()), p).truncate())
        };
        clones.push(controls.into_any_element());
    }
    form()
        .child(section("Pinned repositories", p, pins))
        .child(section("Local clones", p, clones))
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
        root.settings.repo_error = Some("Enter a repository as owner/repo.");
    } else if root
        .state
        .services
        .settings()
        .pinned_repos
        .iter()
        .any(|name| name == repo)
    {
        root.settings.repo_error = Some("This repository is already pinned.");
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
        edit.error = Some("That folder doesn't exist.");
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
    let cwd = std::env::temp_dir();
    let mut defaults = profile_rows(view, state, &cwd, None, &s.global_ai_profile(), p, cx);
    defaults.push(note("The default applies to new actions.", p).into_any_element());
    let mut overrides = Vec::new();
    for action in Action::ALL {
        let custom = s.ai_actions.get(&action);
        overrides.push(
            row(
                action.label(),
                command(
                    view,
                    format!("override-{}", action.label()),
                    if custom.is_some() {
                        "Override"
                    } else {
                        "Use default"
                    },
                    if custom.is_some() {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Normal
                    },
                    p,
                    cx,
                    move |root, _, cx| {
                        root.state.update_settings(|s| {
                            if s.ai_actions.remove(&action).is_none() {
                                s.ai_actions.insert(action, s.global_ai_profile());
                            }
                        });
                        cx.notify();
                    },
                ),
            )
            .into_any_element(),
        );
        if let Some(profile) = custom {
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
                        Some(action),
                        profile,
                        p,
                        cx,
                    ))
                    .into_any_element(),
            );
        }
    }
    form()
        .child(section("Default profile", p, defaults))
        .child(section("Profiles by action", p, overrides))
}

fn profile_rows(
    view: &mut SettingsView,
    state: &AppState,
    cwd: &Path,
    action: Option<Action>,
    profile: &Profile,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Vec<AnyElement> {
    let provider = profile.provider;
    let services = &state.services;
    let wake = state.spawner.wake();
    let id = action.map_or("default", Action::label);
    let installed = services.adapters.contains_key(&provider);
    let mut rows = vec![row(
        "Provider",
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
                        format!("{} (CLI unavailable)", provider.label())
                    };
                    Choice::new(provider, label)
                })
                .collect(),
            p,
            cx,
            move |root, provider, cx| {
                edit_profile(root, action, cx, |profile| {
                    if profile.provider != provider {
                        *profile = Profile {
                            provider,
                            ..Profile::default()
                        };
                    }
                });
            },
        ),
    )
    .into_any_element()];
    if !installed {
        rows.push(
            note(format!("{} CLI is not available.", provider.label()), p).into_any_element(),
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
    let model_label = match &profile.model {
        Some(id) => selected.map_or(id.as_str(), |model| model.label.as_str()),
        None => "Provider default",
    };
    rows.push(
        row(
            "Model",
            choices(
                view,
                format!("{id}-model"),
                model_label.to_owned(),
                profile.model.clone(),
                std::iter::once(Choice::new(None, "Provider default"))
                    .chain(
                        models
                            .into_iter()
                            .flatten()
                            .filter(|model| model.id != "default")
                            .map(|model| Choice::new(Some(model.id.clone()), model.label.clone())),
                    )
                    .collect(),
                p,
                cx,
                move |root, model, cx| {
                    edit_profile(root, action, cx, |profile| {
                        if profile.model != model {
                            profile.model = model;
                            profile.effort = None;
                        }
                    });
                },
            ),
        )
        .into_any_element(),
    );
    let effort = selected.map(|model| &model.effort);
    if matches!(effort, Some(Effort::Fixed)) && profile.effort.is_none() {
        rows.push(note("The model sets its own effort.", p).into_any_element());
    } else {
        let levels: &[_] = match effort {
            Some(Effort::Levels(levels)) => levels,
            _ => &[],
        };
        rows.push(
            row(
                "Effort",
                choices(
                    view,
                    format!("{id}-effort"),
                    profile
                        .effort
                        .as_deref()
                        .unwrap_or("Provider default")
                        .to_owned(),
                    profile.effort.clone(),
                    std::iter::once(Choice::new(None, "Provider default"))
                        .chain(
                            levels
                                .iter()
                                .map(|level| Choice::new(Some(level.clone()), level.clone())),
                        )
                        .collect(),
                    p,
                    cx,
                    move |root, effort, cx| {
                        edit_profile(root, action, cx, |profile| profile.effort = effort)
                    },
                ),
            )
            .into_any_element(),
        );
    }
    let cwd = cwd.to_path_buf();
    match catalog {
        None | Some(ModelCatalog::Loading) => {
            rows.push(note("Loading model catalog…", p).into_any_element())
        }
        Some(status) => {
            let refresh = if let ModelCatalog::Failed(error) = status {
                rows.push(
                    note(error.to_string(), p)
                        .text_color(p.danger)
                        .into_any_element(),
                );
                "Retry catalog"
            } else {
                "Refresh catalog"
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
    if let Some(action) = action {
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
                        "Recheck access",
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
    action: Option<Action>,
    cx: &mut Cx<'_>,
    edit: impl FnOnce(&mut Profile),
) {
    root.state.update_settings(|s| match action {
        Some(action) => {
            if let Some(profile) = s.ai_actions.get_mut(&action) {
                edit(profile);
            }
        }
        None => {
            let mut profile = s.global_ai_profile();
            let before = profile.clone();
            edit(&mut profile);
            if profile != before {
                s.ai_profile = Some(profile);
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
        assert_eq!(status.cli, "Not used in synthetic mode");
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
}
