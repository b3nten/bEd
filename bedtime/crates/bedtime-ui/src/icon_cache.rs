//! Context-local, on-demand SVG raster cache.
//!
//! Each camera/egui context owns its own `IconCache`. Icons are parsed and
//! rasterized lazily on first draw at their exact physical pixel size, and
//! retired after `RETIRE_AFTER_FRAMES` unused frames.
use crate::icons::{Icon, IconKey, IconRegistry};
use egui::{Context, TextureHandle, TextureId};
use std::{collections::HashMap, sync::Arc};

/// Drop rasterized textures that haven't been drawn for this many frames.
const RETIRE_AFTER_FRAMES: u64 = 60;

#[derive(Clone, PartialEq, Eq, Hash)]
struct RasterKey {
    key: IconKey,
    // A parsed SVG is immutable. Its Arc identity distinguishes artwork
    // revisions; the entry retains that Arc so its address cannot be reused.
    artwork: usize,
    pixels: u32,
}

impl RasterKey {
    fn new(key: IconKey, icon: &Icon, pixels: u32) -> Self {
        Self {
            key,
            artwork: Arc::as_ptr(&icon.tree) as usize,
            pixels,
        }
    }
}

struct Raster {
    _artwork: Icon,
    texture: TextureHandle,
    last_used: u64,
}

#[derive(Default)]
pub(crate) struct IconCache {
    registry: IconRegistry,
    generation: Option<u64>,
    resolved: HashMap<IconKey, Icon>,
    rasters: HashMap<RasterKey, Raster>,
    frame: u64,
    pub rasterizations: u64,
}

impl IconCache {
    pub fn with_registry(registry: IconRegistry) -> Self {
        let generation = Some(registry.generation());
        Self {
            registry,
            generation,
            ..Default::default()
        }
    }

    pub fn clear(&mut self) {
        self.rasters.clear();
        self.resolved.clear();
        self.frame = 0;
        self.rasterizations = 0;
    }

    /// Begin a new frame: sync with `registry` (clearing stale resolutions if
    /// packs changed) and retire textures unused for `RETIRE_AFTER_FRAMES`.
    pub fn begin_frame(&mut self, registry: &IconRegistry) {
        self.frame += 1;
        let generation = registry.generation();
        if self.generation != Some(generation) {
            self.registry = registry.clone();
            self.generation = Some(generation);
            self.resolved.clear();
            self.rasters.clear();
        }
        let frame = self.frame;
        self.rasters
            .retain(|_, raster| frame.saturating_sub(raster.last_used) <= RETIRE_AFTER_FRAMES);
    }

    /// Return (or lazily rasterize and upload) the texture for `key` at exact
    /// physical size `pixels`.
    pub fn texture(&mut self, ctx: &Context, key: &IconKey, pixels: u32) -> Option<TextureId> {
        let pixels = pixels.max(1);
        let icon = self
            .resolved
            .entry(key.clone())
            .or_insert_with(|| self.registry.resolve(key.as_str()))
            .clone();
        let raster_key = RasterKey::new(key.clone(), &icon, pixels);
        if let Some(raster) = self.rasters.get_mut(&raster_key) {
            raster.last_used = self.frame;
            return Some(raster.texture.id());
        }
        let bytes = icon.rasterize(pixels).ok()?;
        let texture = ctx.load_texture(
            format!("bedtime-icon:{}:{pixels}", key.as_str()),
            egui::ColorImage::from_rgba_unmultiplied([pixels as usize, pixels as usize], &bytes),
            egui::TextureOptions::LINEAR,
        );
        let id = texture.id();
        self.rasters.insert(
            raster_key,
            Raster {
                _artwork: icon,
                texture,
                last_used: self.frame,
            },
        );
        self.rasterizations += 1;
        Some(id)
    }

    pub fn paint(
        &mut self,
        painter: &egui::Painter,
        key: &IconKey,
        center: egui::Pos2,
        side: f32,
        tint: egui::Color32,
    ) {
        use egui::emath::GuiRounding as _;
        let density = painter.pixels_per_point();
        let pixels = (side * density).round().max(1.0) as u32;
        if let Some(texture) = self.texture(painter.ctx(), key, pixels) {
            let size = egui::Vec2::splat(pixels as f32 / density);
            let origin = (center - size / 2.0).round_to_pixels(density);
            painter.image(
                texture,
                egui::Rect::from_min_size(origin, size),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                tint,
            );
        }
    }

    pub fn textures(&self) -> usize {
        self.rasters.len()
    }
}
