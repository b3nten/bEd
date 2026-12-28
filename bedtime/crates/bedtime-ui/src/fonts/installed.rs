//! Installed font families, discovered on a background thread, plus style
//! face resolution (regular, bold, italic, bold-italic, static and variable)
//! and on-demand system glyph fallback.
use super::{FallbackFaces, PrimaryFaces};
use bevy::prelude::*;
#[cfg(test)]
use egui::FontDefinitions;
use egui::{
    FontData,
    epaint::text::{FontTweak, VariationCoords},
};
use fontdb::{Database, Family, ID, Query, Source, Style, Weight};
use skrifa::MetadataProvider as _;
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::Arc,
    thread::JoinHandle,
};

/// An installed font family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledFamily {
    pub name: String,
    /// Every glyph has the same advance, as editors and terminals need.
    pub monospaced: bool,
}

/// The installed font families. Initialising this resource starts discovery on
/// a background thread; nothing waits for it. A theme naming an installed
/// family keeps its current fonts until discovery finishes.
#[derive(Resource)]
pub struct InstalledFonts(State);

enum State {
    Loading(JoinHandle<Catalog>),
    Ready(Catalog),
    Failed(String),
}

struct FallbackFace {
    id: ID,
    key: String,
    ranges: Vec<(u32, u32)>,
}

impl FallbackFace {
    fn contains(&self, codepoint: u32) -> bool {
        self.ranges
            .binary_search_by(|&(start, end)| {
                if codepoint < start {
                    std::cmp::Ordering::Greater
                } else if codepoint > end {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }
}

struct Catalog {
    database: Database,
    families: Vec<InstalledFamily>,
    fallbacks: Vec<FallbackFace>,
}

impl Default for InstalledFonts {
    fn default() -> Self {
        Self::discover(|| {
            let mut database = Database::new();
            database.load_system_fonts();
            database
        })
    }
}

impl InstalledFonts {
    /// Discover the fonts `load` puts in a database, on a background thread.
    pub(crate) fn discover(load: impl FnOnce() -> Database + Send + 'static) -> Self {
        let worker = std::thread::Builder::new()
            .name("installed-fonts".into())
            .spawn(move || Catalog::new(load()));
        Self(match worker {
            Ok(worker) => State::Loading(worker),
            Err(error) => State::Failed(format!("Couldn't look for installed fonts: {error}")),
        })
    }

    pub fn loading(&self) -> bool {
        matches!(self.0, State::Loading(_))
    }

    /// Why installed fonts aren't available.
    pub fn error(&self) -> Option<&str> {
        match &self.0 {
            State::Failed(error) => Some(error),
            _ => None,
        }
    }

    /// Installed families by name; empty until discovery finishes.
    pub fn families(&self) -> &[InstalledFamily] {
        match &self.0 {
            State::Ready(catalog) => &catalog.families,
            _ => &[],
        }
    }

    pub fn contains(&self, family: &str) -> bool {
        self.families().iter().any(|f| f.name == family)
    }

    /// Resolve `family`'s regular, bold, italic and bold-italic faces (static
    /// or variable), if `family` is installed.
    pub(crate) fn primary_faces(&self, family: &str) -> Option<PrimaryFaces> {
        let State::Ready(catalog) = &self.0 else {
            return None;
        };
        resolve_primary(&catalog.database, family)
    }

    /// Resolve an explicit fallback `family`'s faces, if it's installed.
    pub(crate) fn fallback_faces(&self, family: &str) -> Option<FallbackFaces> {
        let State::Ready(catalog) = &self.0 else {
            return None;
        };
        resolve_fallback_family(&catalog.database, family)
    }

    /// `family`'s regular, bold, italic and bold-italic faces in front of
    /// Default, if it's installed.
    #[cfg(test)]
    pub(crate) fn definitions(&self, family: &str) -> Option<FontDefinitions> {
        let primary = self.primary_faces(family)?;
        Some(super::build(Some(primary), &[]))
    }

    /// Find an installed vector-outline font covering `ch` that isn't already
    /// in `loaded_keys`.
    pub(crate) fn find_fallback(
        &self,
        ch: char,
        loaded_keys: &HashSet<String>,
    ) -> Option<(String, Arc<FontData>)> {
        let State::Ready(catalog) = &self.0 else {
            return None;
        };

        // For non-PUA characters on macOS, ask CoreText first so CJK, Arabic,
        // Hebrew, Devanagari, etc. get macOS's locale-appropriate cascade font.
        // PUA glyphs (Nerd Fonts, custom user symbol fonts like execv.ttf) go
        // straight to our user-first index since CoreText typically skips them.
        #[cfg(target_os = "macos")]
        if !is_pua(ch)
            && let Some(found) = find_via_macos(catalog, ch, loaded_keys)
        {
            return Some(found);
        }

        let cp = ch as u32;
        find_in_index(catalog, ch, cp, loaded_keys)
    }

    #[cfg(test)]
    fn find_fallback_in_catalog(
        &self,
        ch: char,
        loaded_keys: &HashSet<String>,
    ) -> Option<(String, Arc<FontData>)> {
        let State::Ready(catalog) = &self.0 else {
            return None;
        };
        find_in_index(catalog, ch, ch as u32, loaded_keys)
    }
}

fn find_in_index(
    catalog: &Catalog,
    ch: char,
    cp: u32,
    loaded_keys: &HashSet<String>,
) -> Option<(String, Arc<FontData>)> {
    for entry in &catalog.fallbacks {
        if loaded_keys.contains(&entry.key) || !entry.contains(cp) {
            continue;
        }
        let Some(data) = load_face_data(&catalog.database, entry.id) else {
            continue;
        };
        if super::face_covers(&data, ch) {
            return Some((entry.key.clone(), data));
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn is_pua(ch: char) -> bool {
    matches!(
        ch as u32,
        0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD
    )
}

#[cfg(target_os = "macos")]
fn find_via_macos(
    catalog: &Catalog,
    ch: char,
    loaded_keys: &HashSet<String>,
) -> Option<(String, Arc<FontData>)> {
    let (path, postscript) = super::macos::fallback_font_for_char(ch)?;

    // Prefer the matching entry in fontdb (gives us the exact face index for .ttc).
    let matched_id = catalog
        .database
        .faces()
        .find(|face| {
            let same_path = matches!(&face.source, Source::File(p) if *p == path);
            if !same_path {
                return false;
            }
            postscript
                .as_deref()
                .is_none_or(|ps| face.post_script_name == ps)
        })
        .map(|face| face.id);

    if let Some(id) = matched_id {
        let key = fallback_key(catalog.database.face(id)?);
        if loaded_keys.contains(&key) {
            return None;
        }
        let data = load_face_data(&catalog.database, id)?;
        if super::face_covers(&data, ch) {
            return Some((key, data));
        }
        return None;
    }

    // CoreText can occasionally point at a font outside fontdb's scan paths
    // (e.g. a system supplementary asset). Read it directly and pick the face
    // matching `postscript` (or the first face that covers `ch`).
    let bytes = std::fs::read(&path).ok()?;
    let count = match skrifa::raw::FileRef::new(&bytes) {
        Ok(skrifa::raw::FileRef::Collection(collection)) => collection.len(),
        _ => 1,
    };
    let ps_target = postscript.as_deref();
    let mut first_covering = None;
    for index in 0..count {
        let Ok(font) = skrifa::FontRef::from_index(&bytes, index) else {
            continue;
        };
        let Some(gid) = font.charmap().map(ch) else {
            continue;
        };
        if gid == skrifa::GlyphId::NOTDEF || font.outline_glyphs().get(gid).is_none() {
            continue;
        }
        let ps = font
            .localized_strings(skrifa::string::StringId::POSTSCRIPT_NAME)
            .english_or_first()
            .map(|s| s.to_string());
        if ps_target.is_some() && ps.as_deref() == ps_target {
            first_covering = Some((index, ps));
            break;
        }
        if first_covering.is_none() {
            first_covering = Some((index, ps));
        }
    }
    let (index, ps) = first_covering?;
    let key = format!(
        "System Fallback: {}#{index}",
        ps.as_deref()
            .unwrap_or_else(|| { path.file_name().and_then(|n| n.to_str()).unwrap_or("font") })
    );
    if loaded_keys.contains(&key) {
        return None;
    }
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    Some((key, Arc::new(data)))
}

fn load_face_data(database: &Database, id: ID) -> Option<Arc<FontData>> {
    database.with_face_data(id, |bytes, index| {
        let mut data = FontData::from_owned(bytes.to_vec());
        data.index = index;
        Arc::new(data)
    })
}

fn query_face(database: &Database, family: &str, weight: Weight, style: Style) -> Option<ID> {
    database.query(&Query {
        families: &[Family::Name(family)],
        weight,
        style,
        ..Query::default()
    })
}

/// If `data` is a variable font with a `wght` axis reaching bold, return a
/// copy pinned to bold (`700.0`, clamped to the axis range).
fn synthesize_variable_bold(data: &FontData) -> Option<Arc<FontData>> {
    let font = skrifa::FontRef::from_index(data.font.as_ref(), data.index).ok()?;
    let wght = font
        .axes()
        .iter()
        .find(|axis| axis.tag() == skrifa::Tag::new(b"wght"))?;
    if wght.max_value() < 600.0 || (wght.max_value() - wght.default_value()) < 100.0 {
        return None;
    }
    let target = 700.0_f32.clamp(wght.min_value(), wght.max_value());
    let mut cloned = data.clone();
    cloned.tweak.coords.push(b"wght", target);
    Some(Arc::new(cloned))
}

/// If `data` is a variable font with an `ital` or `slnt` axis, return a copy
/// pinned to its italic/slanted extreme.
fn synthesize_variable_italic(data: &FontData) -> Option<Arc<FontData>> {
    let font = skrifa::FontRef::from_index(data.font.as_ref(), data.index).ok()?;
    if let Some(ital) = font
        .axes()
        .iter()
        .find(|axis| axis.tag() == skrifa::Tag::new(b"ital"))
        && ital.max_value() >= 1.0
        && ital.default_value() < 0.5
    {
        let mut cloned = data.clone();
        cloned.tweak.coords.push(b"ital", 1.0);
        return Some(Arc::new(cloned));
    }
    if let Some(slnt) = font
        .axes()
        .iter()
        .find(|axis| axis.tag() == skrifa::Tag::new(b"slnt"))
    {
        // OpenType `slnt` is negative for right-leaning italics (typically -10°..-12°).
        let target = if slnt.min_value() < -1.0 {
            (-10.0_f32).clamp(slnt.min_value(), slnt.max_value())
        } else if slnt.max_value() > 1.0 {
            10.0_f32.clamp(slnt.min_value(), slnt.max_value())
        } else {
            return None;
        };
        if (target - slnt.default_value()).abs() > 1.0 {
            let mut cloned = data.clone();
            cloned.tweak.coords.push(b"slnt", target);
            return Some(Arc::new(cloned));
        }
    }
    None
}

/// Combine existing variation coords with a bold `wght` coordinate if present.
fn with_variable_bold(data: &FontData) -> Option<Arc<FontData>> {
    let font = skrifa::FontRef::from_index(data.font.as_ref(), data.index).ok()?;
    let wght = font
        .axes()
        .iter()
        .find(|axis| axis.tag() == skrifa::Tag::new(b"wght"))?;
    if wght.max_value() < 600.0 {
        return None;
    }
    let target = 700.0_f32.clamp(wght.min_value(), wght.max_value());
    let mut cloned = data.clone();
    let mut coords: Vec<_> = cloned
        .tweak
        .coords
        .as_ref()
        .iter()
        .copied()
        .filter(|(tag, _)| tag.into_bytes() != *b"wght")
        .collect();
    coords.push((skrifa::Tag::new(b"wght"), target));
    cloned.tweak = FontTweak {
        coords: VariationCoords::new(coords),
        ..cloned.tweak
    };
    Some(Arc::new(cloned))
}

fn query_italic_face(database: &Database, family: &str, weight: Weight) -> Option<ID> {
    for style in [Style::Italic, Style::Oblique] {
        if let Some(id) = query_face(database, family, weight, style)
            && database.face(id).is_some_and(|f| f.style != Style::Normal)
        {
            return Some(id);
        }
    }
    None
}

fn resolve_primary(database: &Database, family: &str) -> Option<PrimaryFaces> {
    let regular_id = query_face(database, family, Weight::NORMAL, Style::Normal)?;
    let regular = load_face_data(database, regular_id)?;

    // Static bold if a genuinely bolder upright face exists; otherwise try
    // variable `wght`.
    let static_bold = query_face(database, family, Weight::BOLD, Style::Normal)
        .filter(|&id| {
            id != regular_id
                && database
                    .face(id)
                    .is_some_and(|f| f.style == Style::Normal && f.weight >= Weight::SEMIBOLD)
        })
        .and_then(|id| load_face_data(database, id));
    let bold = static_bold.or_else(|| synthesize_variable_bold(&regular));

    // Static italic/oblique if present; otherwise try variable `ital`/`slnt`.
    let italic_id = query_italic_face(database, family, Weight::NORMAL);
    let italic = italic_id
        .and_then(|id| load_face_data(database, id))
        .or_else(|| synthesize_variable_italic(&regular));

    // Static bold-italic if a genuinely bold italic face exists; otherwise try
    // variable `wght` on the italic face, or combined `wght`+`ital`/`slnt`.
    let bold_italic = query_italic_face(database, family, Weight::BOLD)
        .filter(|&id| {
            Some(id) != italic_id
                && database
                    .face(id)
                    .is_some_and(|f| f.weight >= Weight::SEMIBOLD)
        })
        .and_then(|id| load_face_data(database, id))
        .or_else(|| italic.as_deref().and_then(with_variable_bold));

    Some(PrimaryFaces {
        regular,
        bold,
        italic,
        bold_italic,
    })
}

fn resolve_fallback_family(database: &Database, family: &str) -> Option<FallbackFaces> {
    let primary = resolve_primary(database, family)?;
    let regular = primary.regular;
    let bold = primary.bold.filter(|bold| !Arc::ptr_eq(bold, &regular));
    Some(FallbackFaces {
        name: family.to_owned(),
        regular,
        bold,
        italic: primary.italic,
        bold_italic: primary.bold_italic,
    })
}

fn is_excluded_fallback(face: &fontdb::FaceInfo) -> bool {
    if face.post_script_name.contains("LastResort") || face.post_script_name == "AppleColorEmoji" {
        return true;
    }
    face.families
        .iter()
        .any(|(name, _)| name.contains("LastResort") || name == "Apple Color Emoji")
}

fn fallback_key(face: &fontdb::FaceInfo) -> String {
    if !face.post_script_name.is_empty() {
        format!("System Fallback: {}#{}", face.post_script_name, face.index)
    } else if let Some((family, _)) = face.families.first() {
        format!("System Fallback: {family}#{}", face.index)
    } else {
        format!("System Fallback: {:?}#{}", face.id, face.index)
    }
}

fn source_tier(source: &Source, home: Option<&Path>) -> u8 {
    let path = match source {
        Source::File(p) => p.as_path(),
        Source::Binary(_) => return 0,
    };
    if let Some(home) = home
        && path.starts_with(home)
    {
        return 0; // User-installed fonts (~/Library/Fonts, ~/.local/share/fonts, etc.)
    }
    let s = path.to_string_lossy();
    if s.starts_with("/Library/Fonts") || s.starts_with("/usr/local/share/fonts") {
        return 1; // Local machine fonts
    }
    2 // OS system fonts (/System/Library/Fonts, /usr/share/fonts, etc.)
}

fn known_fallback_rank(family: &str) -> u8 {
    match family {
        // Monospace & technical/math/symbol fonts first
        "Menlo" | "SF Mono" | "Apple Symbols" | "STIX Two Math" | "STIX Two Text"
        | "STIXGeneral" | "DejaVu Sans Mono" | "DejaVu Sans" | "Symbola" => 0,
        // Clean broad-coverage system UI / script fonts
        "PingFang SC"
        | "PingFang TC"
        | "PingFang HK"
        | "Hiragino Sans"
        | "Apple SD Gothic Neo"
        | "Arial Unicode MS"
        | "Geneva"
        | "Lucida Grande"
        | "Helvetica Neue"
        | "Noto Sans"
        | "Noto Sans Mono"
        | "Noto Sans Symbols"
        | "Noto Sans Symbols 2" => 1,
        name if name.starts_with("Noto ") || name.starts_with("Hiragino ") => 2,
        _ => 3,
    }
}

fn build_fallback_ranges(bytes: &[u8], index: u32) -> Option<Vec<(u32, u32)>> {
    let font = skrifa::FontRef::from_index(bytes, index).ok()?;
    let outlines = font.outline_glyphs();
    // Skip bitmap-only fonts (Apple Color Emoji sbix, CBDT, etc.) that epaint can't draw.
    outlines.format()?;
    let mut codepoints: Vec<u32> = font
        .charmap()
        .mappings()
        .filter_map(|(cp, gid)| {
            (cp >= 0x80 && gid != skrifa::GlyphId::NOTDEF && outlines.get(gid).is_some())
                .then_some(cp)
        })
        .collect();
    if codepoints.is_empty() {
        return None;
    }
    codepoints.sort_unstable();
    codepoints.dedup();
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for cp in codepoints {
        if let Some(last) = ranges.last_mut()
            && cp == last.1 + 1
        {
            last.1 = cp;
        } else {
            ranges.push((cp, cp));
        }
    }
    Some(ranges)
}

impl Catalog {
    fn new(database: Database) -> Self {
        // A family is monospaced when all its faces are.
        let mut families = BTreeMap::<String, bool>::new();
        for face in database.faces() {
            let Some((name, _)) = face.families.first() else {
                continue;
            };
            // Names starting with '.' are the platform's private UI fonts.
            if name.starts_with('.') {
                continue;
            }
            *families.entry(name.clone()).or_insert(true) &= face.monospaced;
        }

        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let mut candidates: Vec<((u8, u8, u8, u16, u8, u8, String), ID, String)> = database
            .faces()
            .filter(|face| !is_excluded_fallback(face))
            .map(|face| {
                let family = face.families.first().map(|(n, _)| n.as_str()).unwrap_or("");
                let tier = source_tier(&face.source, home.as_deref());
                let hidden_rank = u8::from(family.starts_with('.'));
                let style_rank = match face.style {
                    Style::Normal => 0,
                    Style::Oblique => 1,
                    Style::Italic => 2,
                };
                let weight_dist = face.weight.0.abs_diff(Weight::NORMAL.0);
                let mono_rank = u8::from(!face.monospaced);
                let known_rank = known_fallback_rank(family);
                let key = fallback_key(face);
                (
                    (
                        tier,
                        hidden_rank,
                        style_rank,
                        weight_dist,
                        known_rank,
                        mono_rank,
                        family.to_owned(),
                    ),
                    face.id,
                    key,
                )
            })
            .collect();
        candidates.sort_by(|a, b| a.0.cmp(&b.0));

        let mut fallbacks = Vec::new();
        let mut seen_keys = HashSet::new();
        for (_, id, key) in candidates {
            if !seen_keys.insert(key.clone()) {
                continue;
            }
            if let Some(ranges) = database.with_face_data(id, build_fallback_ranges).flatten() {
                fallbacks.push(FallbackFace { id, key, ranges });
            }
        }

        Self {
            database,
            families: families
                .into_iter()
                .map(|(name, monospaced)| InstalledFamily { name, monospaced })
                .collect(),
            fallbacks,
        }
    }
}

/// Take discovery's result once it's finished, without blocking.
pub(crate) fn poll(fonts: Option<ResMut<InstalledFonts>>) {
    let Some(mut fonts) = fonts else {
        return;
    };
    if !matches!(&fonts.0, State::Loading(worker) if worker.is_finished()) {
        return;
    }
    let State::Loading(worker) = std::mem::replace(&mut fonts.0, State::Failed(String::new()))
    else {
        unreachable!();
    };
    fonts.0 = match worker.join() {
        Ok(catalog) => State::Ready(catalog),
        Err(_) => State::Failed("Looking for installed fonts failed".into()),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::{
        DEFAULT_FAMILY, monospace_bold, monospace_bold_italic, monospace_italic, resolve,
    };
    use bevy::ecs::system::RunSystemOnce;

    /// A database holding only the bundled Default (Space Mono) faces.
    fn bundled() -> Database {
        let mut database = Database::new();
        for (name, face) in crate::fonts::definitions().font_data {
            if name.starts_with(DEFAULT_FAMILY) {
                database.load_font_data(face.font.to_vec());
            }
        }
        database
    }

    fn finish(world: &mut World) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while world.resource::<InstalledFonts>().loading() {
            assert!(std::time::Instant::now() < deadline);
            world.run_system_once(poll).unwrap();
            std::thread::yield_now();
        }
    }

    fn primary(fonts: &FontDefinitions) -> bool {
        fonts.font_data.contains_key("Primary Regular")
    }

    #[test]
    fn a_named_family_waits_for_discovery_then_applies_or_falls_back() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let mut world = World::new();
        world.insert_resource(InstalledFonts::discover(move || {
            wait.recv().unwrap();
            bundled()
        }));
        // Nothing blocks while discovery runs; the bundled fonts stay usable.
        world.run_system_once(poll).unwrap();
        assert!(world.resource::<InstalledFonts>().loading());
        assert!(world.resource::<InstalledFonts>().families().is_empty());
        assert!(resolve(&world, Some("Anything"), &[]).is_none());
        assert!(resolve(&world, None, &["Anything".into()]).is_none());
        assert!(!primary(&resolve(&world, None, &[]).unwrap()));

        release.send(()).unwrap();
        finish(&mut world);
        let installed = world.resource::<InstalledFonts>();
        assert!(installed.error().is_none());
        let [family] = installed.families() else {
            panic!("{:?}", installed.families());
        };
        assert!(family.monospaced);
        let name = family.name.clone();
        let faces = installed
            .primary_faces(&name)
            .expect("bundled family resolves");
        assert!(faces.bold.is_some(), "bundled family must have a bold face");
        assert!(
            faces.italic.is_some(),
            "bundled family must have an italic face"
        );
        assert!(
            faces.bold_italic.is_some(),
            "bundled family must have a bold-italic face"
        );
        let defs = resolve(&world, Some(&name), &[]).unwrap();
        assert!(primary(&defs));
        assert!(defs.families.contains_key(&monospace_italic(1.0).family));
        assert!(
            defs.families
                .contains_key(&monospace_bold_italic(1.0).family)
        );
        assert!(!primary(
            &resolve(&world, Some("Missing family"), &[]).unwrap()
        ));
        assert!(!primary(
            &resolve(&world, Some(DEFAULT_FAMILY), &[]).unwrap()
        ));
    }

    #[test]
    fn without_discovery_a_named_family_is_default() {
        let world = World::new();
        assert!(!primary(&resolve(&world, Some("Anything"), &[]).unwrap()));
    }

    #[test]
    fn installed_styles_replace_primary_fonts_and_keep_unicode_fallbacks() {
        let mut world = World::new();
        world.insert_resource(InstalledFonts::discover(bundled));
        finish(&mut world);
        let installed = world.resource::<InstalledFonts>();
        let family = installed.families()[0].name.clone();
        let defs = installed.definitions(&family).unwrap();
        assert!(defs.families.contains_key(&monospace_bold(1.0).family));
        assert!(defs.families.contains_key(&monospace_italic(1.0).family));
        assert!(
            defs.families
                .contains_key(&monospace_bold_italic(1.0).family)
        );
        let context = egui::Context::default();
        context.set_fonts(defs);
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.fonts_mut(|fonts| {
                let regular = egui::FontId::monospace(13.5);
                let styles = [
                    regular.clone(),
                    monospace_bold(13.5),
                    monospace_italic(13.5),
                    monospace_bold_italic(13.5),
                ];
                let height = fonts.row_height(&regular);
                let mut meshes = Vec::new();
                for style in &styles {
                    assert_eq!(fonts.row_height(style), height);
                    assert_eq!(
                        fonts.glyph_width(style, 'M'),
                        fonts.glyph_width(&regular, 'M')
                    );
                    for text in ["Regular", "∑ ✙"] {
                        let galley =
                            fonts.layout_no_wrap(text.into(), style.clone(), egui::Color32::WHITE);
                        assert!(galley.size().x > 0.0);
                    }
                    let galley =
                        fonts.layout_no_wrap("Styles".into(), style.clone(), egui::Color32::WHITE);
                    meshes.push(galley.rows[0].visuals.mesh.clone());
                }
                for i in 0..meshes.len() {
                    for j in (i + 1)..meshes.len() {
                        assert_ne!(
                            meshes[i], meshes[j],
                            "installed styles {i} and {j} must draw distinct glyphs"
                        );
                    }
                }
            });
        });
        output.textures_delta.clear();
        assert!(installed.definitions("Missing family").is_none());
    }

    #[test]
    fn installed_regular_without_styles_ignores_absent_faces() {
        let mut db = Database::new();
        db.load_font_data(include_bytes!("../../assets/fonts/SpaceMono-Regular.ttf").to_vec());
        let primary = resolve_primary(&db, "Space Mono").expect("regular resolved");
        assert!(primary.bold.is_none());
        assert!(primary.italic.is_none());
        assert!(primary.bold_italic.is_none());
        let fallback = resolve_fallback_family(&db, "Space Mono").expect("fallback resolved");
        assert!(fallback.bold.is_none());
        assert!(fallback.italic.is_none());
        assert!(fallback.bold_italic.is_none());
    }

    #[test]
    fn fallback_lookup_finds_installed_font_covering_a_missing_symbol() {
        let mut world = World::new();
        world.insert_resource(InstalledFonts::discover(|| {
            let mut db = Database::new();
            db.load_font_data(include_bytes!("../../assets/fonts/DejaVuSansMono.ttf").to_vec());
            db
        }));
        finish(&mut world);
        let installed = world.resource::<InstalledFonts>();
        let loaded = HashSet::new();
        let (key, data) = installed
            .find_fallback_in_catalog('✙', &loaded)
            .expect("DejaVu Sans Mono covers ✙");
        assert!(crate::fonts::face_covers(&data, '✙'));
        // Already-loaded faces aren't returned again.
        let loaded = HashSet::from([key]);
        assert!(installed.find_fallback_in_catalog('✙', &loaded).is_none());
    }

    #[test]
    fn fallback_lookup_finds_pua_glyph_in_the_catalog() {
        let mut world = World::new();
        world.insert_resource(InstalledFonts::discover(|| {
            let mut db = Database::new();
            db.load_font_data(include_bytes!("../../assets/fonts/DejaVuSansMono.ttf").to_vec());
            db
        }));
        finish(&mut world);
        let installed = world.resource::<InstalledFonts>();
        let ch = '\u{f6c5}';
        let loaded = HashSet::new();
        let (key, data) = installed
            .find_fallback(ch, &loaded)
            .expect("DejaVu Sans Mono covers U+F6C5");
        assert!(crate::fonts::face_covers(&data, ch));
        let loaded = HashSet::from([key]);
        assert!(installed.find_fallback(ch, &loaded).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn pua_ranges_bypass_coretext() {
        assert!(is_pua('\u{e000}'));
        assert!(is_pua('\u{f8ff}'));
        assert!(is_pua('\u{f0000}'));
        assert!(is_pua('\u{10fffd}'));
        assert!(!is_pua('\u{d7ff}'));
        assert!(!is_pua('\u{f900}'));
        assert!(!is_pua('✢'));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_menlo_resolves_real_bold_italic_and_bold_italic_faces() {
        let path = Path::new("/System/Library/Fonts/Menlo.ttc");
        if !path.exists() {
            return;
        }
        let mut db = Database::new();
        db.load_font_file(path).unwrap();
        let primary = resolve_primary(&db, "Menlo").expect("Menlo resolved");
        assert!(
            primary.bold.is_some(),
            "Menlo must resolve a real bold face"
        );
        assert!(
            primary.italic.is_some(),
            "Menlo must resolve a real italic face"
        );
        assert!(
            primary.bold_italic.is_some(),
            "Menlo must resolve a real bold-italic face"
        );
        let defs = crate::fonts::build(Some(primary), &[]);
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = crate::fonts::styled(ui.ctx(), egui::FontId::monospace(13.5), false, true);
            assert_eq!(font, crate::fonts::monospace_italic(13.5));

            let font = crate::fonts::styled(ui.ctx(), egui::FontId::monospace(13.5), true, true);
            assert_eq!(font, crate::fonts::monospace_bold_italic(13.5));

            ui.fonts_mut(|fonts| {
                let regular = fonts.layout_no_wrap(
                    "italic".into(),
                    egui::FontId::monospace(13.5),
                    egui::Color32::WHITE,
                );
                let italic = fonts.layout_no_wrap(
                    "italic".into(),
                    crate::fonts::monospace_italic(13.5),
                    egui::Color32::WHITE,
                );
                assert_ne!(
                    regular.rows[0].visuals.mesh, italic.rows[0].visuals.mesh,
                    "real italic face must produce distinct glyph geometry"
                );
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    #[ignore = "Reads installed fonts to time discovery; run explicitly"]
    fn installed_font_discovery_latency_probe() {
        let start = std::time::Instant::now();
        let mut world = World::new();
        world.init_resource::<InstalledFonts>();
        finish(&mut world);
        let families = world.resource::<InstalledFonts>().families();
        eprintln!(
            "Installed fonts: {:?}; {} families, {} monospaced",
            start.elapsed(),
            families.len(),
            families.iter().filter(|f| f.monospaced).count()
        );
    }
}
