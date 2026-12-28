//! Typography: the bundled Default (Space Mono with real regular, bold,
//! italic and bold-italic faces), the theme's font family, explicit fallback
//! fonts, and (with the `system-fonts` feature) installed family discovery plus
//! on-demand system glyph fallback.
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

/// bEd's application-facing name for the bundled Space Mono family.
pub const DEFAULT_FAMILY: &str = "Default";

const BOLD_FACE: &str = "Default-Bold";
const ITALIC_FACE: &str = "Default-Italic";
const BOLD_ITALIC_FACE: &str = "Default-BoldItalic";

const BOLD_FAMILY: &str = "Monospace Bold";
const ITALIC_FAMILY: &str = "Monospace Italic";
const BOLD_ITALIC_FAMILY: &str = "Monospace Bold Italic";

/// The bold companion to `FontId::monospace`, registered when the active font
/// provides a real bold face or variation axis.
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

/// Resolve the `FontId` for a text run.
///
/// Uses the active font's real Bold, Italic, and Bold-Italic faces when
/// registered, never egui's synthetic bitmap-quad shear. Absent styles are
/// ignored; when both bold and italic are requested but no bold-italic face is
/// registered, prefers bold, then italic. Custom named families (e.g. a font
/// viewer preview) are left untouched.
pub fn styled(ctx: &egui::Context, base: FontId, bold: bool, italic: bool) -> FontId {
    let (bold, italic) = match &base.family {
        FontFamily::Name(name) => match name.as_ref() {
            BOLD_FAMILY => (true, italic),
            ITALIC_FAMILY => (bold, true),
            BOLD_ITALIC_FAMILY => (true, true),
            _ => return base,
        },
        _ if !bold && !italic => return base,
        _ => (bold, italic),
    };
    let size = base.size;
    ctx.fonts(|fonts| {
        let families = &fonts.definitions().families;
        let available = |id: &FontId| families.contains_key(&id.family);
        if bold && italic && available(&monospace_bold_italic(size)) {
            monospace_bold_italic(size)
        } else if bold && available(&monospace_bold(size)) {
            monospace_bold(size)
        } else if italic && available(&monospace_italic(size)) {
            monospace_italic(size)
        } else if matches!(base.family, FontFamily::Name(_)) {
            FontId::monospace(size)
        } else {
            base
        }
    })
}

/// Resolved style faces for a primary font family.
#[derive(Clone, Debug)]
pub struct PrimaryFaces {
    pub regular: Arc<FontData>,
    pub bold: Option<Arc<FontData>>,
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
/// none of Default or egui's text fonts have.
const SYMBOLS: &str = "DejaVu Sans Mono";

/// Default (bundled Space Mono) regular, bold, italic, and bold-italic,
/// retaining egui's Unicode fallbacks, with DejaVu Sans Mono ahead of egui's
/// emoji fonts so symbols they share draw monospaced.
pub fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        (
            DEFAULT_FAMILY,
            include_bytes!("../assets/fonts/SpaceMono-Regular.ttf").as_slice(),
        ),
        (
            BOLD_FACE,
            include_bytes!("../assets/fonts/SpaceMono-Bold.ttf").as_slice(),
        ),
        (
            ITALIC_FACE,
            include_bytes!("../assets/fonts/SpaceMono-Italic.ttf").as_slice(),
        ),
        (
            BOLD_ITALIC_FACE,
            include_bytes!("../assets/fonts/SpaceMono-BoldItalic.ttf").as_slice(),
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
    bold.insert(0, BOLD_FACE.into());
    fonts
        .families
        .insert(monospace_bold(1.0).family, bold.clone());
    let mut italic = fonts.families[&FontFamily::Monospace].clone();
    italic.insert(0, ITALIC_FACE.into());
    fonts.families.insert(monospace_italic(1.0).family, italic);
    bold.insert(0, BOLD_ITALIC_FACE.into());
    fonts
        .families
        .insert(monospace_bold_italic(1.0).family, bold);
    fonts
}

/// Build `FontDefinitions` from an optional primary family (otherwise Default)
/// and any explicit user-configured fallback families.
///
/// Explicit fallbacks sit directly after the primary font (ahead of Default
/// when using an installed primary, or ahead of Hack/DejaVu when using
/// Default) so user-chosen symbol/Nerd fonts win cleanly.
pub fn build(primary: Option<PrimaryFaces>, fallbacks: &[FallbackFaces]) -> FontDefinitions {
    let mut fonts = definitions();

    if let Some(primary) = primary {
        fonts
            .font_data
            .insert("Primary Regular".into(), primary.regular);
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts
                .families
                .get_mut(&family)
                .unwrap()
                .insert(0, "Primary Regular".into());
        }

        let bold_family = monospace_bold(1.0).family;
        if let Some(bold) = primary.bold {
            fonts.font_data.insert("Primary Bold".into(), bold);
            let chain = fonts.families.get_mut(&bold_family).unwrap();
            chain.insert(0, "Primary Regular".into());
            chain.insert(0, "Primary Bold".into());
        } else {
            fonts.families.remove(&bold_family);
        }

        let italic_family = monospace_italic(1.0).family;
        if let Some(italic) = primary.italic {
            fonts.font_data.insert("Primary Italic".into(), italic);
            let chain = fonts.families.get_mut(&italic_family).unwrap();
            chain.insert(0, "Primary Regular".into());
            chain.insert(0, "Primary Italic".into());
        } else {
            fonts.families.remove(&italic_family);
        }

        let bold_italic_family = monospace_bold_italic(1.0).family;
        if let Some(bold_italic) = primary.bold_italic {
            fonts
                .font_data
                .insert("Primary Bold Italic".into(), bold_italic);
            let has_bold = fonts.font_data.contains_key("Primary Bold");
            let chain = fonts.families.get_mut(&bold_italic_family).unwrap();
            chain.insert(0, "Primary Regular".into());
            if has_bold {
                chain.insert(0, "Primary Bold".into());
            }
            chain.insert(0, "Primary Bold Italic".into());
        } else {
            fonts.families.remove(&bold_italic_family);
        }
    }

    // Insert explicit fallbacks right after index 0 (the primary font, whether
    // installed or Default), preserving the user's configured order.
    let mut insert_at = 1_usize;
    for (idx, fb) in fallbacks.iter().enumerate() {
        let reg_key = format!("Fallback {idx} Regular: {}", fb.name);
        fonts.font_data.insert(reg_key.clone(), fb.regular.clone());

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
        } else if fb.bold.is_some() {
            bold_key.clone()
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

/// Default's definitions with `regular` and `bold` in front: they draw what
/// they cover, Default and egui's fallbacks the rest.
pub fn with_primary(regular: Arc<FontData>, bold: Arc<FontData>) -> FontDefinitions {
    build(
        Some(PrimaryFaces {
            regular,
            bold: Some(bold),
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

/// The definitions for `family` (`None` or Default: the bundled fonts) plus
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
    fn symbol_fallback_covers_tui_spinners_after_default_and_hack() {
        let defs = definitions();
        let monospace = &defs.families[&FontFamily::Monospace];
        let at = |name: &str| monospace.iter().position(|n| n == name).unwrap();
        assert!(
            at(DEFAULT_FAMILY) < at("Hack")
                && at("Hack") < at(SYMBOLS)
                && at(SYMBOLS) < at("NotoEmoji-Regular")
        );

        let context = egui::Context::default();
        context.set_fonts(defs);
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            // epaint's `has_glyph` is false for anything Hack draws, since
            // Hack also owns the replacement glyph; compare meshes instead.
            ui.ctx().fonts_mut(|fonts| {
                for font in [
                    FontId::monospace(14.0),
                    monospace_bold(14.0),
                    monospace_italic(14.0),
                    monospace_bold_italic(14.0),
                ] {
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
                    // Space Mono does not cover ✙; bundled DejaVu does.
                    assert_ne!(mesh('✙'), replacement, "✙ missing from {font:?}");
                }
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn four_styles_have_matching_monospace_metrics_and_distinct_glyphs() {
        let context = egui::Context::default();
        context.set_fonts(definitions());
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().fonts_mut(|fonts| {
                for size in [12.0, 13.5, 24.0] {
                    let styles = [
                        FontId::monospace(size),
                        monospace_bold(size),
                        monospace_italic(size),
                        monospace_bold_italic(size),
                    ];
                    let regular = styles[0].clone();
                    let height = fonts.row_height(&regular);
                    let regular_size = fonts
                        .layout_no_wrap("Bold".into(), regular.clone(), egui::Color32::WHITE)
                        .size();
                    let mut meshes = Vec::new();
                    for style in &styles {
                        assert_eq!(fonts.row_height(style), height);
                        for ch in ['M', 'i', '0', ' '] {
                            assert_eq!(
                                fonts.glyph_width(style, ch),
                                fonts.glyph_width(&regular, ch)
                            );
                        }
                        let galley = fonts.layout_no_wrap(
                            "Bold".into(),
                            style.clone(),
                            egui::Color32::WHITE,
                        );
                        assert_eq!(galley.size(), regular_size);
                        meshes.push(galley.rows[0].visuals.mesh.clone());
                    }
                    for i in 0..meshes.len() {
                        for j in (i + 1)..meshes.len() {
                            assert_ne!(
                                meshes[i], meshes[j],
                                "styles {i} and {j} must draw distinct glyphs"
                            );
                        }
                    }
                }
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn styled_uses_real_styles_and_ignores_absent_ones() {
        // Default bundled font: all four real styles are registered, with no
        // synthetic shear.
        let ctx = egui::Context::default();
        ctx.set_fonts(definitions());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let regular = FontId::monospace(13.5);
            assert_eq!(styled(ui.ctx(), regular.clone(), false, false), regular);
            assert_eq!(
                styled(ui.ctx(), regular.clone(), true, false),
                monospace_bold(13.5)
            );
            assert_eq!(
                styled(ui.ctx(), regular.clone(), false, true),
                monospace_italic(13.5)
            );
            assert_eq!(
                styled(ui.ctx(), regular.clone(), true, true),
                monospace_bold_italic(13.5)
            );
            // Upgrading an already-bold or already-italic base.
            assert_eq!(
                styled(ui.ctx(), monospace_bold(18.0), false, true),
                monospace_bold_italic(18.0)
            );
            assert_eq!(
                styled(ui.ctx(), monospace_italic(18.0), true, false),
                monospace_bold_italic(18.0)
            );
            // Custom named families (e.g. a font viewer preview) are untouched.
            let custom = FontId::new(13.5, FontFamily::Name("Preview".into()));
            assert_eq!(styled(ui.ctx(), custom.clone(), true, true), custom);
        });
        output.textures_delta.clear();

        // Regular + bold only: italic is ignored, and bold-italic prefers bold.
        let mut defs = definitions();
        defs.families.remove(&monospace_italic(1.0).family);
        defs.families.remove(&monospace_bold_italic(1.0).family);
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let regular = FontId::monospace(13.5);
            assert_eq!(styled(ui.ctx(), regular.clone(), false, true), regular);
            assert_eq!(
                styled(ui.ctx(), regular.clone(), true, true),
                monospace_bold(13.5)
            );
        });
        output.textures_delta.clear();

        // Regular + italic only: bold is ignored, and bold-italic prefers italic.
        let mut defs = definitions();
        defs.families.remove(&monospace_bold(1.0).family);
        defs.families.remove(&monospace_bold_italic(1.0).family);
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let regular = FontId::monospace(13.5);
            assert_eq!(styled(ui.ctx(), regular.clone(), true, false), regular);
            assert_eq!(
                styled(ui.ctx(), regular.clone(), true, true),
                monospace_italic(13.5)
            );
        });
        output.textures_delta.clear();

        // Installed regular with no style faces: bundled style families are
        // removed, so requested styles are ignored rather than borrowed from
        // Default.
        let regular = Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/SpaceMono-Regular.ttf"
        )));
        let defs = build(
            Some(PrimaryFaces {
                regular,
                bold: None,
                italic: None,
                bold_italic: None,
            }),
            &[],
        );
        assert!(!defs.families.contains_key(&monospace_bold(1.0).family));
        assert!(!defs.families.contains_key(&monospace_italic(1.0).family));
        assert!(
            !defs
                .families
                .contains_key(&monospace_bold_italic(1.0).family)
        );
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let regular = FontId::monospace(13.5);
            for (bold, italic) in [(true, false), (false, true), (true, true)] {
                assert_eq!(styled(ui.ctx(), regular.clone(), bold, italic), regular);
            }
            // A caller-provided absent style family falls back to monospace.
            assert_eq!(
                styled(ui.ctx(), monospace_bold(13.5), false, false),
                regular
            );
        });
        output.textures_delta.clear();
    }

    #[test]
    fn explicit_fallbacks_sit_after_primary_and_ahead_of_bundled_fallbacks() {
        let sym = Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/DejaVuSansMono.ttf"
        )));
        let fallback = |name: &str| FallbackFaces {
            name: name.into(),
            regular: sym.clone(),
            bold: None,
            italic: None,
            bold_italic: None,
        };
        let defs = build(None, &[fallback("First"), fallback("Second")]);
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let chain = &defs.families[&family];
            assert_eq!(chain[0], DEFAULT_FAMILY);
            assert!(chain[1].contains("First"));
            assert!(chain[2].contains("Second"));
            assert!(chain.iter().position(|n| n == "Hack").unwrap() > 2);
        }
        for family in [
            monospace_bold(1.0).family,
            monospace_italic(1.0).family,
            monospace_bold_italic(1.0).family,
        ] {
            let chain = &defs.families[&family];
            assert!(chain[0].starts_with(DEFAULT_FAMILY));
            assert!(chain[1].contains("First"));
            assert!(chain[2].contains("Second"));
            assert!(chain.iter().position(|n| n == "Hack").unwrap() > 2);
        }
    }
}
