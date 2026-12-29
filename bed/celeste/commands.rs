//! Slash commands in the Celeste composer: the `/` menu's catalog, filtering
//! as the user types, direct Enter submission, and the inline menu drawn
//! above the composer input.

use bedtime::ui::{Card, Control, Radius, Space, Text, Theme, egui, theme};
use bevy::prelude::Entity;

/// A Celeste composer slash command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlashCommand {
    Model,
    Worker,
    Compact,
    Status,
    Workers,
    AutoApprove,
    Fork,
    New,
    Reconnect,
}

/// One entry in the composer's slash-command catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlashEntry {
    pub command: SlashCommand,
    /// The command as typed after `/` (without the leading slash).
    pub name: &'static str,
    pub description: &'static str,
}

/// Every slash command, in the order the menu shows them.
pub const COMMANDS: &[SlashEntry] = &[
    SlashEntry {
        command: SlashCommand::Model,
        name: "model",
        description: "Choose main model and reasoning level",
    },
    SlashEntry {
        command: SlashCommand::Worker,
        name: "worker",
        description: "Choose worker model or turn delegation off",
    },
    SlashEntry {
        command: SlashCommand::Compact,
        name: "compact",
        description: "Summarize earlier work into a checkpoint",
    },
    SlashEntry {
        command: SlashCommand::Status,
        name: "status",
        description: "Request session status report",
    },
    SlashEntry {
        command: SlashCommand::Workers,
        name: "workers",
        description: "Show active workers",
    },
    SlashEntry {
        command: SlashCommand::AutoApprove,
        name: "auto",
        description: "Toggle Ask / Auto-review for this thread",
    },
    SlashEntry {
        command: SlashCommand::Fork,
        name: "fork",
        description: "Fork this thread into a new branch",
    },
    SlashEntry {
        command: SlashCommand::New,
        name: "new",
        description: "Start a new chat session",
    },
    SlashEntry {
        command: SlashCommand::Reconnect,
        name: "reconnect",
        description: "Reconnect to the Celeste server",
    },
];

/// The slash-command query while the user is typing a command token.
///
/// Returns the text after `/` only while `input` is a single line beginning
/// with `/` and has no whitespace yet. Once the user types a space (or a
/// newline), the popup closes and the text is ordinary input.
pub fn active_query(input: &str) -> Option<&str> {
    let query = input.strip_prefix('/')?;
    if input.contains('\n') || query.contains(char::is_whitespace) {
        return None;
    }
    Some(query)
}

/// Commands matching `query` case-insensitively by name or description,
/// with name-prefix matches first.
pub fn filter(query: &str) -> Vec<&'static SlashEntry> {
    if query.is_empty() {
        return COMMANDS.iter().collect();
    }
    let needle = query.to_lowercase();
    let mut prefix = Vec::new();
    let mut rest = Vec::new();
    for entry in COMMANDS {
        let name = entry.name.to_lowercase();
        if name.starts_with(needle.as_str()) {
            prefix.push(entry);
        } else if name.contains(needle.as_str())
            || entry.description.to_lowercase().contains(needle.as_str())
        {
            rest.push(entry);
        }
    }
    prefix.extend(rest);
    prefix
}

/// Match a typed slash command at the start of `input` for direct Enter
/// submission, returning the command and any argument text after it.
///
/// For example, `/compact keep the diff` returns
/// `Some((SlashCommand::Compact, "keep the diff"))`, while plain prose or an
/// unknown command returns `None`.
pub fn match_exact(input: &str) -> Option<(SlashCommand, &str)> {
    let trimmed = input.trim_start();
    let (token, rest) = trimmed
        .split_once(char::is_whitespace)
        .unwrap_or((trimmed, ""));
    let name = token.strip_prefix('/')?;
    COMMANDS
        .iter()
        .find(|entry| entry.name.eq_ignore_ascii_case(name))
        .map(|entry| (entry.command, rest.trim()))
}

/// Draw the inline slash-command menu above the composer input.
///
/// `selected` is the keyboard-highlighted row; it is clamped to the filtered
/// matches. Clicking a row returns its command.
pub fn draw_slash_menu(
    ui: &mut egui::Ui,
    panel: Entity,
    query: &str,
    selected: &mut usize,
) -> Option<SlashCommand> {
    let matches = filter(query);
    if matches.is_empty() {
        return None;
    }
    *selected = (*selected).min(matches.len() - 1);

    let theme = Theme::of(ui);
    let palette = &theme.palette;
    let text_color = theme::color(palette.text);
    let accent_color = theme::color(palette.accent);
    let selected_fill = theme::color(theme::mix(palette.surface, palette.accent, 0.16));
    let hover_fill = theme::color(theme::mix(palette.surface, palette.text, 0.06));
    let mut clicked = None;

    ui.push_id((panel, "celeste-slash-menu"), |ui| {
        Card::new().fill_width().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = Space::Xs.px(ui);
            let enabled = ui.is_enabled();
            let row_height = Control::height(ui) + Space::Xs.px(ui);
            let row_inset = Space::Sm.px(ui);
            let corner_radius = Radius::Sm.px(ui);
            for (index, entry) in matches.iter().enumerate() {
                let is_selected = index == *selected;
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), row_height),
                    egui::Sense::click(),
                );
                let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        enabled,
                        is_selected,
                        format!("/{} — {}", entry.name, entry.description),
                    )
                });

                if is_selected {
                    ui.painter().rect_filled(rect, corner_radius, selected_fill);
                    let rail = egui::Rect::from_min_max(
                        egui::pos2(rect.left(), rect.top() + 3.0),
                        egui::pos2(rect.left() + 2.0, rect.bottom() - 3.0),
                    );
                    ui.painter().rect_filled(rail, 1.0, accent_color);
                } else if response.hovered() {
                    ui.painter().rect_filled(rect, corner_radius, hover_fill);
                }

                let inner = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + row_inset, rect.top()),
                    egui::pos2(rect.right() - row_inset, rect.bottom()),
                );
                let mut row_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("celeste-slash-row", index))
                        .max_rect(inner)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                row_ui.spacing_mut().item_spacing.x = Space::Sm.px(&row_ui);
                row_ui.add(
                    Text::new(format!("/{}", entry.name))
                        .strong()
                        .color(if is_selected {
                            accent_color
                        } else {
                            text_color
                        }),
                );
                row_ui.add(Text::small(entry.description).muted().truncate());

                if response.clicked() {
                    clicked = Some(entry.command);
                }
            }
        });
    });
    ui.add_space(Space::Xs.px(ui));
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(entries: &[&SlashEntry]) -> Vec<&'static str> {
        entries.iter().map(|entry| entry.name).collect()
    }

    #[test]
    fn catalog_has_the_expected_commands() {
        assert_eq!(
            names(&COMMANDS.iter().collect::<Vec<_>>()),
            vec![
                "model",
                "worker",
                "compact",
                "status",
                "workers",
                "auto",
                "fork",
                "new",
                "reconnect",
            ]
        );
        for entry in COMMANDS {
            assert!(
                !entry.name.starts_with('/'),
                "{} should omit the slash",
                entry.name
            );
            assert!(!entry.name.is_empty());
            assert!(!entry.description.is_empty());
        }
        assert_eq!(
            COMMANDS
                .iter()
                .find(|entry| entry.name == "auto")
                .map(|entry| entry.command),
            Some(SlashCommand::AutoApprove)
        );
    }

    #[test]
    fn active_query_tracks_only_the_command_token() {
        assert_eq!(active_query("/"), Some(""));
        assert_eq!(active_query("/mo"), Some("mo"));
        assert_eq!(active_query("/model"), Some("model"));
        assert_eq!(active_query("/MoDeL"), Some("MoDeL"));

        assert_eq!(active_query(""), None);
        assert_eq!(active_query("model"), None);
        assert_eq!(active_query(" /model"), None);
        assert_eq!(active_query("hello /model"), None);
        assert_eq!(active_query("/compact keep errors"), None);
        assert_eq!(active_query("/compact "), None);
        assert_eq!(active_query("/model\tfoo"), None);
        assert_eq!(active_query("/\t"), None);
        assert_eq!(active_query("/model\n"), None);
        assert_eq!(active_query("/model\nfoo"), None);
    }

    #[test]
    fn filter_empty_query_returns_every_command_in_order() {
        let matches = filter("");
        assert_eq!(matches.len(), COMMANDS.len());
        assert_eq!(matches, COMMANDS.iter().collect::<Vec<_>>());
    }

    #[test]
    fn filter_matches_name_prefixes_case_insensitively() {
        assert_eq!(names(&filter("mod")), vec!["model", "worker"]);
        assert_eq!(names(&filter("MODEL")), vec!["model", "worker"]);
        assert_eq!(names(&filter("WoRkEr")), vec!["worker", "workers"]);
        assert_eq!(names(&filter("auto")), vec!["auto"]);
        assert_eq!(names(&filter("RECONNECT")), vec!["reconnect"]);
    }

    #[test]
    fn filter_prioritizes_name_prefixes_over_other_matches() {
        // "work" prefixes worker/workers; compact only matches in its
        // description ("earlier work"), so it follows them.
        assert_eq!(names(&filter("work")), vec!["worker", "workers", "compact"]);
        // "re" prefixes reconnect; model/status/fork only match in their
        // descriptions, so reconnect comes first despite being last in COMMANDS.
        assert_eq!(
            names(&filter("re")),
            vec!["reconnect", "model", "status", "auto", "fork"]
        );
    }

    #[test]
    fn filter_matches_name_and_description_substrings() {
        assert_eq!(names(&filter("ompact")), vec!["compact"]);
        assert_eq!(names(&filter("onnect")), vec!["reconnect"]);
        assert_eq!(names(&filter("orker")), vec!["worker", "workers"]);
        assert_eq!(names(&filter("checkpoint")), vec!["compact"]);
        assert_eq!(names(&filter("active")), vec!["workers"]);
        assert_eq!(names(&filter("session")), vec!["status", "new"]);
        assert_eq!(names(&filter("CHECKPOINT")), vec!["compact"]);
    }

    #[test]
    fn filter_does_not_duplicate_entries_matching_both_fields() {
        let matches = filter("worker");
        assert_eq!(names(&matches), vec!["worker", "workers"]);
        let matches = filter("model");
        assert_eq!(names(&matches), vec!["model", "worker"]);
    }

    #[test]
    fn filter_returns_empty_when_nothing_matches() {
        assert!(filter("zzz").is_empty());
        assert!(filter("not-a-command").is_empty());
    }

    #[test]
    fn match_exact_matches_every_bare_command() {
        for entry in COMMANDS {
            let input = format!("/{}", entry.name);
            assert_eq!(
                match_exact(&input),
                Some((entry.command, "")),
                "bare command {input}"
            );
        }
    }

    #[test]
    fn match_exact_returns_trimmed_arguments() {
        assert_eq!(
            match_exact("/compact keep the diff"),
            Some((SlashCommand::Compact, "keep the diff"))
        );
        assert_eq!(
            match_exact("/compact   keep the diff  "),
            Some((SlashCommand::Compact, "keep the diff"))
        );
        assert_eq!(
            match_exact("/compact\tkeep"),
            Some((SlashCommand::Compact, "keep"))
        );
        assert_eq!(
            match_exact("/compact\nkeep\nlines"),
            Some((SlashCommand::Compact, "keep\nlines"))
        );
        assert_eq!(
            match_exact("/worker off"),
            Some((SlashCommand::Worker, "off"))
        );
    }

    #[test]
    fn match_exact_is_case_insensitive_and_tolerates_outer_whitespace() {
        assert_eq!(match_exact("/MODEL"), Some((SlashCommand::Model, "")));
        assert_eq!(match_exact("/Auto"), Some((SlashCommand::AutoApprove, "")));
        assert_eq!(match_exact("  /model  "), Some((SlashCommand::Model, "")));
        assert_eq!(
            match_exact("/COMPACT Keep The Diff"),
            Some((SlashCommand::Compact, "Keep The Diff"))
        );
        assert_eq!(match_exact("/model\n"), Some((SlashCommand::Model, "")));
    }

    #[test]
    fn match_exact_rejects_non_commands_and_unknown_names() {
        assert_eq!(match_exact(""), None);
        assert_eq!(match_exact("   "), None);
        assert_eq!(match_exact("model"), None);
        assert_eq!(match_exact("hello /model"), None);
        assert_eq!(match_exact("/"), None);
        assert_eq!(match_exact("/ model"), None);
        assert_eq!(match_exact("/mod"), None);
        assert_eq!(match_exact("/models"), None);
        assert_eq!(match_exact("/unknown keep going"), None);
        assert_eq!(match_exact("//model"), None);
        assert_eq!(match_exact("/model/"), None);
    }

    #[test]
    fn draw_slash_menu_clamps_selection_and_skips_empty_matches() {
        let ctx = egui::Context::default();
        ctx.set_fonts(bedtime::ui::fonts::definitions());

        let mut selected = 99;
        assert_eq!(draw_menu(&ctx, "not-a-command", &mut selected), None);
        assert_eq!(selected, 99, "empty matches leave the selection alone");

        assert_eq!(draw_menu(&ctx, "worker", &mut selected), None);
        assert_eq!(selected, 1, "selection clamps to the last match");

        selected = 0;
        assert_eq!(draw_menu(&ctx, "worker", &mut selected), None);
        assert_eq!(selected, 0, "in-range selection is preserved");

        selected = 4;
        assert_eq!(draw_menu(&ctx, "fork", &mut selected), None);
        assert_eq!(selected, 0, "single match clamps to zero");
    }

    fn draw_menu(ctx: &egui::Context, query: &str, selected: &mut usize) -> Option<SlashCommand> {
        let mut chosen = None;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(360.0);
            chosen = draw_slash_menu(ui, Entity::PLACEHOLDER, query, selected);
        });
        output.textures_delta.clear();
        chosen
    }
}
