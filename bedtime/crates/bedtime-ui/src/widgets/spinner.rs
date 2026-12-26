use crate::{MotionPolicy, Theme, theme, tokens::*};

/// Something's happening and it isn't known how long it'll take.
///
/// ```ignore
/// ui.add(Spinner::new());
/// ```
#[must_use = "a spinner does nothing until it's added to a Ui"]
#[derive(Clone, Copy, Default)]
pub struct Spinner {
    color: Option<egui::Color32>,
}

impl Spinner {
    /// As big as a line of text.
    pub fn new() -> Self {
        Self::default()
    }
    /// In this colour (the muted one, unless set): beside text that's
    /// coloured, say.
    pub fn color(mut self, color: egui::Color32) -> Self {
        self.color = Some(color);
        self
    }

    /// Draw it in `rect`, taking no room (in a row that's painted by hand).
    pub fn paint_at(self, ui: &egui::Ui, rect: egui::Rect) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let color = self
            .color
            .unwrap_or_else(|| theme::color(Theme::of(ui).palette.muted));
        if MotionPolicy::of(ui).enabled {
            egui::Spinner::new().color(color).paint_at(ui, rect);
        } else {
            let radius = rect.width().min(rect.height()) * 0.09;
            for offset in [-1.0, 0.0, 1.0] {
                let center = rect.center() + egui::vec2(offset * radius * 3.0, 0.0);
                ui.painter().circle_filled(center, radius, color);
            }
        }
    }
}

impl egui::Widget for Spinner {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let side = Control::font(ui);
        let (rect, response) =
            ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
        response.widget_info(|| egui::WidgetInfo::new(egui::WidgetType::ProgressIndicator));
        self.paint_at(ui, rect);
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_motion_draws_a_static_indicator() {
        let context = egui::Context::default();
        crate::ambient::install(
            &context,
            Theme::dark().into(),
            MotionPolicy {
                enabled: false,
                ..Default::default()
            },
            Default::default(),
        );
        let mut output = context.run_ui(Default::default(), |ui| {
            let response = ui.add(Spinner::new());
            let expected = Control::font(ui);
            assert!((response.rect.width() - expected).abs() < 0.5);
            assert!((response.rect.height() - expected).abs() < 0.5);
        });
        output.textures_delta.clear();
        let dots = output
            .shapes
            .iter()
            .filter(|shape| matches!(shape.shape, egui::Shape::Circle(_)))
            .count();
        assert_eq!(dots, 3);
    }
}
