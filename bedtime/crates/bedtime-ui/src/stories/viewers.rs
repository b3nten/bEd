use super::{Knobs, LANGUAGES, stateful};
use crate::{
    BuiltinIcon, CodeView, Floating, UiContext,
    hex::HexViewer,
    picker::{self, Picker, PickerEvent, PickerRows, PickerState},
    prelude::*,
    theme, tree,
};

#[derive(Clone, Copy)]
pub enum Viewer {
    Code,
    Hex,
    #[cfg(feature = "data")]
    Data,
    #[cfg(feature = "markdown")]
    Markdown,
    #[cfg(feature = "image")]
    Image,
    Floating,
    Tree,
    Picker,
}

impl Viewer {
    pub const ALL: &'static [Self] = &[
        Self::Code,
        Self::Hex,
        #[cfg(feature = "data")]
        Self::Data,
        #[cfg(feature = "markdown")]
        Self::Markdown,
        #[cfg(feature = "image")]
        Self::Image,
        Self::Floating,
        Self::Tree,
        Self::Picker,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Code => "Code View",
            Self::Hex => "Hex Viewer",
            #[cfg(feature = "data")]
            Self::Data => "Data Tree",
            #[cfg(feature = "markdown")]
            Self::Markdown => "Markdown View",
            #[cfg(feature = "image")]
            Self::Image => "Image View",
            Self::Floating => "Floating",
            Self::Tree => "Tree Rows",
            Self::Picker => "Picker",
        }
    }

    pub fn draw(self, ui: &mut egui::Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
        ui.scope(|ui| {
            let em = egui::TextStyle::Body.resolve(ui.style()).size;
            ui.set_max_width(ui.available_width().clamp(20.0 * em, 52.0 * em));
            ui.spacing_mut().item_spacing.y = Space::Sm.px(ui);
            match self {
                Self::Code => code(ui, context, knobs),
                Self::Hex => hex(ui, context, knobs),
                #[cfg(feature = "data")]
                Self::Data => data(ui, context, knobs),
                #[cfg(feature = "markdown")]
                Self::Markdown => markdown(ui, context, knobs),
                #[cfg(feature = "image")]
                Self::Image => image(ui, context, knobs),
                Self::Floating => floating(ui, context, knobs),
                Self::Tree => tree_rows(ui, context, knobs),
                Self::Picker => languages(ui, context, knobs),
            }
        });
    }
}

fn preview(ui: &mut Ui, rows: f32, draw: impl FnOnce(&mut Ui)) {
    Card::new().fill_width().show(ui, |ui| {
        ui.set_height(rows * ui.text_style_height(&egui::TextStyle::Body) * 1.3);
        ui.shrink_clip_rect(ui.max_rect());
        draw(ui);
    });
}

const SOURCE: &str = r#"fn sample(x: u8, y: u8) -> [u8; 4] {
    [x, y, 255 - x, 255]
}

fn main() {
    let pixels: Vec<_> = (0..32).flat_map(|y| (0..32).map(move |x| sample(x * 8, y * 8))).collect();

    println!("First pixel: {:?}", pixels[0]);
    println!("Last pixel: {:?}", pixels.last());
}"#;

fn code(ui: &mut Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
    let state = knobs.viewer_state(ui, || CodeView::new(SOURCE).language("rust"));
    let mut view = state.lock().unwrap();
    view.wrap = knobs.toggle("Wrap long lines", true);
    Row::new().wrap().show(ui, |ui| {
        if ui
            .add(Button::new("Find sample").icon(BuiltinIcon::Search))
            .clicked()
        {
            view.find(Some("sample"));
        }
        ui.add(Text::caption("main.rs · Select text to copy it").muted());
    });
    preview(ui, 11.0, |ui| {
        view.show(ui, context);
    });
}

const PNG: &[u8] = include_bytes!("../../../../../tests/fixtures/images/sample.png");

fn hex(ui: &mut Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
    let state = knobs.viewer_state(ui, HexViewer::default);
    let mut view = state.lock().unwrap();
    Row::new().wrap().show(ui, |ui| {
        if ui
            .add(Button::new("Find bytes").icon(BuiltinIcon::Search))
            .clicked()
        {
            view.find();
        }
        if ui.add(Button::new("Go to offset")).clicked() {
            view.go_to_offset();
        }
        ui.add(Text::caption("Try IHDR or 89 50 4E 47").muted());
    });
    preview(ui, 12.0, |ui| {
        let keys = ui.rect_contains_pointer(ui.max_rect()) && !ui.ctx().text_edit_focused();
        view.show(ui, context, PNG, keys);
    });
    if knobs.toggle("Show byte value", true) {
        let offset = view.cursor();
        let byte = PNG[offset as usize];
        ui.add(
            Text::caption(format!(
                "sample.png · 0x{offset:X} → {byte:02X} hex · {byte} decimal · {byte:08b} binary"
            ))
            .muted()
            .wrap(),
        );
    }
}

#[cfg(feature = "data")]
fn data(ui: &mut Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
    use crate::data::{DataTree, Format, parse};

    const JSON: &str = r#"{
        "name": "Field notes",
        "preview": {"file": "sample.png", "size": [32, 32], "smooth": false},
        "pages": [{"title": "Introduction", "draft": false}, {"title": "Palette", "draft": true}],
        "published": null
    }"#;
    const TOML: &str = r#"[package]
name = "field-notes"
version = "0.1.0"
edition = "2024"

[features]
default = ["preview", "export"]
preview = []
export = []"#;
    let format = knobs.choice("Format", &[Format::Json, Format::Toml]);
    let state = knobs.viewer_state(ui, || {
        let tree = |format, text| DataTree::new(parse(format, text).expect("valid sample").into());
        (tree(Format::Json, JSON), tree(Format::Toml, TOML))
    });
    let mut trees = state.lock().unwrap();
    let (file, tree) = match format {
        Format::Json => ("notes.json", &mut trees.0),
        Format::Toml => ("Cargo.toml", &mut trees.1),
    };
    ui.add(
        Text::caption(format!(
            "{file} · Click a key to select it. Right-click to copy its path or value."
        ))
        .muted()
        .wrap(),
    );
    ui.push_id(file, |ui| {
        preview(ui, 11.0, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            tree.show(ui, context);
        });
    });
    if let Some(path) = &tree.selected {
        ui.add(Text::new(format!("Path: {path}")).selectable());
    }
}

#[cfg(feature = "markdown")]
fn markdown(ui: &mut Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
    use crate::markdown::{MarkdownStyle, MarkdownView};

    const NOTES: &str = r#"# Field notes

A **32 × 32** preview of a gradient. [Jump to the palette](#palette)

## Checklist

- [x] Draw the first row
- [x] Save `sample.png`
- [ ] Print a proof

> [!TIP]
> Zoom in to see how the colours change between pixels.

## Palette

| Channel | Value |
| --- | ---: |
| Red | x |
| Green | y |
| Blue | 255 − x |

```rust
let rgba = [x, y, 255 - x, 255];
```

[Back to the top](#field-notes)"#;
    let state = knobs.viewer_state(ui, || MarkdownView::new(NOTES).code_language("rust"));
    let mut view = state.lock().unwrap();
    view.style = knobs.choice("Style", &[MarkdownStyle::Document, MarkdownStyle::Compact]);
    preview(ui, 13.0, |ui| {
        let link = match view.style {
            MarkdownStyle::Document => view.show(ui, context),
            MarkdownStyle::Compact => {
                egui::ScrollArea::vertical()
                    .id_salt("compact")
                    .auto_shrink(false)
                    .show(ui, |ui| view.show(ui, context))
                    .inner
            }
        };
        if let Some(anchor) = link.as_deref().and_then(|link| link.strip_prefix('#')) {
            view.scroll_to = Some(anchor.to_owned());
            ui.ctx().request_repaint();
        }
    });
}

#[cfg(feature = "image")]
fn image(ui: &mut Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
    use crate::image::{ImageView, decode};
    use std::sync::Arc;

    let state = knobs.viewer_state(ui, || {
        (
            ImageView::default(),
            Arc::new(decode(PNG).expect("valid sample.png")),
        )
    });
    let (view, picture) = &mut *state.lock().unwrap();
    view.controls = knobs.toggle("Show zoom controls", true);
    Row::new().wrap().show(ui, |ui| {
        if ui.add(Button::new("Fit image")).clicked() {
            view.fit();
        }
        if ui.add(Button::new("Actual size")).clicked() {
            view.actual_size();
        }
        ui.add(Text::caption("Scroll to zoom. Drag to pan.").muted());
    });
    preview(ui, 13.0, |ui| {
        let keys = ui.rect_contains_pointer(ui.max_rect());
        let response = view.show(ui, context, picture, keys);
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, "sample.png"));
    });
}

fn floating(ui: &mut Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
    let pinned = knobs.toggle("Always show controls", true);
    let anchor = if knobs.toggle("Top edge", false) {
        egui::Align2::CENTER_TOP
    } else {
        egui::Align2::CENTER_BOTTOM
    };
    ui.add(
        Text::caption("Use the arrows over the swatch to browse the theme colours.")
            .muted()
            .wrap(),
    );
    stateful(
        ui,
        "swatch",
        || 1_usize,
        |ui, index| {
            let line = ui.text_style_height(&egui::TextStyle::Body) * 1.3;
            let size = egui::vec2(ui.available_width(), 9.0 * line);
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let tones = Tone::ALL;
            let tone = tones[*index];
            let color = tone.rgba(&context.theme.palette);
            ui.painter()
                .rect_filled(rect, Radius::Md.px(ui), theme::color(color));
            ui.add(
                Text::new(format!("{tone:?} · {}", crate::widgets::to_hex(&color))).selectable(),
            );
            let visible = rect.intersect(ui.clip_rect());
            if !visible.is_positive() || visible.height() < line + Space::Xl.px(ui) {
                return;
            }
            let id = ui.make_persistent_id("swatch-controls");
            Floating::new(id, visible, anchor)
                .shown(pinned)
                .show(&mut context.frame(ui), |f| {
                    if f.floating_button(BuiltinIcon::ChevronLeft, "Previous swatch")
                        .clicked()
                    {
                        *index = (*index + tones.len() - 1) % tones.len();
                    }
                    f.floating_label(format!("{} / {}", *index + 1, tones.len()));
                    if f.floating_button(BuiltinIcon::ChevronRight, "Next swatch")
                        .clicked()
                    {
                        *index = (*index + 1) % tones.len();
                    }
                });
            if tone != tones[*index] {
                ui.ctx().request_repaint();
            }
        },
    );
}

fn tree_rows(ui: &mut Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
    let icons = knobs.toggle("Show icons", true);
    let p = &context.theme.palette;
    stateful(
        ui,
        "files",
        || (true, "main.rs"),
        |ui, (open, selected)| {
            Card::new().fill_width().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (name, depth, icon) in [
                    ("src", 0, BuiltinIcon::Folder),
                    ("main.rs", 1, BuiltinIcon::Rust),
                    ("palette.rs", 1, BuiltinIcon::Rust),
                    ("Cargo.toml", 0, BuiltinIcon::Config),
                    ("notes.json", 0, BuiltinIcon::Json),
                    ("README.md", 0, BuiltinIcon::Markdown),
                    ("sample.png", 0, BuiltinIcon::Image),
                ] {
                    if depth > 0 && !*open {
                        continue;
                    }
                    let folder = icon == BuiltinIcon::Folder;
                    let size = egui::vec2(ui.available_width(), tree::row_height(context));
                    let (_, rect) = ui.allocate_space(size);
                    let id = ui.make_persistent_id(("file", name));
                    let response = ui.interact(rect, id, egui::Sense::click());
                    if response.clicked() {
                        *selected = name;
                        if folder {
                            *open = !*open;
                        }
                    }
                    let chosen = *selected == name;
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            ui.is_enabled(),
                            chosen,
                            name,
                        )
                    });
                    let row = tree::Row {
                        label: Some(name),
                        depth,
                        icon: icons.then_some(if folder && *open {
                            BuiltinIcon::FolderOpen
                        } else {
                            icon
                        }),
                        expanded: folder.then_some(*open),
                        selected: chosen,
                        ink: theme::color(p.text),
                        icon_ink: if folder { p.accent } else { p.muted },
                    };
                    tree::paint_row(ui, context, row, rect, Some(&response), 1.0, tree::INDENT);
                }
            });
            ui.add(Text::caption(format!("Selected: {selected}")).muted());
        },
    );
}

#[derive(Default)]
struct Languages(Vec<(&'static str, i32, Vec<usize>)>);

impl PickerRows for Languages {
    fn filter(&mut self, query: &str) {
        self.0.clear();
        self.0.extend(LANGUAGES.into_iter().filter_map(|name| {
            picker::fuzzy(name, query).map(|(score, matched)| (name, score, matched))
        }));
        self.0.sort_by_key(|row| std::cmp::Reverse(row.1));
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn label(&self, row: usize) -> String {
        self.0[row].0.into()
    }

    fn paint(&self, ui: &mut Ui, context: &UiContext<'_>, rect: egui::Rect, row: usize) {
        let (name, _, matched) = &self.0[row];
        let p = &context.theme.palette;
        let text = theme::color(p.text);
        let font = egui::TextStyle::Body.resolve(ui.style());
        let job = picker::highlighted(name, matched, font, text, theme::color(p.accent));
        let galley = ui.painter().layout_job(job);
        let at = rect.left_center() + egui::vec2(Space::Sm.px(ui), -galley.size().y / 2.0);
        ui.painter_at(rect).galley(at, galley, text);
    }
}

fn languages(ui: &mut Ui, context: &UiContext<'_>, knobs: &mut Knobs) {
    let max_rows = knobs.choice("Visible rows", &[6, 3, 10]);
    let state = knobs.viewer_state(ui, || (None::<(PickerState, Languages)>, "Rust"));
    let (open, chosen) = &mut *state.lock().unwrap();
    ui.add(
        Text::caption("Type a few letters, then use the arrow keys and Enter to choose.")
            .muted()
            .wrap(),
    );
    let button = ui.add(
        Button::new("Choose language")
            .icon(BuiltinIcon::Search)
            .primary(),
    );
    if button.clicked() {
        *open = Some((PickerState::default(), Languages::default()));
    }
    if let Some((state, rows)) = open {
        let width = ui
            .available_width()
            .min(22.0 * egui::TextStyle::Body.resolve(ui.style()).size);
        let at = button.rect.left_bottom() + egui::vec2(width * 0.5, Space::Xs.px(ui));
        let picker = Picker::new(ui.make_persistent_id("languages"), at, width)
            .hint("Filter languages")
            .max_rows(max_rows);
        match picker.show(ui, context, state, rows) {
            Some(PickerEvent::Chosen(row)) => {
                *chosen = rows.0[row].0;
                *open = None;
            }
            Some(PickerEvent::ClickedOutside | PickerEvent::Escaped) => *open = None,
            _ => {}
        }
        if open.is_none() {
            ui.ctx().request_repaint();
        }
    }
    ui.add(Text::new(format!("Chosen: {chosen}")));
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::Entity;

    fn with_context(draw: impl FnOnce(&egui::Context, &UiContext<'_>)) {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions());
        let context = UiContext {
            view: Entity::PLACEHOLDER,
            surface: Entity::PLACEHOLDER,
            theme: &crate::Theme::dark(),
            metrics: &crate::Metrics::default(),
            motion: Default::default(),
            icons: &Default::default(),
        };
        context.theme.apply(context.metrics, &ctx);
        draw(&ctx, &context);
    }

    #[test]
    fn picker_filters_and_chooses_a_language() {
        with_context(|ctx, context| {
            ctx.enable_accesskit();
            let mut knobs = Knobs::default();
            let mut pass = |events| {
                let input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    knobs.begin();
                    Viewer::Picker.draw(ui, context, &mut knobs);
                });
                output.textures_delta.clear();
                output.platform_output.accesskit_update.unwrap().nodes
            };
            let nodes = pass(vec![]);
            let button = nodes
                .iter()
                .find(|(_, node)| node.label() == Some("Choose language"))
                .unwrap();
            let bounds = button.1.bounds().unwrap();
            let pos = egui::pos2(
                (bounds.x0 + bounds.x1) as f32 / 2.0,
                (bounds.y0 + bounds.y1) as f32 / 2.0,
            );
            pass(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                pass(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }]);
            }
            let nodes = pass(vec![egui::Event::Text("type".into())]);
            assert!(
                nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some("Filter languages")
                        && node.value() == Some("type"))
            );
            assert!(
                nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some("TypeScript"))
            );
            pass(vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }]);
            let nodes = pass(vec![]);
            assert!(
                nodes
                    .iter()
                    .any(|(_, node)| node.value() == Some("Chosen: TypeScript"))
            );
        });
    }

    #[test]
    fn viewers_render_in_a_scrolling_gallery() {
        with_context(|ctx, context| {
            for &viewer in Viewer::ALL {
                let mut knobs = Knobs::default();
                for pass in 0..2 {
                    let mut output = ctx.run_ui(Default::default(), |ui| {
                        knobs.begin();
                        ui.push_id(viewer.name(), |ui| {
                            let area = egui::ScrollArea::both()
                                .show(ui, |ui| viewer.draw(ui, context, &mut knobs));
                            let size = area.content_size;
                            assert!(
                                size.x > 0.0 && size.y > 0.0 && size.max_elem() < 1000.0,
                                "{}: {size:?}",
                                viewer.name()
                            );
                        });
                    });
                    output.textures_delta.clear();
                    if pass == 1 && matches!(viewer, Viewer::Floating) {
                        let accent = theme::color(context.theme.palette.accent);
                        let mut shapes = output.shapes.iter().map(|paint| &paint.shape);
                        let swatch = shapes
                            .find_map(|shape| match shape {
                                egui::Shape::Rect(fill) if fill.fill == accent => Some(fill.rect),
                                _ => None,
                            })
                            .expect("accent swatch");
                        assert!(
                            shapes.any(|shape| matches!(shape, egui::Shape::Text(text)
                        if swatch.contains(text.pos) && text.galley.job.text.contains(" / "))),
                            "floating counter must be painted over the swatch"
                        );
                    }
                    assert!(
                        !ctx.tessellate(output.shapes, output.pixels_per_point)
                            .is_empty(),
                        "{}",
                        viewer.name()
                    );
                }
            }
        });
    }
}
