//! Installed monospace families and styles shared by both renderers.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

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
pub(crate) struct Face {
    pub path: PathBuf,
    pub index: u32,
    pub coords: Vec<(skrifa::Tag, f32)>,
    pub weight: u16,
    pub width: u16,
    pub style: fontdb::Style,
    distance_from_regular: u16,
}

type Styles = BTreeMap<String, Face>;

#[derive(Default)]
pub struct Catalog {
    families: BTreeMap<String, Styles>,
    system: Styles,
    system_family: Option<String>,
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
            let system_family = SYSTEM_PATHS.iter().find_map(|path| {
                system
                    .iter()
                    .find(|(_, styles)| styles.values().any(|f| f.path == Path::new(path)))
                    .map(|(family, _)| family.clone())
            });
            Catalog {
                families: Self::read_catalog(&db, false),
                system: system_family
                    .as_ref()
                    .and_then(|family| system.remove(family))
                    .unwrap_or_default(),
                system_family,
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
            let mut add = |name: String, coords, weight: u16, style: fontdb::Style| {
                let face = Face {
                    path: path.clone(),
                    index: info.index,
                    coords,
                    weight,
                    width: info.stretch.to_number(),
                    style,
                    distance_from_regular: weight.abs_diff(400).min(999)
                        + if style != fontdb::Style::Normal {
                            1000
                        } else {
                            0
                        },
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
                if system || is_fixed_pitch(&font, LocationRef::default()) {
                    add(style, Vec::new(), info.weight.0, info.style);
                }
                for instance in font.named_instances().iter() {
                    if !system && !is_fixed_pitch(&font, (&instance.location()).into()) {
                        continue;
                    }
                    let Some(style) = name(instance.subfamily_name_id()) else {
                        continue;
                    };
                    let mut weight = info.weight.0;
                    let mut kind = info.style;
                    let coords = axes
                        .iter()
                        .zip(instance.user_coords())
                        .map(|(axis, value)| {
                            match axis.tag().to_be_bytes() {
                                [b'w', b'g', b'h', b't'] => weight = value as u16,
                                [b'i', b't', b'a', b'l'] if value != 0.0 => {
                                    kind = fontdb::Style::Italic;
                                }
                                [b's', b'l', b'n', b't']
                                    if value != 0.0 && kind == fontdb::Style::Normal =>
                                {
                                    kind = fontdb::Style::Oblique;
                                }
                                _ => {}
                            }
                            (axis.tag(), value)
                        })
                        .collect();
                    add(style, coords, weight, kind);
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

    pub fn system_family(&self) -> Option<&str> {
        self.system_family.as_deref()
    }

    pub fn exact_face(&self, family: Option<&str>, style: &str) -> Option<&Face> {
        self.styles_for(family)?.get(style)
    }

    pub fn unique_normal_width(&self, family: Option<&str>, face: &Face) -> bool {
        face.width == 5
            && self.styles_for(family).is_some_and(|styles| {
                styles
                    .values()
                    .filter(|other| {
                        other.width == 5
                            && other.coords.is_empty()
                            && other.weight == face.weight
                            && other.style == face.style
                    })
                    .count()
                    == 1
            })
    }

    pub fn selected(&self, family: Option<&str>, style: Option<&str>) -> Option<&Face> {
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
