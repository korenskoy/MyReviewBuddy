use std::{collections::HashSet, sync::OnceLock};

use gpui::{font, px, Font, FontStyle, FontWeight, Pixels, TextSystem, Window};
use review_buddy_core::persistence::AppSettings;

use crate::gpui_ui::i18n::t;

#[allow(dead_code)] // Each renderer uses only its selection metadata.
#[path = "../font_catalog.rs"]
mod catalog;
pub(super) use catalog::{Catalog, SYSTEM};

#[derive(Clone, Debug)]
pub(crate) struct CodeTypography {
    pub font: Font,
    pub size: Pixels,
    pub row_height: Pixels,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FontLimit {
    Family,
    Style,
    Variation,
    Traits,
}

impl FontLimit {
    pub fn message(self) -> &'static str {
        match self {
            Self::Family => t("The saved face is unavailable. Showing the system monospace face.", "Сохранённая гарнитура недоступна. Используется системная моноширинная гарнитура."),
            Self::Style => t("The saved style is unavailable. Showing the default style.", "Сохранённое начертание недоступно. Используется начертание по умолчанию."),
            Self::Variation => t("GPUI 0.2.2 cannot select a named variable instance. Showing the default style.", "GPUI 0.2.2 не может выбрать именованное начертание вариативного шрифта. Используется начертание по умолчанию."),
            Self::Traits => t("GPUI 0.2.2 cannot identify this style by weight and slant alone. Showing the default style.", "GPUI 0.2.2 не может определить начертание по толщине и наклону. Используется начертание по умолчанию."),
        }
    }
}

impl CodeTypography {
    pub(crate) fn from_settings(settings: &AppSettings, window: &Window) -> Self {
        Self::resolve(settings, window).0
    }

    pub(super) fn resolve(settings: &AppSettings, window: &Window) -> (Self, Option<FontLimit>) {
        let catalog = Catalog::installed();
        let text = window.text_system();
        let family = settings
            .code_font_face
            .as_deref()
            .or_else(|| system_catalog_family(window));
        let style = settings.code_font_style.as_deref();
        let selection = match family {
            Some(name) if catalog.family(Some(name)).is_none() => Err(FontLimit::Family),
            _ => named_font(
                catalog,
                family,
                style.unwrap_or_else(|| usable_default(catalog, family, text)),
                text,
            ),
        };
        let (font, limit) = match selection {
            Ok(font) => (font, None),
            Err(limit) => {
                let font = (limit != FontLimit::Family)
                    .then(|| {
                        named_font(catalog, family, usable_default(catalog, family, text), text)
                            .ok()
                    })
                    .flatten()
                    .unwrap_or_else(|| system_font(catalog, text));
                (font, Some(limit))
            }
        };
        let size = settings.code_size();
        (
            Self {
                font,
                size: px(size as f32),
                row_height: px((size * settings.code_spacing()) as f32),
            },
            limit,
        )
    }
}

fn available(name: &str, text: &TextSystem) -> bool {
    static GPUI_FAMILIES: OnceLock<HashSet<String>> = OnceLock::new();
    GPUI_FAMILIES
        .get_or_init(|| text.all_font_names().into_iter().collect())
        .contains(name)
}

// Use the styles of the actual GPUI default when its CoreText system face is hidden.
pub(super) fn system_catalog_family(window: &Window) -> Option<&'static str> {
    let catalog = Catalog::installed();
    let text = window.text_system();
    if catalog
        .system_family()
        .is_some_and(|name| available(name, text))
    {
        return None;
    }
    fallback_family(text)
}

fn fallback_family(text: &TextSystem) -> Option<&'static str> {
    let catalog = Catalog::installed();
    ["Menlo", "Monaco", "DejaVu Sans Mono"]
        .into_iter()
        .filter_map(|name| catalog.family(Some(name)))
        .chain(catalog.families())
        .find(|name| available(name, text))
}

pub(super) fn default_style(family: Option<&str>, window: &Window) -> &'static str {
    usable_default(Catalog::installed(), family, window.text_system())
}

fn usable_default(
    catalog: &'static Catalog,
    family: Option<&str>,
    text: &TextSystem,
) -> &'static str {
    let preferred = catalog.style(family, None);
    if named_font(catalog, family, preferred, text).is_ok() {
        preferred
    } else {
        catalog
            .styles(family)
            .find(|style| named_font(catalog, family, style, text).is_ok())
            .unwrap_or(preferred)
    }
}

fn system_font(catalog: &Catalog, text: &TextSystem) -> Font {
    let name = catalog
        .system_family()
        .filter(|name| available(name, text))
        .or_else(|| fallback_family(text))
        .unwrap_or("Menlo");
    font(name.to_owned())
}

fn named_font(
    catalog: &Catalog,
    family: Option<&str>,
    style: &str,
    text: &TextSystem,
) -> Result<Font, FontLimit> {
    if family.is_none() && style == "Regular" {
        return Ok(system_font(catalog, text));
    }
    let name = family
        .or_else(|| catalog.system_family())
        .filter(|name| available(name, text))
        .ok_or(FontLimit::Family)?;
    let face = catalog.exact_face(family, style).ok_or(FontLimit::Style)?;
    // GPUI only accepts family, weight and slant. Don't approximate another instance.
    if !face.coords.is_empty() {
        return Err(FontLimit::Variation);
    }
    if !catalog.unique_normal_width(family, face) {
        return Err(FontLimit::Traits);
    }
    Ok(Font {
        weight: FontWeight(f32::from(face.weight)),
        style: match face.style {
            fontdb::Style::Normal => FontStyle::Normal,
            fontdb::Style::Italic => FontStyle::Italic,
            fontdb::Style::Oblique => FontStyle::Oblique,
        },
        ..font(name.to_owned())
    })
}

pub(super) fn style_is_selectable(family: Option<&str>, style: &str, window: &Window) -> bool {
    named_font(Catalog::installed(), family, style, window.text_system()).is_ok()
}
