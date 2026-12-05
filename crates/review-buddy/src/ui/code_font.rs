//! egui code fonts, separate from the UI fonts.

use std::sync::Arc;

use egui::epaint::text::{FontTweak, VariationCoords};
use egui::text::LayoutJob;
use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, FontId, TextFormat, Ui};
use review_buddy_core::persistence::AppSettings;
use skrifa::FontRef;

#[allow(dead_code)] // Each renderer uses only its selection metadata.
#[path = "../font_catalog.rs"]
mod catalog;
use catalog::Face;
pub use catalog::{Catalog, SYSTEM};

fn load(face: &Face) -> Option<FontData> {
    let bytes = std::fs::read(&face.path).ok()?;
    FontRef::from_index(&bytes, face.index).ok()?;
    Some(FontData {
        index: face.index,
        ..FontData::from_owned(bytes).tweak(FontTweak {
            coords: VariationCoords::new(face.coords.iter().copied()),
            ..Default::default()
        })
    })
}

pub(super) struct FontSelection {
    base: FontDefinitions,
    requested: (Option<String>, Option<String>),
    family: FontFamily,
    generation: u64,
    ready: bool,
}

impl FontSelection {
    pub fn new(ctx: &Context, base: FontDefinitions, settings: &AppSettings) -> Self {
        let mut selection = Self {
            base,
            requested: (None, None),
            family: FontFamily::Monospace,
            generation: 0,
            ready: true,
        };
        selection.update(ctx, settings);
        if selection.generation == 0 {
            ctx.set_fonts(selection.base.clone());
        }
        selection
    }

    fn update(&mut self, ctx: &Context, settings: &AppSettings) {
        let request = (&settings.code_font_face, &settings.code_font_style);
        if (&self.requested.0, &self.requested.1) == request {
            return;
        }
        self.requested = (request.0.clone(), request.1.clone());
        let data = if request.0.is_some() || request.1.is_some() {
            Catalog::installed()
                .selected(request.0.as_deref(), request.1.as_deref())
                .and_then(load)
        } else {
            None
        };
        if data.is_none() && self.family == FontFamily::Monospace {
            return;
        }
        let mut fonts = self.base.clone();
        self.generation += 1;
        self.family = if let Some(data) = data {
            let name = format!("review-code-{}", self.generation);
            let family = FontFamily::Name(name.clone().into());
            let mut list = fonts.families[&FontFamily::Monospace].clone();
            list.insert(0, name.clone());
            fonts.font_data.insert(name, Arc::new(data));
            fonts.families.insert(family.clone(), list);
            family
        } else {
            FontFamily::Monospace
        };
        self.ready = self.family == FontFamily::Monospace;
        ctx.set_fonts(fonts);
    }

    pub fn font(&mut self, ctx: &Context, settings: &AppSettings) -> FontId {
        let before = self.generation;
        self.update(ctx, settings);
        if before != self.generation {
            // egui activates new font definitions at the start of the next pass.
            ctx.request_discard("code font changed");
            ctx.request_repaint();
        }
        self.ready = self.ready || ctx.fonts(|f| f.families().contains(&self.family));
        let family = if self.ready {
            self.family.clone()
        } else {
            FontFamily::Monospace
        };
        FontId::new(settings.code_size() as f32, family)
    }
}

#[derive(Clone)]
pub struct CodeFont {
    pub id: FontId,
    pub line_height: f32,
}

impl CodeFont {
    const KEY: &str = "review-code-font";

    pub(super) fn set_current(&self, ctx: &Context) {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(Self::KEY), self.clone()));
    }

    pub fn current(ui: &Ui) -> Self {
        ui.data(|d| d.get_temp(egui::Id::new(Self::KEY)))
            .unwrap_or_else(|| Self {
                id: FontId::monospace(12.0),
                line_height: 20.0,
            })
    }

    pub fn format(&self, color: Color32) -> TextFormat {
        TextFormat {
            line_height: Some(self.line_height),
            ..TextFormat::simple(self.id.clone(), color)
        }
    }

    pub fn label(&self, text: impl Into<String>, color: Color32) -> egui::Label {
        egui::Label::new(LayoutJob::single_section(text.into(), self.format(color)))
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn catalog_resolves_real_macos_faces_and_collection_indices() {
        use skrifa::{raw::types::NameId, MetadataProvider};

        let catalog = Catalog::installed();
        let menlo = catalog
            .family(Some("Menlo"))
            .expect("Menlo is a registered macOS font");
        assert_eq!(
            catalog.styles(Some(menlo)).collect::<Vec<_>>(),
            ["Bold", "Bold Italic", "Italic", "Regular"]
        );
        let regular = catalog
            .selected(Some(menlo), Some("removed style"))
            .unwrap();
        let bold_italic = catalog.selected(Some(menlo), Some("Bold Italic")).unwrap();
        assert_eq!(regular.path, bold_italic.path);
        assert_ne!(regular.index, bold_italic.index);
        let data = load(bold_italic).unwrap();
        let font = FontRef::from_index(&data.font, data.index).unwrap();
        assert_eq!(
            font.localized_strings(NameId::SUBFAMILY_NAME)
                .english_or_first()
                .unwrap()
                .to_string(),
            "Bold Italic"
        );
        assert_eq!(
            catalog.styles(Some("Monaco")).collect::<Vec<_>>(),
            ["Regular"]
        );
        assert!(catalog.selected(Some("Removed"), Some("Bold")).is_none());
        assert!(catalog.selected(None, None).is_none());
    }

    #[test]
    fn a_named_variable_style_applies_actual_coordinates() {
        use skrifa::MetadataProvider;

        let catalog = Catalog::installed();
        let Some(face) = catalog
            .families()
            .map(Some)
            .chain([None])
            .flat_map(|family| {
                catalog
                    .styles(family)
                    .filter_map(move |style| catalog.exact_face(family, style))
            })
            .find(|f| {
                f.coords
                    .iter()
                    .any(|(tag, value)| tag.to_be_bytes() == *b"wght" && *value >= 600.0)
            })
        else {
            // Some macOS installations have no registered variable mono font with named weights.
            return;
        };
        let data = load(face).unwrap();
        assert_eq!(
            data.tweak.coords,
            VariationCoords::new(face.coords.iter().copied())
        );
        let chosen = FontRef::from_index(&data.font, data.index).unwrap();
        let regular = chosen
            .axes()
            .get_by_tag(skrifa::Tag::new(b"wght"))
            .unwrap()
            .default_value();
        assert!(data
            .tweak
            .coords
            .as_ref()
            .iter()
            .any(|(tag, value)| tag.to_be_bytes() == *b"wght" && *value != regular));
    }
}
