use super::Knobs;
use crate::{Radius, Text, Theme, Tone, UiViewport, egui, theme, viewport_image};
use bevy::prelude::*;

#[derive(Component, PartialEq)]
struct Swatch {
    size: UVec2,
    center: Vec2,
    tint: theme::Rgba,
    background: theme::Rgba,
}

pub fn draw(ui: &mut egui::Ui, world: &mut World, panel: Entity, knobs: &mut Knobs) {
    let tone = knobs.choice(
        "Tint",
        &[Tone::Accent, Tone::Warning, Tone::Error, Tone::Neutral],
    );
    let radius = knobs.choice("Corners", &[Radius::Lg, Radius::Md, Radius::None]);
    ui.add(
        Text::new(
            "Click or drag to move the light. Resize the panel to change the texture resolution.",
        )
        .wrap()
        .muted(),
    );
    if !world.entity(panel).contains::<UiViewport>() {
        let image = world
            .resource_mut::<Assets<Image>>()
            .add(viewport_image(UVec2::ONE));
        world.entity_mut(panel).insert(UiViewport::new(image));
    }
    world.get_mut::<UiViewport>(panel).unwrap().corner_radius = radius.px(ui).into();
    let body = egui::TextStyle::Body.resolve(ui.style()).size;
    let size = egui::vec2(
        ui.available_width().min(body * 42.0),
        ui.text_style_height(&egui::TextStyle::Body) * 1.3 * 8.0,
    );
    let response = ui
        .allocate_ui(size, |ui| UiViewport::show(ui, world, panel))
        .inner;
    let view = world.get::<UiViewport>(panel).unwrap();
    if !view.visible {
        return;
    }
    let size = view.physical_size;
    ui.add(Text::caption(format!("{} × {} physical pixels", size.x, size.y)).muted());
    let id = ui.make_persistent_id("light");
    let mut center = ui
        .data(|data| data.get_temp(id))
        .unwrap_or(Vec2::splat(0.5));
    if let Some(pointer) = response.interact_pointer_pos() {
        let relative = (pointer - response.rect.min) / response.rect.size();
        center = Vec2::new(relative.x, relative.y).clamp(Vec2::ZERO, Vec2::ONE);
        ui.data_mut(|data| data.insert_temp(id, center));
    }
    let palette = &Theme::of(ui).palette;
    let swatch = Swatch {
        size,
        center,
        tint: tone.rgba(palette),
        background: palette.surface,
    };
    if world.get::<Swatch>(panel) == Some(&swatch) {
        return;
    }
    let handle = view.image.clone();
    let mut images = world.resource_mut::<Assets<Image>>();
    if let Some(mut image) = images.get_mut(&handle) {
        paint(&mut image, &swatch);
    }
    world.entity_mut(panel).insert(swatch);
}

fn paint(image: &mut Image, swatch: &Swatch) {
    let size = swatch.size;
    let center = swatch.center;
    let dimensions = size.as_vec2();
    let origin = center * dimensions;
    let scale = 1.0 / dimensions.min_element();
    let ramp: [[u8; 4]; 256] = std::array::from_fn(|index| {
        theme::color(theme::mix(
            swatch.tint,
            swatch.background,
            index as f32 / 255.0,
        ))
        .to_array()
    });
    let mut extent = image.texture_descriptor.size;
    extent.width = size.x;
    extent.height = size.y;
    image.data.get_or_insert_with(Vec::new);
    image.resize(extent);
    let pixels = image.data.as_mut().unwrap();
    for (row, line) in pixels.chunks_exact_mut(size.x as usize * 4).enumerate() {
        let vertical = (row as f32 - origin.y) * scale;
        for (column, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let horizontal = (column as f32 - origin.x) * scale;
            let distance = horizontal * horizontal + vertical * vertical;
            *pixel = ramp[(distance * 510.0).min(255.0) as usize];
        }
    }
}
