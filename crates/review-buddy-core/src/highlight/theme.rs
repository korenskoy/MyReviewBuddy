//! Color palettes for the review lexer, plus local VS Code theme import.

use std::{
    fs::File,
    io::Read,
    path::{Component, Path},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::lexer::TokenKind;

pub const MAX_IMPORTED_THEMES: usize = 32;
const MAX_THEME_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemeChoice {
    #[default]
    Default,
    GitHubLight,
    GitHubDark,
    Dracula,
    OneDark,
    Nord,
    LightPlus,
    OneLight,
    SolarizedLight,
    CatppuccinLatte,
    CatppuccinMocha,
    Imported(usize),
}

impl ThemeChoice {
    pub const LIGHT: [Self; 5] = [
        Self::GitHubLight,
        Self::LightPlus,
        Self::OneLight,
        Self::SolarizedLight,
        Self::CatppuccinLatte,
    ];

    pub const DARK: [Self; 5] = [
        Self::GitHubDark,
        Self::Dracula,
        Self::OneDark,
        Self::Nord,
        Self::CatppuccinMocha,
    ];

    pub fn name(self, imported: &[ImportedTheme]) -> Option<&str> {
        Some(match self {
            Self::Default => return None,
            Self::GitHubLight => "GitHub Light",
            Self::GitHubDark => "GitHub Dark",
            Self::Dracula => "Dracula",
            Self::OneDark => "One Dark",
            Self::Nord => "Nord",
            Self::LightPlus => "VS Code Light+",
            Self::OneLight => "Atom One Light",
            Self::SolarizedLight => "Solarized Light",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::Imported(i) => &imported.get(i)?.name,
        })
    }

    pub fn colors(self, imported: &[ImportedTheme]) -> Option<ThemeColors> {
        // Token order: keyword, type, string, number, comment, function,
        // attribute, constant, tag, property. Built-ins adapt these palettes to our lexer.
        Some(match self {
            Self::Default => return None,
            Self::Imported(i) => imported.get(i)?.colors,
            // https://github.com/primer/github-vscode-theme
            Self::GitHubLight => ThemeColors::preset(
                0xffffff,
                0x24292f,
                [
                    0xcf222e, 0x953800, 0x0a3069, 0x0550ae, 0x57606a, 0x8250df, 0x116329, 0x0550ae,
                    0x116329, 0x0550ae,
                ],
            ),
            Self::GitHubDark => ThemeColors::preset(
                0x0d1117,
                0xc9d1d9,
                [
                    0xff7b72, 0xffa657, 0xa5d6ff, 0x79c0ff, 0x8b949e, 0xd2a8ff, 0x7ee787, 0x79c0ff,
                    0x7ee787, 0x79c0ff,
                ],
            ),
            // https://draculatheme.com/spec
            Self::Dracula => ThemeColors::preset(
                0x282a36,
                0xf8f8f2,
                [
                    0xff79c6, 0x8be9fd, 0xf1fa8c, 0xbd93f9, 0x6272a4, 0x50fa7b, 0x50fa7b, 0xbd93f9,
                    0xff79c6, 0x8be9fd,
                ],
            ),
            // https://github.com/Binaryify/OneDark-Pro
            Self::OneDark => ThemeColors::preset(
                0x282c34,
                0xabb2bf,
                [
                    0xc678dd, 0xe5c07b, 0x98c379, 0xd19a66, 0x7f848e, 0x61afef, 0xd19a66, 0xd19a66,
                    0xe06c75, 0xe06c75,
                ],
            ),
            // https://www.nordtheme.com/docs/colors-and-palettes/
            Self::Nord => ThemeColors::preset(
                0x2e3440,
                0xd8dee9,
                [
                    0x81a1c1, 0x8fbcbb, 0xa3be8c, 0xb48ead, 0x7b88a1, 0x88c0d0, 0x8fbcbb, 0x81a1c1,
                    0x81a1c1, 0x88c0d0,
                ],
            ),
            // https://github.com/microsoft/vscode/blob/main/extensions/theme-defaults/themes/light_plus.json
            Self::LightPlus => ThemeColors::preset(
                0xffffff,
                0x000000,
                [
                    0x0000ff, 0x267f99, 0xa31515, 0x098658, 0x008000, 0x795e26, 0xe50000, 0x0070c1,
                    0x800000, 0x001080,
                ],
            ),
            // https://github.com/akamud/vscode-theme-onelight
            Self::OneLight => ThemeColors::preset(
                0xfafafa,
                0x383a42,
                [
                    0xa626a4, 0xc18401, 0x50a14f, 0x986801, 0xa0a1a7, 0x4078f2, 0x986801, 0x986801,
                    0xe45649, 0xe45649,
                ],
            ),
            // https://github.com/microsoft/vscode/tree/main/extensions/theme-solarized-light
            Self::SolarizedLight => ThemeColors::preset(
                0xfdf6e3,
                0x657b83,
                [
                    0x859900, 0xb58900, 0x2aa198, 0xd33682, 0x93a1a1, 0x268bd2, 0xb58900, 0xcb4b16,
                    0x268bd2, 0x6c71c4,
                ],
            ),
            // https://catppuccin.com/palette/
            Self::CatppuccinLatte => ThemeColors::preset(
                0xeff1f5,
                0x4c4f69,
                [
                    0x8839ef, 0xdf8e1d, 0x40a02b, 0xfe640b, 0x8c8fa1, 0x1e66f5, 0xdf8e1d, 0xfe640b,
                    0x1e66f5, 0x209fb5,
                ],
            ),
            Self::CatppuccinMocha => ThemeColors::preset(
                0x1e1e2e,
                0xcdd6f4,
                [
                    0xcba6f7, 0xf9e2af, 0xa6e3a1, 0xfab387, 0x9399b2, 0x89b4fa, 0xf9e2af, 0xfab387,
                    0x89b4fa, 0x94e2d5,
                ],
            ),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeColors {
    pub background: u32,
    pub foreground: u32,
    tokens: [Option<u32>; TokenKind::ALL.len() - 1],
}

impl ThemeColors {
    fn preset(background: u32, foreground: u32, tokens: [u32; 10]) -> Self {
        Self {
            background,
            foreground,
            tokens: tokens.map(Some),
        }
    }

    pub fn token(self, kind: TokenKind) -> u32 {
        if kind == TokenKind::Plain {
            self.foreground
        } else {
            self.tokens[kind as usize - 1].unwrap_or(self.foreground)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedTheme {
    pub name: String,
    pub colors: ThemeColors,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeImportError {
    Read,
    Format,
    TooLarge,
    Include,
    NoSyntaxColors,
}

/// A VS Code theme is data, not an extension. Includes are limited to JSON
/// files under the folder picked by the user, with at most five files in a chain.
pub fn import_vscode_theme(path: &Path) -> Result<ImportedTheme, ThemeImportError> {
    let path = path.canonicalize().map_err(|_| ThemeImportError::Read)?;
    let folder = path.parent().ok_or(ThemeImportError::Read)?;
    let mut import = Import::default();
    let document = read_theme(folder, &path, &mut import, 0)?;
    if import.tokens.iter().all(Option::is_none) {
        return Err(ThemeImportError::NoSyntaxColors);
    }
    let file_name = path
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("Imported theme");
    let name: String = document
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(file_name)
        .chars()
        .filter(|c| !c.is_control())
        .take(72)
        .collect();
    let dark = import.background.map_or(import.dark.unwrap_or(true), |bg| {
        relative_luminance(bg) < 0.18
    });
    Ok(ImportedTheme {
        name: if name.trim().is_empty() {
            "Imported theme".into()
        } else {
            name.trim().into()
        },
        colors: ThemeColors {
            background: import
                .background
                .unwrap_or(if dark { 0x1e1e1e } else { 0xffffff }),
            foreground: import
                .foreground
                .unwrap_or(if dark { 0xd4d4d4 } else { 0x24292f }),
            tokens: import.tokens,
        },
    })
}

#[derive(Default)]
struct Import {
    foreground: Option<u32>,
    background: Option<u32>,
    dark: Option<bool>,
    tokens: [Option<u32>; 10],
}

fn read_theme(
    folder: &Path,
    path: &Path,
    import: &mut Import,
    depth: usize,
) -> Result<Value, ThemeImportError> {
    if depth >= 5 {
        return Err(ThemeImportError::Include);
    }
    let doc = read_json(path)?;
    if !doc.is_object() {
        return Err(ThemeImportError::Format);
    }
    if let Some(include) = doc.get("include") {
        let base = relative_file(folder, path, include)?;
        read_theme(folder, &base, import, depth + 1)?;
    }
    let colors = &doc["colors"];
    import.background = parse_color(&colors["editor.background"]).or(import.background);
    import.foreground = parse_color(&colors["editor.foreground"]).or(import.foreground);
    import.dark = match doc["type"].as_str() {
        Some("light" | "hcLight") => Some(false),
        Some("dark" | "hc") => Some(true),
        _ => import.dark,
    };
    match &doc["tokenColors"] {
        Value::Array(rules) => import.add_rules(rules),
        value @ Value::String(_) => {
            let path = relative_file(folder, path, value)?;
            let external = read_json(&path)?;
            import.add_rules(external.as_array().ok_or(ThemeImportError::Format)?);
        }
        _ => {}
    }
    Ok(doc)
}

fn relative_file(
    folder: &Path,
    current: &Path,
    value: &Value,
) -> Result<std::path::PathBuf, ThemeImportError> {
    let path = Path::new(value.as_str().ok_or(ThemeImportError::Include)?);
    if path.components().any(|c| {
        !matches!(
            c,
            Component::Normal(_) | Component::CurDir | Component::ParentDir
        )
    }) {
        return Err(ThemeImportError::Include);
    }
    let path = current
        .parent()
        .ok_or(ThemeImportError::Include)?
        .join(path);
    let path = path.canonicalize().map_err(|_| ThemeImportError::Include)?;
    if !path.starts_with(folder) {
        return Err(ThemeImportError::Include);
    }
    Ok(path)
}

fn read_json(path: &Path) -> Result<Value, ThemeImportError> {
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json") || e.eq_ignore_ascii_case("jsonc"))
    {
        return Err(ThemeImportError::Format);
    }
    if !path.is_file() {
        return Err(ThemeImportError::Read);
    }
    let file = File::open(path).map_err(|_| ThemeImportError::Read)?;
    let mut bytes = Vec::new();
    file.take(MAX_THEME_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ThemeImportError::Read)?;
    if bytes.len() as u64 > MAX_THEME_BYTES {
        return Err(ThemeImportError::TooLarge);
    }
    serde_json_lenient::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
        .map_err(|_| ThemeImportError::Format)
}

fn parse_color(value: &Value) -> Option<u32> {
    let hex = value.as_str()?.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = |hex: &str| u32::from_str_radix(hex, 16).ok();
    match hex.len() {
        3 | 4 => {
            let n = rgb(&hex[..3])?;
            Some((n & 0xf00) * 0x1100 | (n & 0x0f0) * 0x110 | (n & 0xf) * 0x11)
        }
        6 | 8 => rgb(&hex[..6]),
        _ => None,
    }
}

// One representative color per review-lexer token. Generic selectors take
// priority over language-specific variants for the same scope.
const SCOPES: [&[&str]; 10] = [
    &["keyword", "storage"],
    &[
        "entity.name.type",
        "support.type",
        "entity.name.class",
        "support.class",
    ],
    &["string"],
    &["constant.numeric"],
    &["comment"],
    &[
        "entity.name.function",
        "support.function",
        "variable.function",
    ],
    &["entity.other.attribute-name", "meta.annotation"],
    &["constant.language", "variable.other.constant", "constant"],
    &["entity.name.tag"],
    &[
        "variable.other.property",
        "support.type.property-name",
        "meta.object-literal.key",
    ],
];

impl Import {
    fn add_rules(&mut self, rules: &[Value]) {
        let mut ranks = [usize::MAX; 10];
        for rule in rules {
            let Some(color) = parse_color(&rule["settings"]["foreground"]) else {
                continue;
            };
            let scope = &rule["scope"];
            if scope.is_null() {
                self.foreground.get_or_insert(color);
                continue;
            }
            let mut add_scope = |scope: &str| {
                for scope in scope.split(',').map(str::trim) {
                    if scope.contains(char::is_whitespace) {
                        continue;
                    }
                    for (token, names) in SCOPES.iter().enumerate() {
                        for (order, &base) in names.iter().enumerate() {
                            let variant = scope
                                .strip_prefix(base)
                                .is_some_and(|suffix| suffix.starts_with('.'));
                            // Don't use numeric rules for other constants.
                            let numeric =
                                base == "constant" && scope.starts_with("constant.numeric");
                            if !(scope == base || (variant && !numeric)) {
                                continue;
                            }
                            let rank = order + if variant { 10 } else { 0 };
                            if rank <= ranks[token] {
                                ranks[token] = rank;
                                self.tokens[token] = Some(color);
                            }
                        }
                    }
                }
            };
            if let Some(scope) = scope.as_str() {
                add_scope(scope);
            } else if let Some(scopes) = scope.as_array() {
                scopes.iter().filter_map(Value::as_str).for_each(add_scope);
            }
        }
    }
}

pub fn relative_luminance(color: u32) -> f32 {
    let channel = |shift: u32| {
        let value = ((color >> shift) & 255) as f32 / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("rb-theme-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, content: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn imports_jsonc_and_keeps_generic_rules_above_language_variants() {
        let f = Fixture::new();
        let path = f.file(
            "example.jsonc",
            r##"{
          // A normal VS Code theme with comments and trailing commas.
          "name": "Example Light",
          "type": "light",
          "colors": { "editor.background": "#fff", "editor.foreground": "#3456", },
          "tokenColors": [
            {"scope": ["keyword", "storage"], "settings": {"foreground": "#299"}},
            {"scope": "keyword.control.ts", "settings": {"foreground": "#c00"}},
            {"scope": "comment, string", "settings": {"foreground": "#556677bb"}},
            {"scope": "constant.numeric", "settings": {"foreground": "#553311"}},
            {"scope": "source.rust entity.name.function", "settings": {"foreground": "#f0f"}},
          ],
        }"##,
        );
        let theme = import_vscode_theme(&path).unwrap();
        assert_eq!(theme.name, "Example Light");
        assert_eq!(theme.colors.background, 0xffffff);
        assert_eq!(theme.colors.token(TokenKind::Plain), 0x334455);
        assert_eq!(theme.colors.token(TokenKind::Keyword), 0x229999);
        assert_eq!(theme.colors.token(TokenKind::Number), 0x553311);
        assert_eq!(theme.colors.token(TokenKind::Constant), 0x334455);
        assert_eq!(theme.colors.token(TokenKind::String), 0x556677);
        assert_eq!(theme.colors.token(TokenKind::Comment), 0x556677);
        assert_eq!(theme.colors.token(TokenKind::Function), 0x334455);
    }

    #[test]
    fn resolves_local_base_and_rule_files_and_preserves_a_copy_after_deletion() {
        use crate::persistence::{AppSettings, LocalStore};

        let f = Fixture::new();
        f.file(
            "tokens.json",
            r##"[{"scope":"string","settings":{"foreground":"#757575"}}]"##,
        );
        f.file(
            "base.json",
            r##"{"type":"light","tokenColors":"tokens.json"}"##,
        );
        let path = f.file(
            "leaf.json",
            r##"{
          "include":"base.json",
          "colors":{"editor.background":"#fedcba"},
          "tokenColors":[{"scope":"keyword","settings":{"foreground":"#aabbcc"}}]
        }"##,
        );
        let leaf = import_vscode_theme(&path).unwrap();
        assert_eq!(leaf.name, "leaf");
        assert_eq!(leaf.colors.background, 0xfedcba);
        assert_eq!(leaf.colors.token(TokenKind::String), 0x757575);
        assert_eq!(leaf.colors.token(TokenKind::Keyword), 0xaabbcc);

        let store = LocalStore::new(f.0.join("settings"));
        let settings = AppSettings {
            diff_theme: ThemeChoice::Imported(0),
            imported_diff_themes: vec![leaf.clone()],
            ..Default::default()
        };
        store.save_settings(&settings).unwrap();
        fs::remove_file(path).unwrap();
        let saved = store.load_settings();
        assert_eq!(saved.diff_theme, ThemeChoice::Imported(0));
        assert_eq!(saved.imported_diff_themes, [leaf]);
        let old = AppSettings::from_value(&serde_json::json!({"fontSize": 15})).unwrap();
        assert_eq!(old.diff_theme, ThemeChoice::Default);
        assert!(old.imported_diff_themes.is_empty());
    }

    #[test]
    fn rejects_missing_circular_and_outside_includes_and_bad_themes() {
        let f = Fixture::new();
        fs::create_dir(f.0.join("sub")).unwrap();
        f.file("outside.json", "{}");
        let escape = f.file("sub/escape.json", r#"{"include":"../outside.json"}"#);
        let remote = f.file(
            "remote.json",
            r#"{"include":"https://example.invalid/theme.json"}"#,
        );
        let circular = f.file("circular.json", r#"{"include":"./circular.json"}"#);
        let missing = f.file("missing.json", r#"{"include":"./absent.json"}"#);
        for path in [escape, remote, circular, missing] {
            assert_eq!(import_vscode_theme(&path), Err(ThemeImportError::Include));
        }
        let empty = f.file("no-colors.json", r#"{"colors":{}}"#);
        assert_eq!(
            import_vscode_theme(&empty),
            Err(ThemeImportError::NoSyntaxColors)
        );
        let malformed = f.file("malformed.json", "[]{");
        assert_eq!(
            import_vscode_theme(&malformed),
            Err(ThemeImportError::Format)
        );
        let too_large = f.file("big.json", "");
        fs::File::options()
            .write(true)
            .open(&too_large)
            .unwrap()
            .set_len(MAX_THEME_BYTES + 1)
            .unwrap();
        assert_eq!(
            import_vscode_theme(&too_large),
            Err(ThemeImportError::TooLarge)
        );
    }
}
