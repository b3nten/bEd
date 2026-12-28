//! The sizes and tones components are made of. Each resolves against the
//! `Ui` it's used in, so a zoomed panel's components are zoomed with it.
use crate::theme::{self, Palette, Rgba};

/// The body font size where `ui` is.
fn body(ui: &egui::Ui) -> f32 {
    ui.style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .map_or(13.5, |font| font.size)
}

/// Space between and around things: steps of a quarter of the font size
/// (4 points at the default size).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Space {
    None,
    /// 1 step: inside a compact control.
    Xs,
    /// 2 steps: between related things.
    #[default]
    Sm,
    /// 3 steps: between controls.
    Md,
    /// 4 steps: around a group.
    Lg,
    /// 6 steps: between sections.
    Xl,
}

impl Space {
    pub const ALL: [Self; 6] = [Self::None, Self::Xs, Self::Sm, Self::Md, Self::Lg, Self::Xl];

    /// In points.
    pub fn px(self, ui: &egui::Ui) -> f32 {
        let step = (body(ui) / 4.0).round();
        step * match self {
            Self::None => 0.0,
            Self::Xs => 1.0,
            Self::Sm => 2.0,
            Self::Md => 3.0,
            Self::Lg => 4.0,
            Self::Xl => 6.0,
        }
    }
}

/// The one control size: its text, icon, padding and height.
///
/// Controls share `theme::control_font`, `theme::control_icon` and
/// `theme::control_height`, so inputs, menus and custom-drawn rows all line
/// up at one density.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Control;

impl Control {
    /// The size of a control's text (the base font size).
    pub fn font(ui: &egui::Ui) -> f32 {
        body(ui)
    }

    /// The side of an icon beside a control's text. Icons sit a little larger
    /// than the em size so their artwork, which has its own inset, reads at
    /// the same visual weight as the text.
    pub fn icon(ui: &egui::Ui) -> f32 {
        (Self::font(ui) * 1.25).round()
    }

    /// The space inside a control, around its content: the theme's
    /// `button_padding`.
    pub fn padding(ui: &egui::Ui) -> egui::Vec2 {
        ui.spacing().button_padding
    }

    /// A control's height: a line of its text and its padding. This is
    /// `theme::control_height` for the surface's metrics.
    pub fn height(ui: &egui::Ui) -> f32 {
        (Self::font(ui) * theme::LINE_HEIGHT).ceil() + 2.0 * Self::padding(ui).y
    }
}

/// How round corners are, from the theme's rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Radius {
    None,
    Sm,
    #[default]
    Md,
    Lg,
    /// A pill, or a circle.
    Full,
}

impl Radius {
    pub const ALL: [Self; 5] = [Self::None, Self::Sm, Self::Md, Self::Lg, Self::Full];

    /// In points; `Full` is more than any control is tall.
    pub fn px(self, ui: &egui::Ui) -> f32 {
        let rounding = f32::from(ui.visuals().widgets.inactive.corner_radius.nw);
        match self {
            Self::None => 0.0,
            Self::Sm => rounding / 2.0,
            Self::Md => rounding,
            Self::Lg => rounding * 2.0,
            Self::Full => 255.0,
        }
    }
}

/// What something means, as a colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Neutral,
    Accent,
    Success,
    Warning,
    Error,
}

impl Tone {
    pub const ALL: [Self; 5] = [
        Self::Neutral,
        Self::Accent,
        Self::Success,
        Self::Warning,
        Self::Error,
    ];

    pub fn rgba(self, palette: &Palette) -> Rgba {
        match self {
            Self::Neutral => palette.text,
            Self::Accent => palette.accent,
            Self::Success => palette.success,
            Self::Warning => palette.warning,
            Self::Error => palette.error,
        }
    }
}

/// What a piece of text is, as a size and weight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextRole {
    /// Small print: status bar, badges, hints, counts, micro labels.
    Small,
    #[default]
    Body,
    /// The name of a group or a card.
    Title,
    /// The name of a page.
    Heading,
}

impl TextRole {
    pub const ALL: [Self; 4] = [Self::Small, Self::Body, Self::Title, Self::Heading];

    pub fn size(self, ui: &egui::Ui) -> f32 {
        body(ui)
            * match self {
                Self::Small => theme::SMALL_FONT_SCALE,
                Self::Body | Self::Title => 1.0,
                Self::Heading => 1.2,
            }
    }

    /// Titles and headings are bold.
    pub fn strong(self) -> bool {
        matches!(self, Self::Title | Self::Heading)
    }
}
