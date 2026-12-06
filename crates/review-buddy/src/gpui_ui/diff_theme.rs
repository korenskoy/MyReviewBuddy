use gpui::{rgb, Rgba};
use review_buddy_core::{
    highlight::{
        lexer::TokenKind,
        theme::{relative_luminance, ThemeColors},
    },
    persistence::AppSettings,
    LineKind,
};

use super::controls::Palette;

pub(super) struct DiffTheme {
    lines: [LineColors; 3],
    pub accent: Rgba,
    pub gutter: Rgba,
    pub divider: Rgba,
    custom: bool,
}

pub(super) struct LineColors {
    pub background: Rgba,
    pub emphasis: Rgba,
    pub sign: Rgba,
    tokens: [Rgba; TokenKind::ALL.len()],
}

impl LineColors {
    pub fn token(&self, kind: TokenKind) -> Rgba {
        self.tokens[kind as usize]
    }
}

impl DiffTheme {
    pub fn from_settings(s: &AppSettings, p: Palette) -> Self {
        let custom = s.diff_theme.colors(&s.imported_diff_themes);
        let background = custom.map_or(p.bg, |c| rgb(c.background & 0x00ff_ffff));
        let dark = luminance(background) < 0.18;
        let mode = |light, dark_color| rgb(if dark { dark_color } else { light });
        let gutter = if let Some(colors) = custom {
            readable(
                mix(background, rgb(colors.foreground & 0x00ff_ffff), 0.63),
                background,
            )
        } else {
            p.muted
        };
        let build_line = |previous_bg, sign, wash: Option<Rgba>| {
            let is_context = wash.is_none();
            let bg = if let (Some(_), Some(change)) = (custom, wash) {
                mix(background, change, 0.12)
            } else {
                previous_bg
            };
            let sign = if custom.is_some() && !is_context {
                readable(sign, bg)
            } else {
                sign
            };
            LineColors {
                background: bg,
                emphasis: Rgba {
                    a: if is_context { 0. } else { 0.22 },
                    ..sign
                },
                sign,
                tokens: TokenKind::ALL.map(|kind| {
                    custom.map_or_else(|| default_token(kind, p, dark), |c| token(c, kind, bg))
                }),
            }
        };
        let (added, removed) = change_markers(dark);
        Self {
            lines: [
                build_line(background, gutter, None),
                build_line(mode(0xe8f5ed, 0x142a24), added, Some(rgb(0x2da45b))),
                build_line(mode(0xffeeee, 0x312123), removed, Some(rgb(0xe04b55))),
            ],
            accent: if custom.is_some() {
                mode(0x005dbd, 0x84baff)
            } else {
                p.accent
            },
            gutter,
            divider: custom.map_or(p.border, |c| {
                mix(background, rgb(c.foreground & 0x00ff_ffff), 0.2)
            }),
            custom: custom.is_some(),
        }
    }

    pub fn line(&self, kind: LineKind) -> &LineColors {
        &self.lines[match kind {
            LineKind::Addition => 1,
            LineKind::Deletion => 2,
            _ => 0,
        }]
    }

    pub fn selected_line(&self, line: &LineColors) -> Rgba {
        if self.custom {
            mix(line.background, self.accent, 0.16)
        } else {
            Rgba {
                a: 0.23,
                ..self.accent
            }
        }
    }
}

pub(super) fn change_markers(dark: bool) -> (Rgba, Rgba) {
    (
        rgb(if dark { 0x7ac99a } else { 0x20653d }),
        rgb(if dark { 0xef9fa6 } else { 0x982e35 }),
    )
}

fn default_token(kind: TokenKind, p: Palette, dark: bool) -> Rgba {
    use TokenKind::*;
    match kind {
        Plain => p.text,
        Comment => p.muted,
        Keyword | Attribute => rgb(if dark { 0xccb2f3 } else { 0x713b95 }),
        Type | Tag => rgb(if dark { 0x86c7ed } else { 0x125583 }),
        String => rgb(if dark { 0xa2d3b2 } else { 0x216146 }),
        Number | Constant => rgb(if dark { 0xe9b38e } else { 0x874719 }),
        Function | Property => rgb(if dark { 0xe5cc92 } else { 0x685019 }),
    }
}

fn token(colors: ThemeColors, kind: TokenKind, background: Rgba) -> Rgba {
    readable(rgb(colors.token(kind) & 0x00ff_ffff), background)
}

fn mix(bg: Rgba, fg: Rgba, amount: f32) -> Rgba {
    let c = |bg, fg| bg * (1. - amount) + fg * amount;
    Rgba {
        r: c(bg.r, fg.r),
        g: c(bg.g, fg.g),
        b: c(bg.b, fg.b),
        a: 1.,
    }
}

fn luminance(color: Rgba) -> f32 {
    let c = |v: f32| (v * 255.).round() as u32;
    relative_luminance((c(color.r) << 16) | (c(color.g) << 8) | c(color.b))
}

fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Preserve theme colors unless they are difficult to read on the diff row's background.
fn readable(color: Rgba, bg: Rgba) -> Rgba {
    let bg_l = luminance(bg);
    if contrast(luminance(color), bg_l) >= 4.5 {
        return color;
    }
    let target = rgb(if bg_l < 0.18 { 0xffffff } else { 0x000000 });
    let (mut low, mut high) = (0., 1.);
    for _ in 0..8 {
        let mid = (low + high) / 2.;
        if contrast(luminance(mix(color, target, mid)), bg_l) >= 4.5 {
            high = mid;
        } else {
            low = mid;
        }
    }
    mix(color, target, high)
}

#[cfg(test)]
mod tests {
    use super::*;
    use review_buddy_core::highlight::theme::ThemeChoice;

    #[test]
    fn built_in_colors_keep_tokens_readable_on_all_three_line_kinds() {
        for (preset, dark_theme) in ThemeChoice::LIGHT
            .into_iter()
            .map(|preset| (preset, false))
            .chain(ThemeChoice::DARK.into_iter().map(|preset| (preset, true)))
        {
            for dark_ui in [true, false] {
                let s = AppSettings {
                    diff_theme: preset,
                    ..AppSettings::default()
                };
                let theme = DiffTheme::from_settings(&s, Palette::new(dark_ui));
                let base = theme.line(LineKind::Context).background;
                assert_eq!(base, rgb(preset.colors(&[]).unwrap().background));
                assert_eq!(luminance(base) < 0.18, dark_theme, "{preset:?}");
                for kind in [LineKind::Context, LineKind::Addition, LineKind::Deletion] {
                    let line = theme.line(kind);
                    if kind != LineKind::Context {
                        assert_ne!(line.background, base);
                    }
                    for token in TokenKind::ALL {
                        assert!(
                            contrast(luminance(line.token(token)), luminance(line.background))
                                >= 4.5,
                            "{preset:?} {kind:?} {token:?}"
                        );
                    }
                }
            }
        }
    }
}
