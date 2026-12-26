use super::{Knobs, section, stateful};
use crate::{BuiltinIcon, ComboBox, Theme, prelude::*, theme, widgets::to_hex};

pub(super) fn overview(ui: &mut Ui, knobs: &mut Knobs) {
    const TASKS: [&str; 4] = [
        "Gather references",
        "Draft outline",
        "Review changes",
        "Publish notes",
    ];
    let title = knobs.text("Project name", "Field notes");
    let show_notes = knobs.toggle("Include notes", true);
    let disabled = knobs.toggle("Read only", false);
    ui.add(Text::new("Choose a story on the left. Try its controls on the right, or interact directly with the preview.").wrap().muted());
    let initial = || ([true, true, false, false], "Markdown", String::new());
    stateful(ui, "overview", initial, |ui, (items, format, notes)| {
        Card::new().fill_width().show(ui, |ui| {
            Column::new().gap(Space::Md).show(ui, |ui| {
                Row::new().wrap().show(ui, |ui| {
                    ui.add(Text::title(&title).truncate());
                    let done = items.iter().all(|checked| *checked);
                    let (status, tone) = if done {
                        ("Ready", Tone::Success)
                    } else {
                        ("In progress", Tone::Accent)
                    };
                    ui.add(Badge::new(status).dot().tone(tone));
                });
                ui.add_enabled_ui(!disabled, |ui| {
                    for (checked, task) in items.iter_mut().zip(TASKS) {
                        ui.add(Checkbox::new(checked, task));
                    }
                });
                let completed = items.iter().filter(|checked| **checked).count();
                ui.add(
                    ProgressBar::new(completed as f32 / items.len() as f32)
                        .label("Checklist progress")
                        .show_percentage(),
                );
                if show_notes {
                    ui.add_enabled(
                        !disabled,
                        TextArea::new(notes)
                            .label("Project notes")
                            .hint("Add a note…")
                            .rows(2)
                            .fill_width(),
                    );
                }
                ui.add(Separator::new().space(Space::Xs));
                Row::new().wrap().show(ui, |ui| {
                    ui.add(Select::new(format, &["Markdown", "Plain text"]));
                    if ui.add(Button::new("Copy checklist").primary()).clicked() {
                        let mut text = if *format == "Markdown" {
                            format!("# {title}\n")
                        } else {
                            format!("{title}\n")
                        };
                        for (checked, task) in items.iter().zip(TASKS) {
                            let mark = if *checked { "x" } else { " " };
                            let prefix = if *format == "Markdown" { "- " } else { "" };
                            text.push_str(&format!("{prefix}[{mark}] {task}\n"));
                        }
                        if show_notes && !notes.is_empty() {
                            text.push_str(&format!("\n{notes}"));
                        }
                        ui.ctx().copy_text(text);
                    }
                    if ui
                        .add_enabled(!disabled, Button::new("Complete all").ghost())
                        .clicked()
                    {
                        items.fill(true);
                    }
                });
            });
        });
    });
}

pub(super) fn icons(ui: &mut Ui, knobs: &mut Knobs) {
    let named = knobs.toggle("Show names", false);
    stateful(
        ui,
        "icons",
        || (String::new(), BuiltinIcon::Moon),
        |ui, (filter, selected)| {
            ui.add(
                TextField::new(filter)
                    .icon(BuiltinIcon::Search)
                    .label("Filter icons")
                    .hint("Filter icons…")
                    .clearable()
                    .fill_width(),
            );
            let query = filter.trim().to_lowercase();
            let matches: Vec<_> = BuiltinIcon::ALL
                .iter()
                .copied()
                .filter(|icon| icon.key().contains(&query))
                .collect();
            Row::new().wrap().show(ui, |ui| {
                let name = format!("BuiltinIcon::{selected:?}");
                ui.add(Text::new(&name).selectable());
                if ui.add(Button::new("Copy name")).clicked() {
                    ui.ctx().copy_text(name);
                }
                ui.add(Badge::new(format!("{} icons", matches.len())));
            });
            if matches.is_empty() {
                ui.add(Text::new("No matching icons").muted());
            }
            Row::new().gap(Space::Xs).wrap().show(ui, |ui| {
                for icon in matches {
                    let button = if named {
                        Button::new(icon.key()).icon(icon)
                    } else {
                        Button::icon_only(icon, icon.key())
                    };
                    if ui
                        .add(button.ghost().selected(icon == *selected))
                        .tip(icon.key())
                        .clicked()
                    {
                        *selected = icon;
                    }
                }
            });
        },
    );
}

pub(super) fn palette(ui: &mut Ui, knobs: &mut Knobs) {
    let theme = Theme::of(ui);
    let palette = &theme.palette;
    let syntax = &palette.syntax;
    let show_hex = knobs.toggle("Show hex", true);
    let colors = [
        ("Window", palette.background),
        ("Panel", palette.panel_background),
        ("Surface", palette.surface),
        ("Elevated", palette.elevated),
        ("Border", palette.border),
        ("Selection", palette.selection),
        ("Text", palette.text),
        ("Muted", palette.muted),
        ("Accent", palette.accent),
        ("Success", palette.success),
        ("Warning", palette.warning),
        ("Error", palette.error),
    ];
    let roles = [
        ("Text", syntax.text),
        ("Comment", syntax.comment),
        ("Keyword", syntax.keyword),
        ("String", syntax.string),
        ("Number", syntax.number),
        ("Function", syntax.function),
        ("Type", syntax.r#type),
        ("Variable", syntax.variable),
        ("Parameter", syntax.parameter),
        ("Property", syntax.property),
        ("Constant", syntax.constant),
        ("Operator", syntax.operator),
        ("Punctuation", syntax.punctuation),
        ("Special", syntax.special),
    ];
    let swatches = |ui: &mut Ui, entries: &[(&str, theme::Rgba)]| {
        let font = Control::font(ui);
        let width = font * 6.2;
        let gap = Space::Sm.px(ui);
        let columns = ((ui.available_width() + gap) / (width + gap))
            .floor()
            .max(1.0) as usize;
        for row in entries.chunks(columns) {
            Row::new().gap(Space::Sm).show(ui, |ui| {
                for &(name, color) in row {
                    Column::new().gap(Space::Xs).show(ui, |ui| {
                        ui.set_width(width);
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), font * 2.0),
                            egui::Sense::click(),
                        );
                        let hex = to_hex(&color);
                        let label = format!("Copy {name} {hex}");
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                ui.is_enabled(),
                                &label,
                            )
                        });
                        let border = if response.hovered() || response.has_focus() {
                            palette.text
                        } else {
                            palette.border
                        };
                        ui.painter().rect(
                            rect,
                            Radius::Md.px(ui),
                            theme::color(color),
                            egui::Stroke::new(1.0, theme::color(border)),
                            egui::StrokeKind::Inside,
                        );
                        if response.tip(label).clicked() {
                            ui.ctx().copy_text(hex.clone());
                        }
                        ui.add(Text::caption(name));
                        if show_hex {
                            ui.add(Text::caption(hex).muted());
                        }
                    });
                }
            });
        }
    };
    section(ui, &theme.name, |ui| swatches(ui, &colors));
    section(ui, "Syntax", |ui| swatches(ui, &roles));
    section(ui, "Terminal", |ui| {
        let names = [
            "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
        ];
        for (index, group) in palette.terminal.chunks(8).enumerate() {
            if index > 0 {
                ui.add(Text::caption("Bright").muted());
            }
            swatches(
                ui,
                &names
                    .into_iter()
                    .zip(group.iter().copied())
                    .collect::<Vec<_>>(),
            );
        }
    });
}

pub(super) fn number_field(ui: &mut Ui, knobs: &mut Knobs) {
    let decimals = knobs.choice("Decimals", &[1, 0, 2, 3]);
    let suffix = knobs.text("Suffix", " pt");
    let disabled = knobs.toggle("Disabled", false);
    stateful(
        ui,
        "number",
        || (15.5_f32, 4_u32),
        |ui, (font, indent)| {
            section(ui, "Type a value between 8 and 72", |ui| {
                ui.add_enabled(
                    !disabled,
                    NumberField::new(font)
                        .label("Font size")
                        .range(8.0..=72.0)
                        .suffix(suffix)
                        .decimals(decimals),
                );
                ui.add_enabled(
                    !disabled,
                    Slider::new(font, 8.0..=72.0)
                        .label("Adjust font size")
                        .step(0.25)
                        .fill_width(),
                );
                ui.add(egui::Label::new(
                    egui::RichText::new("Aa Bb 123").size(*font),
                ));
            });
            section(ui, "Whole numbers", |ui| {
                ui.add_enabled(
                    !disabled,
                    NumberField::new(indent)
                        .label("Indent width")
                        .range(1..=8)
                        .suffix(" spaces"),
                );
                ui.add(Text::new(format!(
                    "fn main() {{\n{}run();\n}}",
                    " ".repeat(*indent as usize)
                )));
            });
        },
    );
}

pub(super) fn menu(ui: &mut Ui, knobs: &mut Knobs) {
    let label = knobs.text("Menu label", "View options");
    let disabled = knobs.toggle("Disabled", false);
    stateful(
        ui,
        "menu",
        || ("List", true, "Name"),
        |ui, (mode, hidden, sort)| {
            ui.add_enabled_ui(!disabled, |ui| {
                MenuButton::new(Button::new(label).dropdown())
                    .min_width(Control::font(ui) * 13.0)
                    .show(ui, |ui| {
                        for choice in ["List", "Grid"] {
                            if ui
                                .add(MenuItem::new(choice).checked(*mode == choice))
                                .clicked()
                            {
                                *mode = choice;
                            }
                        }
                        ui.add(Separator::new());
                        Submenu::new("Sort by").show(ui, |ui| {
                            for choice in ["Name", "Date", "Size"] {
                                if ui
                                    .add(MenuItem::new(choice).checked(*sort == choice))
                                    .clicked()
                                {
                                    *sort = choice;
                                }
                            }
                        });
                        if ui
                            .add(MenuItem::new("Include hidden files").checked(*hidden))
                            .clicked()
                        {
                            *hidden = !*hidden;
                        }
                    });
            });
            Row::new().wrap().show(ui, |ui| {
                ui.add(Badge::new(*mode).tone(Tone::Accent));
                ui.add(Text::new(format!("Sorted by {sort}")));
                if *hidden {
                    ui.add(Badge::new("Hidden files included"));
                }
            });
            section(ui, "ComboBox with custom popup contents", |ui| {
                ComboBox::from_id_salt("view")
                    .selected_text(*mode)
                    .popup_style(theme::menu_style.into())
                    .show_ui(ui, |ui| {
                        for choice in ["List", "Grid"] {
                            if ui
                                .add(MenuItem::new(choice).checked(*mode == choice))
                                .clicked()
                            {
                                *mode = choice;
                            }
                        }
                    });
            });
        },
    );
}

pub(super) fn links(ui: &mut Ui, knobs: &mut Knobs) {
    let role = knobs.choice(
        "Role",
        &[TextRole::Body, TextRole::Caption, TextRole::Title],
    );
    let tip = knobs.text("Tooltip", "Open the egui website in your browser");
    section(ui, "Link with a plain tooltip", |ui| {
        ui.add(Link::new("egui website", "https://www.egui.rs").role(role))
            .tip(tip);
    });
    section(ui, "Hover for a custom tooltip", |ui| {
        ui.add(Badge::new("Build status").tone(Tone::Success).dot())
            .tip_ui(|ui| {
                ui.add(Text::title("All checks passed"));
                ui.add(Text::caption("12 tests in 1.3 seconds").muted());
                ui.add(
                    ProgressBar::new(1.0)
                        .width(180.0)
                        .tone(Tone::Success)
                        .label("Tests passed"),
                );
            });
    });
}

pub(super) fn badge(ui: &mut Ui, knobs: &mut Knobs) {
    let label = knobs.text("Label", "Connected");
    let tone = knobs.choice(
        "Tone",
        &[
            Tone::Success,
            Tone::Neutral,
            Tone::Accent,
            Tone::Warning,
            Tone::Error,
        ],
    );
    let dot = knobs.toggle("Status dot", true);
    section(ui, "Live badge", |ui| {
        let badge = Badge::new(label).tone(tone);
        ui.add(if dot { badge.dot() } else { badge });
    });
    section(ui, "Status and counts", |ui| {
        Row::new().wrap().show(ui, |ui| {
            for (name, tone) in ["Draft", "Running", "Passed", "Paused", "Failed"]
                .into_iter()
                .zip(Tone::ALL)
            {
                ui.add(Badge::new(name).tone(tone).dot());
            }
        });
        Row::new().wrap().show(ui, |ui| {
            ui.add(Text::new("Changes"));
            ui.add(Badge::new("8").tone(tone));
        });
    });
}

pub(super) fn progress(ui: &mut Ui, knobs: &mut Knobs) {
    let tone = knobs.choice(
        "Tone",
        &[
            Tone::Accent,
            Tone::Success,
            Tone::Warning,
            Tone::Error,
            Tone::Neutral,
        ],
    );
    let show = knobs.toggle("Percentage", true);
    stateful(
        ui,
        "progress",
        || 65_u32,
        |ui, percent| {
            section(ui, "Drag or type a percentage", |ui| {
                Row::new().wrap().show(ui, |ui| {
                    ui.add(Slider::new(percent, 0..=100).label("Completion"));
                    ui.add(
                        NumberField::new(percent)
                            .label("Percent")
                            .range(0..=100)
                            .suffix("%"),
                    );
                });
                let bar = ProgressBar::new(*percent as f32 / 100.0)
                    .label("Import progress")
                    .tone(tone);
                ui.add(if show { bar.show_percentage() } else { bar });
            });
            section(ui, "Fixed width", |ui| {
                for (name, fraction, tone) in [
                    ("Queued", 0.0, Tone::Neutral),
                    ("Paused", 0.42, Tone::Warning),
                    ("Complete", 1.0, Tone::Success),
                ] {
                    Row::new().wrap().show(ui, |ui| {
                        ui.add(
                            ProgressBar::new(fraction)
                                .label(name)
                                .width(220.0)
                                .tone(tone)
                                .show_percentage(),
                        );
                        ui.add(Text::new(name));
                    });
                }
            });
        },
    );
}
