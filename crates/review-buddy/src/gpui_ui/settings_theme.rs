use std::path::PathBuf;

use gpui::{div, prelude::*, px, AnyElement, HighlightStyle, PathPromptOptions, StyledText};
use review_buddy_core::{
    highlight::{
        language::LanguageRegistry,
        lexer::{LexState, Lexer, TokenKind},
        theme::{
            import_vscode_theme, ImportedTheme, ThemeChoice, ThemeImportError, MAX_IMPORTED_THEMES,
        },
    },
    persistence::AppSettings,
    LineKind,
};

use super::{
    choices, command, note, row, t, ButtonKind, Choice, CodeTypography, Cx, Palette, Root,
    SettingsView,
};
use crate::gpui_ui::{controls::web_link, diff_theme::DiffTheme};

pub(super) const THEME_FILES_URL: &str =
    "https://github.com/shikijs/textmate-grammars-themes/tree/main/packages/tm-themes/themes";

pub(super) enum Notice {
    Import(ThemeImportError),
    Full,
}

impl Notice {
    fn message(&self) -> &'static str {
        match self {
            Self::Import(ThemeImportError::Read) => t(
                "Couldn't read the theme file.",
                "Не удалось прочитать файл темы.",
            ),
            Self::Import(ThemeImportError::Format) => t(
                "Choose a VS Code theme in JSON or JSONC format.",
                "Выберите файл темы VS Code в формате JSON или JSONC.",
            ),
            Self::Import(ThemeImportError::TooLarge) => t(
                "A theme file must be at most 1 MB.",
                "Файл темы не должен превышать 1 МБ.",
            ),
            Self::Import(ThemeImportError::Include) => t(
                "A base theme is missing or is outside the chosen theme folder.",
                "Базовая тема отсутствует или находится за пределами папки выбранной темы.",
            ),
            Self::Import(ThemeImportError::NoSyntaxColors) => t(
                "No supported syntax colors in this theme.",
                "В этой теме нет поддерживаемых цветов синтаксиса.",
            ),
            Self::Full => t(
                "Remove an imported theme before adding another.",
                "Удалите одну из импортированных тем, чтобы добавить новую.",
            ),
        }
    }
}

pub(super) fn rows(
    view: &mut SettingsView,
    settings: &AppSettings,
    typography: CodeTypography,
    p: Palette,
    cx: &mut Cx<'_>,
) -> Vec<AnyElement> {
    let themes = &settings.imported_diff_themes;
    let default = t("Follow app appearance", "Как в интерфейсе");
    let caption = settings.diff_theme.name(themes).unwrap_or(default);
    let selected = if settings.diff_theme.name(themes).is_none() {
        ThemeChoice::Default
    } else {
        settings.diff_theme
    };
    let mut options = vec![Choice::new(ThemeChoice::Default, default)];
    for (title, presets) in [
        (t("Light", "Светлые"), ThemeChoice::LIGHT),
        (t("Dark", "Тёмные"), ThemeChoice::DARK),
    ] {
        options.extend(presets.into_iter().enumerate().map(|(i, choice)| {
            let option = Choice::new(choice, choice.name(&[]).unwrap_or(default));
            if i == 0 {
                option.starts_group(title)
            } else {
                option
            }
        }));
    }
    options.extend(themes.iter().enumerate().map(|(i, theme)| {
        let option = Choice::new(ThemeChoice::Imported(i), theme.name.clone());
        if i == 0 {
            option.starts_group(t("Imported", "Импортированные"))
        } else {
            option
        }
    }));
    let select = row(
        t("Diff syntax theme", "Тема подсветки диффа"),
        choices(
            view,
            "diff-syntax-theme",
            caption.to_owned(),
            selected,
            options,
            p,
            cx,
            |root, selected, _| {
                root.settings.theme_import_notice = None;
                root.state.update_settings(|s| s.diff_theme = selected);
            },
        ),
    );
    let mut buttons = div().flex().flex_wrap().gap_1().child(command(
        view,
        "import-diff-theme",
        t("Import theme…", "Импортировать тему…"),
        ButtonKind::Normal,
        p,
        cx,
        |root, _, cx| pick(root, cx),
    ));
    if let ThemeChoice::Imported(i) = selected {
        buttons = buttons.child(command(
            view,
            "remove-diff-theme",
            t("Remove imported theme", "Удалить импортированную тему"),
            ButtonKind::Normal,
            p,
            cx,
            move |root, _, cx| {
                root.state.update_settings(|s| {
                    if s.diff_theme == ThemeChoice::Imported(i) && i < s.imported_diff_themes.len()
                    {
                        s.imported_diff_themes.remove(i);
                        s.diff_theme = ThemeChoice::Default;
                    }
                });
                root.settings.theme_import_notice = None;
                cx.notify();
            },
        ));
    }
    let mut rows = vec![select.into_any_element(), buttons.into_any_element()];
    if let Some(notice) = &view.theme_import_notice {
        rows.push(
            note(notice.message(), p)
                .text_color(p.danger)
                .into_any_element(),
        );
    }
    rows.push(preview(typography, &DiffTheme::from_settings(settings, p), p).into_any_element());
    rows.push(
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_0p5()
            .mt_1()
            .text_size(px(12.))
            .child(note(
                t(
                    "Import themes in VS Code format (.json or .jsonc). On GitHub, open a theme and choose Download raw file.",
                    "Импорт поддерживает темы VS Code (.json и .jsonc). На GitHub откройте нужную тему и нажмите Download raw file.",
                ),
                p,
            ))
            .child(web_link(
                "download-diff-themes",
                t("Download theme files ↗", "Скачать файлы тем ↗"),
                THEME_FILES_URL,
                p,
            ))
            .into_any_element(),
    );
    rows
}

fn pick(root: &mut Root, cx: &mut Cx<'_>) {
    root.settings.theme_import_notice = None;
    cx.notify();
    let picker = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t("Import theme", "Импортировать тему").into()),
    });
    cx.spawn(async move |root, cx| {
        let path = match picker.await {
            Ok(Ok(Some(paths))) => paths.into_iter().next(),
            Ok(Ok(None)) => None,
            _ => {
                let _ = root.update(cx, |root, cx| show_error(root, ThemeImportError::Read, cx));
                return;
            }
        };
        let Some(path) = path else { return };
        load_path(path, root, cx).await;
    })
    .detach();
}

pub(super) async fn load_path(
    path: PathBuf,
    root: gpui::WeakEntity<Root>,
    cx: &mut gpui::AsyncApp,
) {
    let result = cx
        .background_executor()
        .spawn(async move { import_vscode_theme(&path) })
        .await;
    let _ = root.update(cx, |root, cx| match result {
        Ok(theme) => install(root, theme, cx),
        Err(error) => show_error(root, error, cx),
    });
}

fn show_error(root: &mut Root, error: ThemeImportError, cx: &mut Cx<'_>) {
    root.settings.theme_import_notice = Some(Notice::Import(error));
    cx.notify();
}

fn install(root: &mut Root, mut theme: ImportedTheme, cx: &mut Cx<'_>) {
    let mut notice = None;
    root.state.update_settings(|s| {
        let imported = &mut s.imported_diff_themes;
        if let Some(index) = imported.iter().position(|saved| *saved == theme) {
            s.diff_theme = ThemeChoice::Imported(index);
            return;
        }
        if imported.len() >= MAX_IMPORTED_THEMES {
            notice = Some(Notice::Full);
            return;
        }
        let base = theme.name.clone();
        let same_name = |name: &str| {
            imported.iter().any(|existing| existing.name == name)
                || ThemeChoice::LIGHT
                    .into_iter()
                    .chain(ThemeChoice::DARK)
                    .any(|choice| choice.name(&[]) == Some(name))
        };
        for n in 2.. {
            if !same_name(theme.name.as_str()) {
                break;
            }
            theme.name = format!("{base} ({n})");
        }
        s.diff_theme = ThemeChoice::Imported(imported.len());
        imported.push(theme);
    });
    root.settings.theme_import_notice = notice;
    cx.notify();
}

fn preview(typography: CodeTypography, theme: &DiffTheme, p: Palette) -> impl IntoElement {
    let lexer = Lexer::new(LanguageRegistry::language_for_path("sample.rs"));
    let mut state = LexState::default();
    div()
        .id("code-font-sample")
        .debug_selector(|| "diff-theme-preview".into())
        .flex()
        .flex_col()
        .flex_shrink_0()
        .overflow_hidden()
        .mt_1()
        .border_1()
        .border_color(p.border)
        .rounded_md()
        .font(typography.font)
        .text_size(typography.size)
        .line_height(typography.row_height)
        .children(
            [
                (LineKind::Context, " ", "// Review the diff"),
                (LineKind::Deletion, "−", "let limit = 10;"),
                (LineKind::Addition, "+", "let limit = MAX_ITEMS;"),
            ]
            .map(|(kind, marker, source)| {
                let colors = theme.line(kind);
                let ranges = lexer.tokenize(source, &mut state).into_iter().map(|token| {
                    (
                        token.range(),
                        HighlightStyle {
                            color: Some(colors.token(token.kind).into()),
                            ..Default::default()
                        },
                    )
                });
                div()
                    .h(typography.row_height)
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .px_2()
                    .bg(colors.background)
                    .text_color(colors.token(TokenKind::Plain))
                    .child(div().w(px(18.)).text_color(colors.sign).child(marker))
                    .child(StyledText::new(source).with_highlights(ranges))
            }),
        )
}
