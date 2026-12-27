//! Choosing a model (and reasoning) or a worker model: what Celeste calls
//! `/model` and `/worker`, as a searchable modal instead of slash commands.
//!
//! Choices come from the server: configured providers, their agent models,
//! and the user's favourites and current selection. Nothing here talks to the
//! server; the panel sends the chosen [`ModelConfig`] (or favourite change) as
//! an intent.
use bedtime::ui::{
    BuiltinIcon, Button, Control, MenuItem, Row, Space, Spinner, Text, TextField, Tip as _, Tone,
    UiContext, egui, theme,
};
use bevy::prelude::Entity;
use celeste_client::{ModelConfig, ProviderInfo};
use celeste_core::Reasoning;
use std::collections::HashSet;

use crate::celeste::worker::Catalog;

/// One selectable model and the reasoning levels it allows.
pub struct ModelEntry {
    pub config: ModelConfig,
    pub favourite: bool,
    pub levels: Vec<Option<Reasoning>>,
    pub hint: String,
    pub current: bool,
    pub budget: bool,
}

impl ModelEntry {
    /// Step through the allowed reasoning levels, wrapping around.
    pub fn cycle(&mut self, direction: isize) {
        if self.levels.is_empty() {
            return;
        }
        let current = self
            .levels
            .iter()
            .position(|level| *level == self.config.reasoning)
            .unwrap_or(0);
        let next = (current as isize + direction).rem_euclid(self.levels.len() as isize) as usize;
        self.config.reasoning = self.levels[next];
    }
}

/// A token budget being typed for an entry that accepts one.
pub struct BudgetPrompt {
    pub entry: usize,
    pub text: String,
    pub error: Option<String>,
}

/// The modal's state, kept by the chat panel while it is open.
pub struct ModelPicker {
    pub worker: bool,
    pub query: String,
    pub entries: Vec<ModelEntry>,
    pub version: u64,
    pub focus_search: bool,
    selected: usize,
    pub budget: Option<BudgetPrompt>,
}

impl ModelPicker {
    pub fn new(
        worker: bool,
        current: Option<&ModelConfig>,
        providers: &[ProviderInfo],
        favourites: &[ModelConfig],
        version: u64,
    ) -> Self {
        Self {
            worker,
            query: String::new(),
            entries: entries(worker, current, providers, favourites),
            version,
            focus_search: true,
            selected: 0,
            budget: None,
        }
    }

    /// Rebuild the choices when the server's catalog or preferences changed.
    pub fn sync(
        &mut self,
        current: Option<&ModelConfig>,
        providers: &[ProviderInfo],
        favourites: &[ModelConfig],
        version: u64,
    ) {
        if self.version == version {
            return;
        }
        self.version = version;
        self.entries = entries(self.worker, current, providers, favourites);
        self.budget = None;
    }

    /// Indices of entries that fit what's typed, in their original order.
    pub fn filtered(&self) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                if words.is_empty() {
                    return true;
                }
                let full =
                    format!("{}:{}", entry.config.provider, entry.config.model).to_lowercase();
                words.iter().all(|word| full.contains(word))
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// A `provider:model` typed into the search field, when it isn't already
    /// one of the listed models.
    pub fn manual(&self) -> Option<ModelConfig> {
        let config = parse_model(&self.query)?;
        let listed = self
            .entries
            .iter()
            .any(|entry| entry.config.same_model(&config));
        (!listed).then_some(config)
    }
}

/// Build the picker's entries: favourites, the current choice, then the
/// catalog, each model once.
pub fn entries(
    _worker: bool,
    current: Option<&ModelConfig>,
    providers: &[ProviderInfo],
    favourites: &[ModelConfig],
) -> Vec<ModelEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let catalog = providers.iter().flat_map(|provider| {
        provider.models.iter().map(move |model| ModelConfig {
            provider: provider.id.clone(),
            model: model.clone(),
            reasoning: None,
        })
    });
    for mut config in favourites
        .iter()
        .cloned()
        .chain(current.cloned())
        .chain(catalog)
    {
        let key = (config.provider.clone(), config.model.clone());
        if !seen.insert(key.clone()) {
            continue;
        }
        let saved = favourites.iter().find(|f| f.same_model(&config));
        let details = providers
            .iter()
            .find(|provider| provider.id == config.provider)
            .and_then(|provider| provider.details.get(&config.model));
        let allows = |level: Reasoning| details.is_none_or(|details| details.allows(level));
        let is_current = current.is_some_and(|active| active.same_model(&config));
        if is_current {
            config.reasoning = current.and_then(|active| active.reasoning);
        } else {
            config.reasoning = config.reasoning.filter(|level| allows(*level));
        }
        let mut levels = vec![None];
        for level in [
            Reasoning::Off,
            Reasoning::Low,
            Reasoning::Medium,
            Reasoning::High,
            Reasoning::Max,
        ] {
            if allows(level) {
                levels.push(Some(level));
            }
        }
        if matches!(config.reasoning, Some(Reasoning::Budget(_))) {
            levels.push(config.reasoning);
        }
        let hint = details.map_or_else(
            || config.provider.clone(),
            |details| format!("{} · {}", config.provider, details.hint()),
        );
        entries.push(ModelEntry {
            config,
            favourite: saved.is_some(),
            levels,
            hint,
            current: is_current,
            budget: allows(Reasoning::Budget(1)),
        });
    }
    entries
}

/// `provider:model` typed by hand.
pub fn parse_model(text: &str) -> Option<ModelConfig> {
    let text = text.trim();
    let (provider, model) = text.split_once(':')?;
    if provider.is_empty()
        || model.is_empty()
        || text.contains(char::is_whitespace)
        || text.contains(char::is_control)
        || model.starts_with([':', '/'])
    {
        return None;
    }
    Some(ModelConfig {
        provider: provider.to_owned(),
        model: model.to_owned(),
        reasoning: None,
    })
}

pub fn short_name(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

pub fn reasoning_label(reasoning: Option<Reasoning>) -> String {
    reasoning.map_or_else(|| "default".to_owned(), |level| level.to_string())
}

/// `provider model reasoning`, as the chat header shows the current choice.
pub fn label(config: &ModelConfig) -> String {
    format!(
        "{} {} {}",
        config.provider,
        short_name(&config.model),
        reasoning_label(config.reasoning)
    )
}

/// The context usage, as a percentage of the model's window when known, or
/// the raw token total.
pub fn context_label(context: &crate::celeste::state::Context, window: Option<u32>) -> String {
    use crate::celeste::state::Context;
    let (used, prefix) = match context {
        Context::Unknown => return String::new(),
        Context::Compacted(None) => return "context compacted".into(),
        Context::Compacted(Some(used)) => (u64::from(*used), "~"),
        Context::Reported(usage) => (
            u64::from(usage.input_tokens) + u64::from(usage.output_tokens),
            "",
        ),
    };
    if let Some(limit) = window.filter(|&limit| limit > 0) {
        let ratio = (used as f64 / f64::from(limit)).clamp(0.0, 1.0);
        format!("{prefix}{:.0}% context", ratio * 100.0)
    } else {
        format!("{prefix}{used} tokens")
    }
}

/// What the picker asks for when the user clicks something.
pub enum PickerOutcome {
    /// A model (or `None` to disable workers, for the worker picker).
    Chosen(Option<ModelConfig>),
    Favourite {
        config: ModelConfig,
        favourite: bool,
    },
    Cancelled,
}

/// What the picker needs from the panel and server.
pub struct PickerView<'a> {
    pub panel: Entity,
    pub catalog: Option<&'a Catalog>,
    pub catalog_version: u64,
    pub current: Option<ModelConfig>,
}

/// Draw the picker as a modal over the panel.
pub fn draw(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    picker: &mut ModelPicker,
    view: PickerView<'_>,
) -> Option<PickerOutcome> {
    if let Some(catalog) = view.catalog {
        picker.sync(
            view.current.as_ref(),
            &catalog.providers,
            &catalog.preferences.favourites,
            view.catalog_version,
        );
    }
    let ctx = ui.ctx().clone();
    let frame = theme::dialog_frame(&ctx.global_style());
    let title = if picker.worker {
        "Worker model"
    } else {
        "Model"
    };
    let panel = view.panel;
    let mut outcome = None;
    let response = egui::Modal::new(egui::Id::new((panel, "celeste-model-picker")))
        .frame(frame)
        .show(&ctx, |ui| {
            let viewport = ctx.content_rect().size();
            ui.set_width((viewport.x - 52.0).clamp(160.0, 580.0));
            ui.horizontal(|ui| {
                ui.add(Text::heading(title));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(Button::icon_only(BuiltinIcon::Close, "Close picker").ghost())
                        .clicked()
                    {
                        outcome = Some(PickerOutcome::Cancelled);
                    }
                    if picker.worker && ui.add(Button::new("Disable workers").ghost()).clicked() {
                        outcome = Some(PickerOutcome::Chosen(None));
                    }
                });
            });
            ui.add_space(Space::Xs.px(ui));
            let search_id = egui::Id::new((panel, "celeste-model-search"));
            let opening = picker.focus_search && !ui.is_sizing_pass();
            let mut step = 0isize;
            let mut cycle = 0;
            let mut choose = false;
            if ui.memory(|m| m.has_focus(search_id)) && picker.budget.is_none() {
                ui.input_mut(|i| {
                    use egui::{Key, Modifiers};
                    step = i.consume_key(Modifiers::NONE, Key::ArrowDown) as isize
                        - i.consume_key(Modifiers::NONE, Key::ArrowUp) as isize;
                    cycle = i.consume_key(Modifiers::ALT, Key::ArrowRight) as isize
                        - i.consume_key(Modifiers::ALT, Key::ArrowLeft) as isize;
                    choose = i.consume_key(Modifiers::NONE, Key::Enter);
                });
            }
            let search = ui.add(
                TextField::new(&mut picker.query)
                    .id(search_id)
                    .hint("Search models or enter provider:model")
                    .icon(BuiltinIcon::Search)
                    .fill_width(),
            );
            if opening {
                search.request_focus();
                picker.focus_search = false;
            }
            ui.add_space(Space::Xs.px(ui));
            if view.catalog.is_none() {
                Row::new().show(ui, |ui| {
                    ui.add(Spinner::new());
                    ui.add(Text::caption("Loading models…").muted());
                });
                return;
            }
            let shown = picker.filtered();
            let manual = picker.manual();
            let count = shown.len() + usize::from(manual.is_some());
            if opening || search.changed() {
                picker.selected = if picker.query.is_empty() {
                    shown
                        .iter()
                        .position(|&index| picker.entries[index].current)
                        .unwrap_or(0)
                } else {
                    0
                };
            }
            picker.selected =
                (picker.selected.saturating_add_signed(step)).min(count.saturating_sub(1));
            let row_height = Control::height(ui) * 2.0;
            let row_gap = 2.0;
            let available_height = (viewport.y
                - if picker.budget.is_some() {
                    245.0
                } else {
                    170.0
                })
            .max(row_height);
            let rows = ((available_height + row_gap) / (row_height + row_gap))
                .floor()
                .min(8.0);
            let max_height = rows * (row_height + row_gap) - row_gap;
            egui::ScrollArea::vertical()
                .id_salt((panel, "celeste-model-list"))
                .max_height(max_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = row_gap;
                    if count == 0 {
                        ui.add(Text::caption("No matching models.").muted());
                    }
                    for (position, index) in shown.into_iter().enumerate() {
                        let entry = &mut picker.entries[index];
                        let selected = picker.selected == position;
                        if selected && cycle != 0 {
                            entry.cycle(cycle);
                        }
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), row_height),
                            egui::Sense::hover(),
                        );
                        if selected && (opening || step != 0 || search.changed()) {
                            ui.scroll_to_rect(rect, None);
                        }
                        if selected && choose {
                            outcome = Some(PickerOutcome::Chosen(Some(entry.config.clone())));
                        }
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        let id = ui.id().with(("model", index));
                        let palette = &context.theme.palette;
                        let accent = theme::color(palette.accent);
                        let split =
                            rect.right() - (Control::font(ui) * 11.0).min(rect.width() * 0.48);
                        let mut left = rect;
                        left.max.x = split;
                        let row = ui
                            .interact(left, id, egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if row.clicked() {
                            outcome = Some(PickerOutcome::Chosen(Some(entry.config.clone())));
                        }
                        (&row).tip(format!(
                            "{}:{}\n{}",
                            entry.config.provider, entry.config.model, entry.hint
                        ));
                        if selected || row.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                context.metrics.rounding,
                                accent.gamma_multiply(if row.hovered() { 0.14 } else { 0.08 }),
                            );
                        }
                        if entry.current {
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(
                                    rect.min + egui::vec2(0.0, 5.0),
                                    egui::vec2(2.5, rect.height() - 10.0),
                                ),
                                1.0,
                                accent,
                            );
                        }
                        let label_rect = left.shrink2(egui::vec2(9.0, 0.0));
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .id_salt(id)
                                .max_rect(label_rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                ui.set_clip_rect(ui.clip_rect().intersect(label_rect));
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.add_space(Space::Xs.px(ui));
                                let mut name =
                                    Text::new(short_name(&entry.config.model)).truncate();
                                if entry.current {
                                    name = name.tone(Tone::Accent).strong();
                                }
                                ui.add(name);
                                ui.add(Text::caption(&entry.hint).muted().truncate());
                            },
                        );
                        let mut right = rect;
                        right.min.x = split;
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .id_salt(id.with("options"))
                                .max_rect(right)
                                .layout(egui::Layout::right_to_left(egui::Align::Center)),
                            |ui| {
                                ui.set_clip_rect(ui.clip_rect().intersect(right));
                                ui.spacing_mut().item_spacing.x = 3.0;
                                let star = ui.add(
                                    Button::new(if entry.favourite { "★" } else { "☆" }).ghost(),
                                );
                                (&star).tip(if entry.favourite {
                                    "Remove favourite"
                                } else {
                                    "Add favourite"
                                });
                                if star.clicked() {
                                    outcome = Some(PickerOutcome::Favourite {
                                        config: entry.config.clone(),
                                        favourite: !entry.favourite,
                                    });
                                }
                                if entry.levels.len() > 1 || entry.budget {
                                    let label = reasoning_label(entry.config.reasoning);
                                    let button = ui.add(Button::new(format!("{label} ▾")).ghost());
                                    (&button).tip("Reasoning level");
                                    egui::Popup::menu(&button).style(theme::menu_style).show(
                                        |ui| {
                                            for level in &entry.levels {
                                                if ui
                                                    .add(
                                                        MenuItem::new(reasoning_label(*level))
                                                            .checked(
                                                                *level == entry.config.reasoning,
                                                            ),
                                                    )
                                                    .clicked()
                                                {
                                                    entry.config.reasoning = *level;
                                                    picker.selected = position;
                                                }
                                            }
                                            if entry.budget
                                                && ui.add(MenuItem::new("Token budget…")).clicked()
                                            {
                                                picker.budget = Some(BudgetPrompt {
                                                    entry: index,
                                                    text: String::new(),
                                                    error: None,
                                                });
                                            }
                                        },
                                    );
                                }
                            },
                        );
                    }
                    if let Some(config) = manual {
                        let selected = picker.selected == count - 1;
                        let button = ui.add(
                            Text::new(format!("Use {}:{}", config.provider, config.model))
                                .tone(Tone::Accent)
                                .truncate()
                                .clickable(),
                        );
                        if selected && (opening || step != 0 || search.changed()) {
                            button.scroll_to_me(None);
                        }
                        if button.clicked() || (selected && choose) {
                            outcome = Some(PickerOutcome::Chosen(Some(config)));
                        }
                    }
                });
            ui.add_space(Space::Sm.px(ui));
            let mut close_budget = false;
            if let Some(prompt) = picker.budget.as_mut() {
                let model = picker
                    .entries
                    .get(prompt.entry)
                    .map(|entry| short_name(&entry.config.model).to_owned())
                    .unwrap_or_default();
                ui.add(Text::caption(format!("Reasoning budget for {model} (tokens)")).muted());
                Row::new().gap(Space::Xs).show(ui, |ui| {
                    let field = ui.add(
                        TextField::new(&mut prompt.text)
                            .hint("tokens")
                            .label("Reasoning budget")
                            .width(110.0),
                    );
                    let enter =
                        field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let mut set = enter;
                    if ui.add(Button::new("Set").primary()).clicked() {
                        set = true;
                    }
                    if ui.add(Button::new("Cancel")).clicked() {
                        close_budget = true;
                    }
                    if set {
                        match prompt.text.trim().parse::<u32>() {
                            Ok(tokens) if tokens > 0 => {
                                if let Some(entry) = picker.entries.get(prompt.entry) {
                                    let mut config = entry.config.clone();
                                    config.reasoning = Some(Reasoning::Budget(tokens));
                                    outcome = Some(PickerOutcome::Chosen(Some(config)));
                                }
                                close_budget = true;
                            }
                            _ => {
                                prompt.error = Some("Enter a positive token count".into());
                            }
                        }
                    }
                });
                if let Some(error) = &prompt.error {
                    ui.add(Text::caption(error).tone(Tone::Warning));
                }
            }
            if close_budget {
                picker.budget = None;
            }
            ui.add(
                Text::caption("↑↓ Navigate    Enter Apply    Alt+←→ Reasoning    Esc Close")
                    .muted()
                    .truncate(),
            );
        });
    if response.should_close() && outcome.is_none() {
        outcome = Some(PickerOutcome::Cancelled);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use celeste_protocol::ModelDetails;

    fn provider(id: &str, models: &[&str]) -> ProviderInfo {
        ProviderInfo {
            id: id.into(),
            models: models.iter().map(|model| (*model).to_owned()).collect(),
            details: Default::default(),
        }
    }

    #[test]
    fn favourites_and_current_come_first_and_appear_once() {
        let providers = vec![provider("deepseek", &["deepseek-flash", "deepseek-pro"])];
        let favourites =
            vec![ModelConfig::new("deepseek", "deepseek-pro").with_reasoning(Reasoning::High)];
        let current = ModelConfig::new("deepseek", "deepseek-flash").with_reasoning(Reasoning::Low);
        let entries = entries(false, Some(&current), &providers, &favourites);
        let models: Vec<(&str, &str)> = entries
            .iter()
            .map(|entry| (entry.config.provider.as_str(), entry.config.model.as_str()))
            .collect();
        assert_eq!(
            models,
            [("deepseek", "deepseek-pro"), ("deepseek", "deepseek-flash"),]
        );
        assert!(entries[0].favourite);
        assert_eq!(entries[0].config.reasoning, Some(Reasoning::High));
        assert!(entries[1].current);
        assert_eq!(entries[1].config.reasoning, Some(Reasoning::Low));
    }

    #[test]
    fn reasoning_levels_follow_the_catalog() {
        let mut details = ModelDetails {
            context: Some(128_000),
            max_output: None,
            text: Some(true),
            reasoning: Some(true),
            tools: Some(true),
            image: false,
            pdf: false,
            deprecated: false,
            efforts: vec!["low".into(), "high".into()],
            toggle: false,
            budget: false,
        };
        let mut info = provider("deepseek", &["deepseek-flash"]);
        info.details
            .insert("deepseek-flash".into(), details.clone());
        let built = entries(false, None, &[info], &[]);
        assert_eq!(
            built[0].levels,
            vec![None, Some(Reasoning::Low), Some(Reasoning::High)]
        );
        let mut entry = built.into_iter().next().unwrap();
        entry.config.reasoning = None;
        entry.cycle(1);
        assert_eq!(entry.config.reasoning, Some(Reasoning::Low));
        entry.cycle(1);
        assert_eq!(entry.config.reasoning, Some(Reasoning::High));
        entry.cycle(1);
        assert_eq!(entry.config.reasoning, None);

        details.reasoning = Some(false);
        let mut info = provider("deepseek", &["deepseek-flash"]);
        info.details.insert("deepseek-flash".into(), details);
        let built = entries(false, None, &[info], &[]);
        assert_eq!(built[0].levels, vec![None, Some(Reasoning::Off)]);
        assert!(!built[0].budget);

        let details = ModelDetails {
            context: None,
            max_output: None,
            text: Some(true),
            reasoning: Some(true),
            tools: Some(true),
            image: false,
            pdf: false,
            deprecated: false,
            efforts: vec![],
            toggle: false,
            budget: true,
        };
        let mut info = provider("deepseek", &["deepseek-flash"]);
        info.details.insert("deepseek-flash".into(), details);
        let built = entries(false, None, &[info], &[]);
        assert!(built[0].budget);
        assert!(built[0].levels.contains(&None));
    }

    #[test]
    fn filtering_and_manual_ids() {
        let providers = vec![provider("deepseek", &["deepseek-flash"])];
        let mut picker = ModelPicker::new(false, None, &providers, &[], 1);
        picker.query = "flash".into();
        assert_eq!(picker.filtered(), vec![0]);
        assert!(picker.manual().is_none());
        picker.query = "openai:gpt-5".into();
        assert!(picker.filtered().is_empty());
        let manual = picker.manual().unwrap();
        assert_eq!(manual.provider, "openai");
        assert_eq!(manual.model, "gpt-5");
        assert!(parse_model(":model").is_none());
        assert!(parse_model("provider:").is_none());
        assert!(parse_model("provider:model extra").is_none());
    }

    #[test]
    fn labels_and_context_usage() {
        let config = ModelConfig::new("openrouter", "vendor/model").with_reasoning(Reasoning::High);
        assert_eq!(label(&config), "openrouter model high");
        let usage = celeste_core::Usage {
            input_tokens: 42,
            output_tokens: 7,
            ..Default::default()
        };
        let context = crate::celeste::state::Context::Reported(usage);
        assert_eq!(context_label(&context, None), "49 tokens");
        assert_eq!(context_label(&context, Some(100)), "49% context");
        assert_eq!(
            context_label(&crate::celeste::state::Context::Compacted(None), None),
            "context compacted"
        );
    }
}
