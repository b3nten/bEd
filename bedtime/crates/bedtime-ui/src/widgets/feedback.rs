use crate::{Control, Space, TextRole, Theme, Tone, theme};

#[must_use = "a badge does nothing until it's added to a Ui"]
pub struct Badge {
    text: String,
    tone: Tone,
    dot: bool,
}

impl Badge {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: Tone::Neutral,
            dot: false,
        }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn dot(mut self) -> Self {
        self.dot = true;
        self
    }
}

impl egui::Widget for Badge {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let palette = &Theme::of(ui).palette;
        let tint = self.tone.rgba(palette);
        let ink = theme::color(theme::mix(palette.text, tint, 0.25));
        let font = Control::font(ui);
        let height = Control::height(ui);
        let padding = (font * 0.6).round();
        let radius = (font * 0.24).round();
        let leading = if self.dot {
            2.0 * radius + Space::Xs.px(ui)
        } else {
            0.0
        };
        let mut job = egui::text::LayoutJob::simple_singleline(
            self.text.clone(),
            egui::FontId::proportional(font),
            ink,
        );
        let inset = padding * 2.0 + leading;
        job.wrap =
            egui::text::TextWrapping::truncate_at_width((ui.available_width() - inset).max(font));
        let galley = ui.painter().layout_job(job);
        let width = (galley.size().x + inset).max(height);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), &self.text)
        });
        if ui.is_rect_visible(rect) {
            let painter = ui.painter_at(rect);
            let fill = theme::mix(palette.panel_background, tint, 0.13);
            painter.rect_filled(rect, height / 2.0, theme::color(fill));
            let start = rect.center() - (galley.size() + egui::vec2(leading, 0.0)) / 2.0;
            if self.dot {
                painter.circle_filled(
                    egui::pos2(start.x + radius, rect.center().y),
                    radius,
                    theme::color(tint),
                );
            }
            painter.galley(start + egui::vec2(leading, 0.0), galley, ink);
        }
        response
    }
}

#[must_use = "a progress bar does nothing until it's added to a Ui"]
pub struct ProgressBar {
    fraction: f32,
    label: String,
    tone: Tone,
    width: Option<f32>,
    percentage: bool,
}

impl ProgressBar {
    pub fn new(fraction: f32) -> Self {
        Self {
            fraction: if fraction.is_nan() {
                0.0
            } else {
                fraction.clamp(0.0, 1.0)
            },
            label: String::new(),
            tone: Tone::Accent,
            width: None,
            percentage: false,
        }
    }

    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn show_percentage(mut self) -> Self {
        self.percentage = true;
        self
    }
}

impl egui::Widget for ProgressBar {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let available = super::fill_width(ui, ui.spacing().slider_width);
        let width = self.width.unwrap_or(available).min(available).max(0.0);
        let height = Control::height(ui);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        let percent = self.fraction * 100.0;
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(
                egui::WidgetType::ProgressIndicator,
                ui.is_enabled(),
                &self.label,
            );
            info.value = Some(f64::from(percent));
            info
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let palette = &Theme::of(ui).palette;
        let painter = ui.painter_at(rect);
        let mut track_width = width;
        if self.percentage {
            let font = egui::FontId::monospace(TextRole::Small.size(ui));
            let ink = theme::color(palette.text);
            let reserved = painter
                .layout_no_wrap("100%".into(), font.clone(), ink)
                .size()
                .x
                + Space::Sm.px(ui);
            if width >= reserved + height {
                painter.text(
                    rect.right_center(),
                    egui::Align2::RIGHT_CENTER,
                    format!("{percent:.0}%"),
                    font,
                    ink,
                );
                track_width -= reserved;
            }
        }
        let thickness = (height * 0.4).round().max(2.0);
        let track = egui::Rect::from_min_size(
            rect.left_center() - egui::vec2(0.0, thickness / 2.0),
            egui::vec2(track_width, thickness),
        );
        let rail = theme::distinct(palette.border, palette.panel_background, palette.text);
        let count = (track_width / thickness).round().max(1.0);
        let step = track_width / count;
        let mut mesh = egui::Mesh::default();
        for i in 0..count as usize {
            let mut cell = egui::Rect::from_min_size(
                track.min + egui::vec2(i as f32 * step, 0.0),
                egui::vec2((step - 1.0).max(1.0), thickness),
            );
            mesh.add_colored_rect(cell, theme::color(rail));
            let part = (self.fraction * count - i as f32).clamp(0.0, 1.0);
            if part > 0.0 {
                cell.set_width(cell.width() * part);
                mesh.add_colored_rect(cell, theme::color(self.tone.rgba(palette)));
            }
        }
        painter.add(mesh);
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_bounded_even_before_the_total_is_known() {
        for (input, expected) in [(f32::NAN, 0.0), (-1.0, 0.0), (0.4, 0.4), (2.0, 1.0)] {
            assert_eq!(ProgressBar::new(input).fraction, expected);
        }
    }

    #[test]
    fn feedback_tracks_control_height_and_constrained_width() {
        let mut output = egui::Context::default().run_ui(Default::default(), |ui| {
            ui.set_width(90.0);
            let height = Control::height(ui);
            let badge = ui.add(Badge::new("Indexing the workspace").dot());
            assert_eq!(badge.rect.height(), height);
            assert!(badge.rect.width() <= 90.0);
            let bar = ui.add(ProgressBar::new(0.5).show_percentage());
            assert_eq!(bar.rect.size(), egui::vec2(90.0, height));
            let narrow = ui.add(ProgressBar::new(0.5).width(16.0).show_percentage());
            assert_eq!(narrow.rect.width(), 16.0);
        });
        output.textures_delta.clear();
    }
}
