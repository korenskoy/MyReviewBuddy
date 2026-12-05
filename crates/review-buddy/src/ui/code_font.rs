//! Installed code faces and styles, separate from egui's UI fonts.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use egui::epaint::text::{FontTweak, VariationCoords};
use egui::text::LayoutJob;
use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, FontId, TextFormat, Ui};
use review_buddy_core::persistence::AppSettings;
use skrifa::{
    instance::{LocationRef, Size},
    raw::types::NameId,
    FontRef, MetadataProvider,
};

pub const SYSTEM: &str = "System Default";
const SYSTEM_PATHS: &[&str] = &[
    "/System/Library/Fonts/SFNSMono.ttf",
    "/System/Library/Fonts/SFNSMonoItalic.ttf",
    "/System/Library/Fonts/Menlo.ttc",
];

#[derive(Debug)]
struct Face {
    path: PathBuf,
    index: u32,
    coords: VariationCoords,
    distance_from_regular: u16,
}

impl Face {
    fn load(&self) -> Option<FontData> {
        let bytes = std::fs::read(&self.path).ok()?;
        FontRef::from_index(&bytes, self.index).ok()?;
        Some(FontData {
            index: self.index,
            ..FontData::from_owned(bytes).tweak(FontTweak {
                coords: self.coords.clone(),
                ..Default::default()
            })
        })
    }
}

type Styles = BTreeMap<String, Face>;

#[derive(Default)]
pub struct Catalog {
    families: BTreeMap<String, Styles>,
    system: Styles,
}

impl Catalog {
    pub fn installed() -> &'static Self {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            let mut db = fontdb::Database::new();
            #[cfg(target_os = "macos")]
            if let Some(paths) = registered_font_paths() {
                for path in paths {
                    let _ = db.load_font_file(path);
                }
                // CoreText can omit the user domain in restricted processes.
                if let Some(home) = std::env::var_os("HOME") {
                    db.load_fonts_dir(PathBuf::from(home).join("Library/Fonts"));
                }
            } else {
                db.load_system_fonts();
            }
            #[cfg(not(target_os = "macos"))]
            db.load_system_fonts();

            let mut system = fontdb::Database::new();
            for path in SYSTEM_PATHS {
                let _ = system.load_font_file(path);
            }
            let mut system = Self::read_catalog(&system, true);
            let system = SYSTEM_PATHS
                .iter()
                .find_map(|path| {
                    let family = system
                        .iter()
                        .find(|(_, styles)| styles.values().any(|f| f.path == PathBuf::from(path)))?
                        .0
                        .clone();
                    system.remove(&family)
                })
                .unwrap_or_default();
            Catalog {
                families: Self::read_catalog(&db, false),
                system,
            }
        })
    }

    fn read_catalog(db: &fontdb::Database, system: bool) -> BTreeMap<String, Styles> {
        let mut families = BTreeMap::<String, Styles>::new();
        for info in db.faces() {
            let fontdb::Source::File(path) = &info.source else {
                continue;
            };
            let Some((family, _)) = info.families.first() else {
                continue;
            };
            if !system && family.starts_with('.') {
                continue;
            }
            let mut add = |name: String, coords, weight: u16, italic| {
                let face = Face {
                    path: path.clone(),
                    index: info.index,
                    coords,
                    distance_from_regular: weight.abs_diff(400).min(999)
                        + if italic { 1000 } else { 0 },
                };
                families
                    .entry(family.clone())
                    .or_default()
                    .entry(name)
                    .or_insert(face);
            };
            db.with_face_data(info.id, |bytes, index| {
                let Ok(font) = FontRef::from_index(bytes, index) else {
                    return;
                };
                let name = |id| {
                    font.localized_strings(id)
                        .english_or_first()
                        .map(|s| s.to_string())
                };
                let style = name(NameId::TYPOGRAPHIC_SUBFAMILY_NAME)
                    .or_else(|| name(NameId::SUBFAMILY_NAME))
                    .unwrap_or_else(|| "Regular".into());
                let axes = font.axes();
                let italic = info.style != fontdb::Style::Normal;
                if system || is_fixed_pitch(&font, LocationRef::default()) {
                    add(style, VariationCoords::default(), info.weight.0, italic);
                }
                for instance in font.named_instances().iter() {
                    if !system && !is_fixed_pitch(&font, (&instance.location()).into()) {
                        continue;
                    }
                    let Some(style) = name(instance.subfamily_name_id()) else {
                        continue;
                    };
                    let mut weight = info.weight.0;
                    let mut italic = italic;
                    let coords = VariationCoords::new(axes.iter().zip(instance.user_coords()).map(
                        |(axis, value)| {
                            match axis.tag().to_be_bytes() {
                                [b'w', b'g', b'h', b't'] => weight = value as u16,
                                [b'i', b't', b'a', b'l'] | [b's', b'l', b'n', b't'] => {
                                    italic |= value != 0.0
                                }
                                _ => {}
                            }
                            (axis.tag(), value)
                        },
                    ));
                    add(style, coords, weight, italic);
                }
            });
        }
        families
    }

    pub fn families(&self) -> impl Iterator<Item = &str> {
        self.families.keys().map(String::as_str)
    }

    pub fn family<'a>(&'a self, saved: Option<&str>) -> Option<&'a str> {
        self.families
            .get_key_value(saved?)
            .map(|(name, _)| name.as_str())
    }

    fn styles_for(&self, face: Option<&str>) -> Option<&Styles> {
        if let Some(face) = face {
            self.families.get(face)
        } else {
            Some(&self.system)
        }
    }

    pub fn styles(&self, face: Option<&str>) -> impl Iterator<Item = &str> {
        let names = self
            .styles_for(face)
            .into_iter()
            .flat_map(|styles| styles.keys().map(String::as_str));
        let system = face.is_none();
        system
            .then_some("Regular")
            .into_iter()
            .chain(names.filter(move |name| !system || *name != "Regular"))
    }

    pub fn style<'a>(&'a self, face: Option<&str>, preferred: Option<&str>) -> &'a str {
        let styles = self.styles_for(face);
        if let Some((name, _)) = preferred.and_then(|name| styles?.get_key_value(name)) {
            return name;
        }
        if face.is_none() {
            return "Regular";
        }
        styles
            .and_then(|styles| {
                styles
                    .iter()
                    .min_by_key(|(name, f)| (f.distance_from_regular, name.as_str() != "Regular"))
            })
            .map_or("Regular", |(name, _)| name.as_str())
    }

    fn selected(&self, family: Option<&str>, style: Option<&str>) -> Option<&Face> {
        let styles = self.styles_for(family)?;
        let style = self.style(family, style);
        if family.is_none() && style == "Regular" {
            return None;
        }
        styles.get(style)
    }
}

// Some installed fonts (including Monaco) have fixed-width glyphs but do not set the
// fixed-pitch flag. Check the actual ASCII advances, including for variable instances.
fn is_fixed_pitch(font: &FontRef<'_>, location: LocationRef<'_>) -> bool {
    let map = font.charmap();
    let metrics = font.glyph_metrics(Size::unscaled(), location);
    let advance = |c: char| map.map(c).and_then(|id| metrics.advance_width(id));
    let Some(width) = advance('M').filter(|w| *w > 0.0) else {
        return false;
    };
    (' '..='~').all(|c| advance(c).is_some_and(|w| (w - width).abs() <= 0.5))
}

/// CoreText includes active user fonts registered outside the standard font directories.
#[cfg(target_os = "macos")]
fn registered_font_paths() -> Option<std::collections::BTreeSet<PathBuf>> {
    use core_foundation::{
        array::{CFArray, CFArrayRef},
        base::TCFType,
        url::CFURL,
    };

    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        fn CTFontManagerCopyAvailableFontURLs() -> CFArrayRef;
    }
    // The Copy rule gives us ownership of an array of CFURL objects.
    let urls = unsafe {
        let urls = CTFontManagerCopyAvailableFontURLs();
        if urls.is_null() {
            return None;
        }
        CFArray::<CFURL>::wrap_under_create_rule(urls)
    };
    Some(urls.iter().filter_map(|url| url.to_path()).collect())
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
                .and_then(Face::load)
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
        let data = bold_italic.load().unwrap();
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
        let catalog = Catalog::installed();
        let Some(face) = catalog
            .families
            .values()
            .chain([&catalog.system])
            .flat_map(|styles| styles.values())
            .find(|f| {
                f.coords
                    .as_ref()
                    .iter()
                    .any(|(tag, value)| tag.to_be_bytes() == *b"wght" && *value >= 600.0)
            })
        else {
            // Some macOS installations have no registered variable mono font with named weights.
            return;
        };
        let data = face.load().unwrap();
        assert_eq!(data.tweak.coords, face.coords);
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
