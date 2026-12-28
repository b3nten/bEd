//! A tiny dusk landscape in the drag strip. No widget allocation or input
//! capture: even the sun is a perfectly good place to grab the window.
use bedtime::ui::{
    UiComponent, UiContext, egui,
    theme::{Palette, color, mix},
};
use bevy::prelude::World;
use egui::{Color32, ColorImage, Rect, emath::GuiRounding as _, pos2, vec2};

pub(super) struct Horizon;

const WIDTH: usize = 384;
const HEIGHT: usize = 16;

#[derive(Clone)]
struct Scene {
    palette: Palette,
    image: egui::TextureHandle,
}

impl UiComponent for Horizon {
    type Props<'a> = Rect;

    fn draw(ui: &mut egui::Ui, _: &mut World, context: &UiContext<'_>, space: Rect) {
        let scale = ui.painter().pixels_per_point();
        // Fit whole physical pixels, leaving room for the tools on either end.
        let cell = (scale * (space.height() / HEIGHT as f32).min(space.width() / WIDTH as f32))
            .floor()
            / scale;
        if cell <= 0.0 {
            return;
        }
        let size = vec2(WIDTH as f32, HEIGHT as f32) * cell;
        let origin = (space.center() - size * 0.5).round_to_pixels(scale);
        let rect = Rect::from_min_size(origin, size);
        let p = &context.theme.palette;
        let id = ui.id().with("horizon");
        let scene = ui
            .data(|d| d.get_temp::<Scene>(id))
            .filter(|s| s.palette == *p)
            .unwrap_or_else(|| {
                let scene = Scene {
                    image: ui.ctx().load_texture(
                        "Dusk",
                        landscape(p),
                        egui::TextureOptions::NEAREST,
                    ),
                    palette: p.clone(),
                };
                ui.data_mut(|d| d.insert_temp(id, scene.clone()));
                scene
            });
        ui.painter().image(
            scene.image.id(),
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );

        // A shooting star follows the pointer in discrete steps. No idle timer.
        if context.motion.enabled
            && let Some(at) = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|at| rect.contains(*at))
        {
            let painter = ui.painter_at(rect);
            let x = ((at.x - origin.x) / cell).floor();
            let y = ((at.y - origin.y) / cell * 0.4).floor() + 1.0;
            let mut tail = egui::Mesh::default();
            for i in 0..15 {
                let point = origin + vec2(x - i as f32, y - (i / 5) as f32) * cell;
                tail.add_colored_rect(
                    Rect::from_min_size(point, egui::Vec2::splat(cell)),
                    color(p.warning).gamma_multiply(1.0 - i as f32 / 15.0),
                );
            }
            painter.add(tail);
        }
    }
}

fn landscape(p: &Palette) -> ColorImage {
    let mut image = ColorImage::filled([WIDTH, HEIGHT], Color32::TRANSPARENT);
    let sky = p.background;
    let dusk = p.terminal[5];
    let haze = p.terminal[4];
    let sun = p.warning;
    let pine = color(mix(sky, p.accent, 0.42));
    let needles = color(mix(sky, p.accent, 0.78));
    // Drawing from the middle out keeps the sun and its reflection aligned.
    for x in 0..WIDTH {
        let dx = x as i32 - WIDTH as i32 / 2;
        let distance = dx.unsigned_abs() as usize;
        let fade = (1.0 - distance as f32 / 174.0).max(0.0);
        // Overlapping triangular peaks on the far and near shores.
        let peak = |center: i32, height: i32| (height - (dx - center).abs() / 3).max(0) as usize;
        let far = peak(-48, 8)
            .max(peak(32, 7))
            .max(peak(54, 9))
            .max(peak(-24, 5));
        let near = peak(-84, 10)
            .max(peak(-63, 6))
            .max(peak(97, 8))
            .max(peak(71, 6));
        for y in 0..HEIGHT {
            let dot = (x + y) % 2 == 0;
            let band = ((y + usize::from(dot)) / 3) as f32;
            let mut pixel = color(mix(sky, dusk, band * 0.13 * fade));
            if (dx * dx + (y as i32 - 8).pow(2)) <= 44 && y != 8 && y != 11 {
                pixel = color(mix(sun, p.error, y as f32 / 16.0));
            }
            if y >= 12 {
                pixel = color(mix(sky, haze, fade * if dot { 0.25 } else { 0.18 }));
                if distance < 9 && (x + y * 3) % 9 < 6 && y % 2 == 0 {
                    pixel = color(mix(dusk, sun, 0.42));
                }
            } else if y >= 12 - far && far > 0 {
                pixel = color(mix(sky, haze, if dot && y + far < 15 { 0.64 } else { 0.4 }));
            }
            if y >= 15 - near && near > 0 {
                pixel = color(mix(sky, p.accent, if dot { 0.32 } else { 0.17 }));
            }
            image[(x, y)] = pixel.gamma_multiply((fade * 3.0).min(1.0));
        }
    }
    // Two tiers of boughs, brighter on the side facing the sun.
    for (x, h) in [
        (66, 5),
        (74, 8),
        (79, 6),
        (88, 12),
        (96, 9),
        (110, 7),
        (118, 5),
        (140, 4),
        (246, 5),
        (254, 7),
        (267, 9),
        (275, 6),
        (289, 12),
        (298, 9),
        (308, 6),
    ] {
        for i in 0..h - 1 {
            let y = HEIGHT - h + i;
            let span = if i < h / 2 { (i + 1) / 2 } else { (i - 1) / 2 };
            for u in x - span..=x + span {
                image[(u, y)] = if (u < x) == (x < WIDTH / 2) {
                    pine
                } else {
                    needles
                };
            }
        }
        image[(x, HEIGHT - 1)] = pine;
    }
    for (x, y) in [
        (18, 6),
        (30, 10),
        (43, 4),
        (57, 8),
        (92, 2),
        (127, 3),
        (161, 5),
        (173, 2),
        (204, 6),
        (232, 2),
        (260, 3),
        (282, 5),
        (319, 4),
        (334, 10),
        (347, 6),
        (365, 3),
    ] {
        let star = color(mix(p.text, p.warning, 0.35));
        image[(x, y)] = star;
        if x % 2 == 1 {
            for pos in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                image[pos] = star.gamma_multiply(0.55);
            }
        }
    }
    image
}
