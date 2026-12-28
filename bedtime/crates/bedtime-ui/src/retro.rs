//! Pixel details live in paint space. Keep hit boxes, text and the continuous
//! values behind e.g. slider drags independent of the grid.
use crate::theme::{Palette, color, mix};
use egui::{Color32, Mesh, Painter, Pos2, Rect, Vec2, emath::GuiRounding as _, pos2, vec2};

/// One axis-aligned mesh per ornament. Unlike stroked paths the edges stay
/// hard, even at fractional scale, and adjacent cells share a pixel boundary.
#[derive(Default)]
struct Pixels(Mesh);

impl Pixels {
    fn block(&mut self, rect: Rect, ink: Color32) {
        if rect.is_positive() && ink != Color32::TRANSPARENT {
            self.0.add_colored_rect(rect, ink);
        }
    }

    fn paint(mut self, painter: &Painter) {
        if self.0.vertices.is_empty() {
            return;
        }
        let scale = painter.pixels_per_point();
        for v in &mut self.0.vertices {
            v.pos = v.pos.round_to_pixels(scale);
        }
        painter.add(self.0);
    }
}

/// A sprite with its most significant column on the left. Keep the grid
/// centred as a unit; the individual runs snap when the mesh is submitted.
pub(crate) fn sprite(
    painter: &Painter,
    center: Pos2,
    cell: f32,
    width: u32,
    rows: &[u16],
    ink: Color32,
) {
    let origin = center - vec2(width as f32, rows.len() as f32) * (cell * 0.5);
    let mut pixels = Pixels::default();
    for (y, &row) in rows.iter().enumerate() {
        for x in 0..width {
            if row & (1 << (width - x - 1)) != 0 {
                let at = origin + vec2(x as f32, y as f32) * cell;
                pixels.block(Rect::from_min_size(at, Vec2::splat(cell)), ink);
            }
        }
    }
    pixels.paint(painter);
}

/// A keycap with a notched silhouette, a top glint and a two-tone base.
/// Only the face moves; no layout shift when a key goes down.
pub(crate) fn key(painter: &Painter, rect: Rect, fill: Color32, edge: Color32, down: bool) {
    if rect.width().min(rect.height()) < 7.0 {
        if rect.is_positive() {
            painter.rect_filled(rect, 0.0, fill);
        }
        return;
    }
    let mut px = Pixels::default();
    let mut r = rect;
    if down {
        r.min.y += 1.0;
    }
    let (l, t, w, h) = (r.left(), r.top(), r.width(), r.height());
    let mut strip = |x, y, width, height, c| {
        px.block(
            Rect::from_min_size(pos2(l + x, t + y), vec2(width, height)),
            c,
        );
    };
    strip(2.0, 0.0, w - 4.0, 1.0, edge);
    strip(2.0, h - 1.0, w - 4.0, 1.0, edge);
    for x in [0.0, w - 1.0] {
        strip(x, 2.0, 1.0, h - 4.0, edge);
    }
    for y in [1.0, h - 2.0] {
        for x in [1.0, w - 2.0] {
            strip(x, y, 1.0, 1.0, edge);
        }
        strip(2.0, y, w - 4.0, 1.0, fill);
    }
    strip(1.0, 2.0, w - 2.0, h - 4.0, fill);
    let shine = Color32::from_white_alpha(65);
    let shade = Color32::from_black_alpha(60);
    strip(2.0, 1.0, w - 4.0, 1.0, if down { shade } else { shine });
    if !down {
        strip(1.0, 2.0, 1.0, h - 4.0, Color32::from_white_alpha(24));
        strip(w - 2.0, 2.0, 1.0, h - 4.0, Color32::from_black_alpha(32));
        strip(2.0, h - 2.0, w - 4.0, 1.0, shade);
    }
    px.paint(painter);
}

/// Four register marks rather than a second border.
pub(crate) fn focus(painter: &Painter, rect: Rect, accent: Color32) {
    let mut px = Pixels::default();
    let size = (rect.width().min(rect.height()) * 0.3).clamp(2.0, 6.0);
    for (x, dx) in [(rect.left(), 1.0), (rect.right(), -1.0)] {
        for (y, dy) in [(rect.top(), 1.0), (rect.bottom(), -1.0)] {
            let corner = pos2(x, y);
            for d in [vec2(size * dx, dy * 1.5), vec2(dx * 1.5, size * dy)] {
                px.block(Rect::from_two_pos(corner, corner + d), accent);
            }
        }
    }
    px.paint(painter);
}

/// Recessed, with the light hitting the lower lip.
pub(crate) fn well(painter: &Painter, rect: Rect, fill: Color32, edge: Color32) {
    if !rect.is_positive() {
        return;
    }
    painter.rect(
        rect,
        0.0,
        fill,
        egui::Stroke::new(1.0, edge),
        egui::StrokeKind::Inside,
    );
    let r = rect.shrink(1.0);
    if r.height() >= 3.0 && r.width() >= 2.0 {
        let mut px = Pixels::default();
        px.block(
            Rect::from_min_size(r.min, vec2(r.width(), 1.0)),
            Color32::from_black_alpha(64),
        );
        px.block(
            Rect::from_min_size(r.left_bottom() - Vec2::Y, vec2(r.width(), 1.0)),
            Color32::from_white_alpha(30),
        );
        px.paint(painter);
    }
}

const BAYER: [[usize; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Coarse grip in the unused part of a tab bar, never behind a label.
pub(crate) fn grip(painter: &Painter, rect: Rect, ink: Color32) {
    let cell = (rect.height() / 12.0).round().max(1.0);
    let mut px = Pixels::default();
    // Break up long bars: the check dissolves into widely spaced dots.
    let columns = (rect.width() / cell) as usize;
    let start = rect.left_center() - Vec2::Y * 2.5 * cell;
    for x in 0..columns {
        let fade = x as f32 / columns.min(100) as f32;
        let density = (8.0 - 7.0 * fade).max(1.0) as usize;
        for y in 0..5 {
            if BAYER[y % 4][x % 4] < density {
                let at = start + vec2(x as f32, y as f32) * cell;
                px.block(Rect::from_min_size(at, Vec2::splat(cell)), ink);
            }
        }
    }
    px.paint(painter);
}

/// A selection cursor and a short ordered-dither fade, reading left to right.
pub(crate) fn highlight(painter: &Painter, rect: Rect, fill: Color32, ink: Color32) {
    if !rect.is_positive() || fill == Color32::TRANSPARENT {
        return;
    }
    cursor(painter, rect, fill, ink);
    dither(painter, rect, ink.gamma_multiply(0.15), false);
}

pub(crate) fn cursor(painter: &Painter, rect: Rect, fill: Color32, ink: Color32) {
    if !rect.is_positive() {
        return;
    }
    painter.rect_filled(rect, 0.0, fill);
    let mut px = Pixels::default();
    let cell = (rect.height() / 11.0).round().clamp(1.0, 3.0);
    px.block(
        Rect::from_min_size(rect.min, vec2(cell.min(rect.width()), rect.height())),
        ink,
    );
    px.paint(painter);
}

pub(crate) fn dither(painter: &Painter, rect: Rect, ink: Color32, from_left: bool) {
    if !rect.is_positive() {
        return;
    }
    let mut px = Pixels::default();
    let cell = (rect.height() / 11.0).round().clamp(1.0, 3.0);
    let rows = ((rect.height() / cell) as usize).min(64);
    let cols = ((rect.width() / cell) as usize).min(16);
    for y in 0..rows {
        for x in 0..cols {
            if BAYER[y % 4][x % 4] * 2 + x < cols {
                let at = if from_left {
                    rect.left_top() + vec2(x as f32, y as f32) * cell
                } else {
                    rect.right_top() + vec2(-1.0 - x as f32, y as f32) * cell
                };
                px.block(Rect::from_min_size(at, Vec2::splat(cell)), ink);
            }
        }
    }
    px.paint(painter);
}

/// A stepped reflection crosses the key only while the pointer enters.
pub(crate) fn glint(painter: &Painter, rect: Rect, hover: f32) {
    if hover <= 0.0 || hover >= 1.0 {
        return;
    }
    let r = rect.shrink(2.0);
    let mut px = Pixels::default();
    // Soften the fast start of the hover easing.
    let progress = hover.powi(4);
    let step = (r.height() / 8.0).round().max(1.0);
    let x = r.left() + ((progress * (r.width() + r.height())) / step).round() * step;
    for i in 0..(r.height() / step).ceil() as usize {
        let at = pos2(x - step * i as f32, r.top() + step * i as f32);
        let band = Rect::from_min_size(at, vec2(step * 3.0, step));
        px.block(band.intersect(r), Color32::from_white_alpha(45));
    }
    px.paint(painter);
}

/// A sliding, ribbed key shared by faders and switches.
pub(crate) fn thumb(painter: &Painter, rect: Rect, p: &Palette, hover: f32, vertical: bool) {
    key(
        painter,
        rect,
        color(mix(p.text, p.accent, 0.28 * hover)),
        color(p.panel_background),
        false,
    );
    let mut px = Pixels::default();
    let size = (rect.width().min(rect.height()) * 0.4).round();
    if size >= 4.0 {
        for x in [-1.5, 1.5] {
            let (offset, bar) = if vertical {
                (vec2(0.0, x), vec2(size, 1.0))
            } else {
                (vec2(x, 0.0), vec2(1.0, size))
            };
            px.block(
                Rect::from_center_size(rect.center() + offset, bar),
                color(p.panel_background),
            );
        }
    }
    px.paint(painter);
}
