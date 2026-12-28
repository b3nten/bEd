//! Typography: the bundled Bedfont, the theme's font family, explicit fallback
//! fonts, real italic / bold-italic faces, and (with the `system-fonts`
//! feature) installed family discovery plus on-demand system glyph fallback.
//!
//! The UI runtime applies fonts itself: when a context first draws, when the
//! theme's `font_family` or `fallback_fonts` change, and when an uncovered
//! non-ASCII glyph is drawn. Hosts never call `set_fonts`.
use egui::{FontData, FontDefinitions, FontFamily, FontId};
use skrifa::MetadataProvider as _;
use std::sync::Arc;

#[cfg(feature = "system-fonts")]
pub(crate) mod installed;
#[cfg(all(feature = "system-fonts", target_os = "macos"))]
mod macos;
#[cfg(feature = "system-fonts")]
pub use installed::{InstalledFamily, InstalledFonts};

pub const DEFAULT_FAMILY: &str = "Bedfont";

const BOLD_FAMILY: &str = "Monospace Bold";
const ITALIC_FAMILY: &str = "Monospace Italic";
const BOLD_ITALIC_FAMILY: &str = "Monospace Bold Italic";

/// The bold companion to `FontId::monospace`, installed by UI.
pub fn monospace_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD_FAMILY.into()))
}

/// The italic companion to `FontId::monospace`, registered when the active
/// font provides a real italic/oblique face or variation axis.
pub fn monospace_italic(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ITALIC_FAMILY.into()))
}

/// The bold-italic companion to `FontId::monospace`, registered when the
/// active font provides a real bold-italic face or variation axis.
pub fn monospace_bold_italic(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD_ITALIC_FAMILY.into()))
}

/// Resolve `(font_id, faux_italics)` for a text run.
///
/// Uses the active font's real Bold, Italic, and Bold-Italic faces when
/// registered, avoiding egui's bitmap-quad shear. Falls back to `italics: true`
/// only when italic is requested and no real italic face is available.
/// Custom named families (e.g. a font viewer preview) are left untouched.
pub fn styled(ctx: &egui::Context, base: FontId, bold: bool, italic: bool) -> (FontId, bool) {
    let is_bold_family = matches!(&base.family, FontFamily::Name(n) if n.as_ref() == BOLD_FAMILY);
    let is_italic_family =
        matches!(&base.family, FontFamily::Name(n) if n.as_ref() == ITALIC_FAMILY);
    let is_bold_italic_family =
        matches!(&base.family, FontFamily::Name(n) if n.as_ref() == BOLD_ITALIC_FAMILY);

    // Leave caller-specific named families (such as FontPanel previews) alone.
    if matches!(base.family, FontFamily::Name(_))
        && !is_bold_family
        && !is_italic_family
        && !is_bold_italic_family
    {
        return (base, italic);
    }

    let want_bold = bold || is_bold_family || is_bold_italic_family;
    let want_italic = italic || is_italic_family || is_bold_italic_family;
    if !want_bold && !want_italic {
        return (base, false);
    }

    let size = base.size;
    ctx.fonts(|fonts| {
        let families = &fonts.definitions().families;
        let has_bold = families.contains_key(&FontFamily::Name(BOLD_FAMILY.into()));
        let has_italic = families.contains_key(&FontFamily::Name(ITALIC_FAMILY.into()));
        let has_bold_italic = families.contains_key(&FontFamily::Name(BOLD_ITALIC_FAMILY.into()));

        match (want_bold, want_italic) {
            (true, true) => {
                if has_bold_italic {
                    (monospace_bold_italic(size), false)
                } else if has_bold {
                    (monospace_bold(size), true)
                } else if has_italic {
                    (monospace_italic(size), false)
                } else {
                    (base, true)
                }
            }
            (true, false) => {
                if has_bold {
                    (monospace_bold(size), false)
                } else {
                    (base, false)
                }
            }
            (false, true) => {
                if has_italic {
                    (monospace_italic(size), false)
                } else {
                    (base, true)
                }
            }
            (false, false) => (base, false),
        }
    })
}

/// Resolved style faces for a primary font family.
#[derive(Clone, Debug)]
pub struct PrimaryFaces {
    pub regular: Arc<FontData>,
    pub bold: Arc<FontData>,
    pub italic: Option<Arc<FontData>>,
    pub bold_italic: Option<Arc<FontData>>,
}

/// Resolved style faces for an explicit fallback font family.
#[derive(Clone, Debug)]
pub struct FallbackFaces {
    pub name: String,
    pub regular: Arc<FontData>,
    pub bold: Option<Arc<FontData>>,
    pub italic: Option<Arc<FontData>>,
    pub bold_italic: Option<Arc<FontData>>,
}

/// Symbol fallback: dingbats (spinner stars, check marks) and other symbols
/// none of Bedfont or egui's text fonts have.
const SYMBOLS: &str = "DejaVu Sans Mono";

/// Bedfont (bundled Nordwand Mono) regular/bold, retaining egui's Unicode
/// fallbacks, with DejaVu Sans Mono ahead of egui's emoji fonts so symbols
/// they share draw monospaced.
pub fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        (
            DEFAULT_FAMILY,
            include_bytes!("../assets/fonts/NordwandMono-Regular.ttf").as_slice(),
        ),
        (
            "Bedfont-Bold",
            include_bytes!("../assets/fonts/NordwandMono-Bold.ttf").as_slice(),
        ),
        (
            SYMBOLS,
            include_bytes!("../assets/fonts/DejaVuSansMono.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    }
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let fallbacks = fonts.families.get_mut(&family).unwrap();
        fallbacks.insert(0, DEFAULT_FAMILY.into());
        let emoji = fallbacks
            .iter()
            .position(|name| name == "NotoEmoji-Regular")
            .unwrap_or(fallbacks.len());
        fallbacks.insert(emoji, SYMBOLS.into());
    }
    let mut bold = fonts.families[&FontFamily::Monospace].clone();
    bold.insert(0, "Bedfont-Bold".into());
    fonts.families.insert(monospace_bold(1.0).family, bold);
    fonts
}

/// Build `FontDefinitions` from an optional primary family (otherwise Bedfont)
/// and any explicit user-configured fallback families.
///
/// Explicit fallbacks sit directly after the primary font (ahead of Bedfont
/// when using an installed primary, or ahead of Hack/DejaVu when using
/// Bedfont) so user-chosen symbol/Nerd fonts win cleanly.
pub fn build(primary: Option<PrimaryFaces>, fallbacks: &[FallbackFaces]) -> FontDefinitions {
    let mut fonts = definitions();

    if let Some(primary) = primary {
        fonts
            .font_data
            .insert("Primary Regular".into(), primary.regular);
        fonts.font_data.insert("Primary Bold".into(), primary.bold);
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts
                .families
                .get_mut(&family)
                .unwrap()
                .insert(0, "Primary Regular".into());
        }
        fonts
            .families
            .get_mut(&monospace_bold(1.0).family)
            .unwrap()
            .insert(0, "Primary Bold".into());

        if let Some(italic) = primary.italic {
            fonts.font_data.insert("Primary Italic".into(), italic);
            let mut chain = fonts.families[&FontFamily::Monospace].clone();
            chain[0] = "Primary Italic".into();
            fonts.families.insert(monospace_italic(1.0).family, chain);
        }
        if let Some(bold_italic) = primary.bold_italic {
            fonts
                .font_data
                .insert("Primary Bold Italic".into(), bold_italic);
            let mut chain = fonts.families[&monospace_bold(1.0).family].clone();
            chain[0] = "Primary Bold Italic".into();
            fonts
                .families
                .insert(monospace_bold_italic(1.0).family, chain);
        }
    }

    // Insert explicit fallbacks right after index 0 (the primary font, whether
    // installed or Bedfont), preserving the user's configured order.
    let mut insert_at = 1_usize;
    for (idx, fb) in fallbacks.iter().enumerate() {
        let reg_key = format!("Fallback {idx} Regular: {}", fb.name);
        fonts
            .font_data
            .insert(reg_key.clone(), fb.regular.clone());

        let bold_key = if let Some(bold) = &fb.bold {
            let key = format!("Fallback {idx} Bold: {}", fb.name);
            fonts.font_data.insert(key.clone(), bold.clone());
            key
        } else {
            reg_key.clone()
        };

        let italic_key = if let Some(italic) = &fb.italic {
            let key = format!("Fallback {idx} Italic: {}", fb.name);
            fonts.font_data.insert(key.clone(), italic.clone());
            key
        } else {
            reg_key.clone()
        };

        let bold_italic_key = if let Some(bold_italic) = &fb.bold_italic {
            let key = format!("Fallback {idx} Bold Italic: {}", fb.name);
            fonts.font_data.insert(key.clone(), bold_italic.clone());
            key
        } else {
            italic_key.clone()
        };

        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let chain = fonts.families.get_mut(&family).unwrap();
            let pos = insert_at.min(chain.len());
            chain.insert(pos, reg_key.clone());
        }
        if let Some(chain) = fonts.families.get_mut(&monospace_bold(1.0).family) {
            let pos = insert_at.min(chain.len());
            chain.insert(pos, bold_key);
        }
        if let Some(chain) = fonts.families.get_mut(&monospace_italic(1.0).family) {
            let pos = insert_at.min(chain.len());
            chain.insert(pos, italic_key);
        }
        if let Some(chain) = fonts.families.get_mut(&monospace_bold_italic(1.0).family) {
            let pos = insert_at.min(chain.len());
            chain.insert(pos, bold_italic_key);
        }
        insert_at += 1;
    }

    fonts
}

/// Bedfont's definitions with `regular` and `bold` in front: they draw what
/// they cover, Bedfont and egui's fallbacks the rest.
pub fn with_primary(regular: Arc<FontData>, bold: Arc<FontData>) -> FontDefinitions {
    build(
        Some(PrimaryFaces {
            regular,
            bold,
            italic: None,
            bold_italic: None,
        }),
        &[],
    )
}

/// All standard and styled families currently present in `definitions`, so
/// dynamically discovered fallback faces apply uniformly to regular, bold and
/// italic text.
pub(crate) fn active_families(definitions: &FontDefinitions) -> Vec<FontFamily> {
    let candidates = [
        FontFamily::Proportional,
        FontFamily::Monospace,
        FontFamily::Name(BOLD_FAMILY.into()),
        FontFamily::Name(ITALIC_FAMILY.into()),
        FontFamily::Name(BOLD_ITALIC_FAMILY.into()),
    ];
    candidates
        .into_iter()
        .filter(|family| definitions.families.contains_key(family))
        .collect()
}

/// Whether `data` has a real vector outline glyph for `ch` that `epaint` can
/// rasterize. Bitmap-only color fonts (e.g. Apple Color Emoji's `sbix` table)
/// return `false` so they aren't chosen over outline fallbacks.
pub(crate) fn face_covers(data: &FontData, ch: char) -> bool {
    let Ok(font) = skrifa::FontRef::from_index(data.font.as_ref(), data.index) else {
        return false;
    };
    let Some(gid) = font.charmap().map(ch) else {
        return false;
    };
    if gid == skrifa::GlyphId::NOTDEF {
        return false;
    }
    font.outline_glyphs().get(gid).is_some()
}

/// Characters that never need system fallback lookup (ASCII, controls,
/// zero-width/bidi format chars, variation selectors, thin/non-breaking spaces).
pub(crate) fn should_ignore_fallback(ch: char) -> bool {
    if ch.is_ascii() || ch.is_control() {
        return true;
    }
    matches!(
        ch,
        '\u{00A0}' // NO-BREAK SPACE
            | '\u{00AD}' // SOFT HYPHEN
            | '\u{200B}'..='\u{200F}' // ZWSP, ZWNJ, ZWJ, LRM, RLM
            | '\u{2000}'..='\u{200A}' // typographic spaces
            | '\u{202A}'..='\u{202F}' // bidi controls, narrow NBSP
            | '\u{2060}'..='\u{206F}' // word joiner, invisible ops, bidi isolates
            | '\u{FE00}'..='\u{FE0F}' // variation selectors
            | '\u{FEFF}' // BOM / ZWNBSP
            | '\u{E0100}'..='\u{E01EF}' // variation selectors supplement
    )
}

/// The definitions for `family` (`None` or Bedfont: the bundled fonts) plus
/// any explicit `fallbacks`. Returns `None` while installed fonts are still
/// being discovered so the current fonts stay usable until discovery finishes.
pub(crate) fn resolve(
    world: &bevy::prelude::World,
    family: Option<&str>,
    fallbacks: &[String],
) -> Option<FontDefinitions> {
    let named_primary = family.filter(|family| *family != DEFAULT_FAMILY);
    let named_fallbacks: Vec<&str> = fallbacks
        .iter()
        .map(String::as_str)
        .filter(|name| !name.is_empty() && *name != DEFAULT_FAMILY && Some(*name) != named_primary)
        .collect();

    if named_primary.is_none() && named_fallbacks.is_empty() {
        return Some(definitions());
    }

    #[cfg(feature = "system-fonts")]
    if let Some(installed) = world.get_resource::<InstalledFonts>() {
        if installed.loading() {
            return None;
        }
        let primary = named_primary.and_then(|name| installed.primary_faces(name));
        let resolved_fallbacks: Vec<FallbackFaces> = named_fallbacks
            .iter()
            .filter_map(|name| installed.fallback_faces(name))
            .collect();
        return Some(build(primary, &resolved_fallbacks));
    }

    #[cfg(not(feature = "system-fonts"))]
    let _ = (world, named_primary, named_fallbacks);
    Some(definitions())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_fallback_covers_tui_spinners_after_bedfont_and_hack() {
        let monospace = &definitions().families[&FontFamily::Monospace];
        let at = |name: &str| monospace.iter().position(|n| n == name).unwrap();
        assert!(at("Hack") < at(SYMBOLS) && at(SYMBOLS) < at("NotoEmoji-Regular"));

        let context = egui::Context::default();
        context.set_fonts(definitions());
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            // epaint's `has_glyph` is false for anything Hack draws, since
            // Hack also owns the replacement glyph; compare meshes instead.
            ui.ctx().fonts_mut(|fonts| {
                for font in [FontId::monospace(14.0), monospace_bold(14.0)] {
                    let mut mesh = |ch: char| {
                        let galley = fonts.layout_no_wrap(
                            ch.to_string(),
                            font.clone(),
                            egui::Color32::WHITE,
                        );
                        galley.rows[0].visuals.mesh.clone()
                    };
                    let replacement = mesh('◻');
                    assert_eq!(mesh('⎿'), replacement, "⎿ is still uncovered");
                    for ch in "·✢✳✶✻✽✓✗✘".chars() {
                        assert_ne!(mesh(ch), replacement, "{ch} missing from {font:?}");
                    }
                }
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn regular_and_bold_have_matching_monospace_metrics_and_distinct_glyphs() {
        let context = egui::Context::default();
        context.set_fonts(definitions());
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().fonts_mut(|fonts| {
                for size in [12.0, 13.5, 24.0] {
                    let regular = FontId::monospace(size);
                    let bold = monospace_bold(size);
                    assert_eq!(fonts.row_height(&regular), fonts.row_height(&bold));
                    for ch in ['M', 'i', '0', ' '] {
                        assert_eq!(
                            fonts.glyph_width(&regular, ch),
                            fonts.glyph_width(&bold, ch)
                        );
                    }
                    let regular =
                        fonts.layout_no_wrap("Bold".into(), regular, egui::Color32::WHITE);
                    let bold = fonts.layout_no_wrap("Bold".into(), bold, egui::Color32::WHITE);
                    assert_eq!(regular.size(), bold.size());
                    assert_ne!(regular.rows[0].visuals.mesh, bold.rows[0].visuals.mesh);
                }
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn styled_uses_real_italic_when_registered_and_faux_when_absent() {
        let regular = Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/NordwandMono-Regular.ttf"
        )));
        let bold = Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/NordwandMono-Bold.ttf"
        )));

        // Without italic faces (Bedfont default): italic falls back to faux slant.
        let ctx = egui::Context::default();
        ctx.set_fonts(definitions());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let (font, faux) = styled(ui.ctx(), FontId::monospace(13.5), false, true);
            assert_eq!(font, FontId::monospace(13.5));
            assert!(faux);
            let (font, faux) = styled(ui.ctx(), FontId::monospace(13.5), true, true);
            assert_eq!(font, monospace_bold(13.5));
            assert!(faux);
        });
        output.textures_delta.clear();

        // With real italic and bold-italic faces: faux slant is disabled.
        let ctx = egui::Context::default();
        ctx.set_fonts(build(
            Some(PrimaryFaces {
                regular: regular.clone(),
                bold: bold.clone(),
                italic: Some(regular.clone()),
                bold_italic: Some(bold.clone()),
            }),
            &[],
        ));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let (font, faux) = styled(ui.ctx(), FontId::monospace(13.5), false, true);
            assert_eq!(font, monospace_italic(13.5));
            assert!(!faux);
            let (font, faux) = styled(ui.ctx(), FontId::monospace(13.5), true, true);
            assert_eq!(font, monospace_bold_italic(13.5));
            assert!(!faux);
            // Upgrading an already-bold base (like a Markdown heading) to bold-italic.
            let (font, faux) = styled(ui.ctx(), monospace_bold(18.0), false, true);
            assert_eq!(font, monospace_bold_italic(18.0));
            assert!(!faux);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn explicit_fallbacks_sit_after_primary_and_ahead_of_bundled_fallbacks() {
        let sym = Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/DejaVuSansMono.ttf"
        )));
        let defs = build(
            None,
            &[FallbackFaces {
                name: "Custom".into(),
                regular: sym,
                bold: None,
                italic: None,
                bold_italic: None,
            }],
        );
        let mono = &defs.families[&FontFamily::Monospace];
        assert_eq!(mono[0], DEFAULT_FAMILY);
        assert!(mono[1].contains("Custom"));
        assert!(mono.iter().position(|n| n == "Hack").unwrap() > 1);
    }
}
