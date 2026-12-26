//! The playground for bedtime-ui: every component on its own, with the
//! controls that change it. Three panels: the stories, the one that's
//! chosen, and its controls.
//!
//! ```sh
//! cargo run -p bedui
//! ```
//!
//! A story is a function in bedtime-ui (`bedtime::ui::stories`), next to the
//! component it shows; this app only lists and draws them.
use bedtime::BedtimeWorldExt as _;
use bedtime::{
    AppPlugins,
    automation::AutomationPlugin,
    persistence::ReflectPersist,
    ui::{
        BuiltinIcon, MotionPolicy, UiContext,
        layouts::{
            ErrorDialog, ErrorDialogWorldExt, InArea, LAYOUT_EXTENT, Panel, Place, SplitAxis,
        },
        prelude::*,
        theme::ThemeFolder,
    },
    workbench::{
        OnWorkspaceOpen, PanelsAppExt, Show, ShowCommandPalette, ShowPanel,
        appearance::{ColorTheme, RainbowInk, theme_choices},
        bound::{ActionButton, SettingToggle},
        persistence::{GlobalStore, StoreId},
        settings::SettingsPanel,
    },
};
use bedtime_ui::stories::{self, Knobs, Story, viewers::Viewer};
use bevy::prelude::*;

mod themes;

fn main() -> AppExit {
    App::new()
        .add_plugins((
            AppPlugins::new("Bedui"),
            themes::plugin(),
            AutomationPlugin::from_env(),
            PlaygroundPlugin,
        ))
        .run()
}

struct PlaygroundPlugin;

impl Plugin for PlaygroundPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Playground::new())
            .add_panel::<Stories>()
            .add_panel::<Canvas>()
            .add_panel::<Controls>()
            .add_systems(OnWorkspaceOpen, first_layout);
    }
}

#[derive(Clone, Copy)]
enum Preview {
    Widget(Story),
    Viewer(Viewer),
    Viewport,
}

impl Preview {
    fn group(self) -> &'static str {
        match self {
            Self::Widget(story) => story.group,
            Self::Viewer(_) | Self::Viewport => "Viewers",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Widget(story) => story.name,
            Self::Viewer(viewer) => viewer.name(),
            Self::Viewport => "UI Viewport",
        }
    }

    fn matches(self, query: &str) -> bool {
        let name = self.name();
        let aliases = match name {
            "List Row and Menu" => "MenuButton MenuItem",
            "Link and Tip" => "Tooltip",
            "Text Field" => "UiEdit",
            "Table" => "TableRows",
            "Actions and Settings" => "ActionButton SettingToggle",
            "Tokens" => "Space Control Radius Tone TextRole",
            _ => "",
        };
        let terms =
            format!("{} {} {aliases}", self.group(), name.replace(' ', "")).to_ascii_lowercase();
        query.split_whitespace().all(|word| terms.contains(word))
    }
}

struct Example {
    preview: Preview,
    knobs: Knobs,
    generation: u64,
}

impl Example {
    fn reset(&mut self) {
        self.knobs = Knobs::default();
        self.generation += 1;
    }
}

#[derive(Resource)]
struct Playground {
    examples: Vec<Example>,
    selected: usize,
}

impl Playground {
    fn new() -> Self {
        let mut all: Vec<_> = stories::builtin()
            .into_iter()
            .map(Preview::Widget)
            .collect();
        all.extend(Viewer::ALL.iter().copied().map(Preview::Viewer));
        all.push(Preview::Viewport);
        all.push(Preview::Widget(Story {
            group: "Integration",
            name: "Error Dialog",
            draw: dialog,
        }));
        all.push(Preview::Widget(Story {
            group: "Integration",
            name: "Actions and Settings",
            draw: bound,
        }));
        let examples = all
            .into_iter()
            .map(|preview| Example {
                preview,
                knobs: Knobs::default(),
                generation: 0,
            })
            .collect();
        Self {
            examples,
            selected: 0,
        }
    }
}

/// On the first run: the stories on the left, the canvas in the middle, the
/// controls on the right.
fn first_layout(world: &mut World) {
    if world.bedtime().layouts().active().is_some() {
        return;
    }
    let stories = world.bedtime_mut().open_panel(Stories);
    let Some(left) = world.get::<InArea>(stories).map(|area| area.0) else {
        return;
    };
    let bedtime = world.bedtime_mut();
    let layouts = bedtime.layouts_mut();
    let minimum = [100, 100];
    let Ok(middle) = layouts.split_area(left, SplitAxis::Horizontal, LAYOUT_EXTENT / 5, minimum)
    else {
        return;
    };
    let right = layouts.split_area(
        middle,
        SplitAxis::Horizontal,
        LAYOUT_EXTENT * 3 / 4,
        minimum,
    );
    if let Ok(right) = right {
        world.spawn((Controls, Place::in_area(right).focus(false)));
    }
    world.spawn((Canvas, Place::in_area(middle)));
}

/// The list of stories.
#[bedtime::ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default, Persist)]
struct Stories;

impl ShowPanel for Stories {
    const SHOW: &'static str = "stories.show";
}

impl Panel for Stories {
    const LABEL: &'static str = "Stories";

    fn draw(ui: &mut Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        draw::with_system(ui, world, context, panel, stories_panel);
    }
}

fn stories_panel(
    PanelUi { ui, .. }: PanelUi<Stories>,
    playground: Res<Playground>,
    mut commands: Commands,
) {
    let id = ui.make_persistent_id("filter");
    let mut filter = ui
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_default();
    let search = egui::Frame::NONE
        .inner_margin(Space::Sm.px(ui))
        .show(ui, |ui| {
            ui.add(
                TextField::new(&mut filter)
                    .icon(BuiltinIcon::Search)
                    .label("Filter stories")
                    .hint("Filter stories…")
                    .clearable()
                    .fill_width(),
            )
        })
        .inner;
    let query = filter.trim().to_ascii_lowercase();
    ui.data_mut(|data| data.insert_temp(id, filter));
    let enter = search.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    let exact = enter
        .then(|| {
            playground
                .examples
                .iter()
                .position(|example| example.preview.name().eq_ignore_ascii_case(&query))
        })
        .flatten();
    let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
    if search.changed() {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.show(ui, |ui| {
        Column::new()
            .gap(Space::Xs)
            .padding(Space::Sm)
            .show(ui, |ui| {
                let mut group = None;
                let mut first = true;
                for (index, example) in playground.examples.iter().enumerate() {
                    let preview = example.preview;
                    if !query.is_empty() && !preview.matches(&query) {
                        continue;
                    }
                    if group != Some(preview.group()) {
                        if group.is_some() {
                            ui.add_space(Space::Sm.px(ui));
                        }
                        group = Some(preview.group());
                        ui.add(Text::caption(preview.group()).muted().strong());
                    }
                    let row = ListRow::new(preview.name()).selected(index == playground.selected);
                    let clicked = ui.push_id(index, |ui| ui.add(row).clicked()).inner;
                    if clicked || (enter && exact.map_or(first, |found| found == index)) {
                        commands.queue(move |world: &mut World| {
                            world.resource_mut::<Playground>().selected = index
                        });
                        ui.ctx().request_repaint();
                    }
                    first = false;
                }
                if first {
                    ui.add(Text::new("No matching stories").wrap().muted());
                }
            });
    });
}

/// The chosen story.
#[bedtime::ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default, Persist)]
struct Canvas;

impl ShowPanel for Canvas {
    const SHOW: &'static str = "canvas.show";
}

impl Panel for Canvas {
    const LABEL: &'static str = "Canvas";

    fn draw(ui: &mut Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        world.resource_scope(|world, mut playground: Mut<Playground>| {
            let selected = playground.selected;
            let example = &mut playground.examples[selected];
            example.knobs.begin();
            ui.push_id((selected, example.generation), |ui| {
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Column::new()
                            .gap(Space::Md)
                            .padding(Space::Md)
                            .show(ui, |ui| {
                                Row::new().wrap().show(ui, |ui| {
                                    ui.add(Text::heading(example.preview.name()));
                                    ui.add(Badge::new(example.preview.group()).tone(Tone::Accent));
                                });
                                ui.add(Separator::new().space(Space::Xs));
                                match example.preview {
                                    Preview::Widget(story) => draw::with_world(ui, world, |ui| {
                                        (story.draw)(ui, &mut example.knobs)
                                    }),
                                    Preview::Viewer(viewer) => {
                                        viewer.draw(ui, context, &mut example.knobs)
                                    }
                                    Preview::Viewport => stories::viewport::draw(
                                        ui,
                                        world,
                                        panel,
                                        &mut example.knobs,
                                    ),
                                }
                            });
                    });
            });
        });
    }
}

/// The chosen story's controls.
#[bedtime::ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default, Persist)]
struct Controls;

impl ShowPanel for Controls {
    const SHOW: &'static str = "controls.show";
}

impl Panel for Controls {
    const LABEL: &'static str = "Controls";

    fn draw(ui: &mut Ui, world: &mut World, context: &UiContext<'_>, _: Entity) {
        let selected = world.resource::<Playground>().selected;
        egui::ScrollArea::vertical()
            .id_salt(selected)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Column::new()
                    .padding(Space::Md)
                    .gap(Space::Md)
                    .show(ui, |ui| {
                        draw::with_world(ui, world, |ui| appearance(ui, context));
                        ui.add(Separator::new());
                        let example = &mut world.resource_mut::<Playground>().examples[selected];
                        ui.add(Text::title(example.preview.name()).wrap());
                        let reset = Button::new("Reset story").icon(BuiltinIcon::RotateCcw);
                        if ui
                            .add(reset)
                            .tip("Restore this example and its controls, not app settings")
                            .clicked()
                        {
                            example.reset();
                            ui.ctx().request_repaint();
                        }
                        ui.push_id((selected, example.generation), |ui| {
                            example.knobs.controls(ui)
                        });
                    });
            });
    }
}

fn appearance(ui: &mut Ui, context: &UiContext<'_>) {
    ui.add(Text::new("Theme").strong());
    let world = draw::world(ui);
    let current = world.bedtime().settings().get::<ColorTheme>();
    let choices = theme_choices(world.get_resource::<ThemeFolder>());
    let mut selected = choices
        .iter()
        .find(|(id, _)| *id == current)
        .cloned()
        .unwrap_or_default();
    let picker = Select::with(&mut selected, &choices, |(_, name)| name.clone())
        .placeholder(&context.theme.name)
        .fill_width()
        .searchable();
    if ui.add(picker).changed() {
        let (id, _) = selected;
        draw::queue(ui, move |world: &mut World| {
            let result = world
                .bedtime_mut()
                .settings_mut()
                .set::<ColorTheme>(StoreId::of::<GlobalStore>(), id);
            world
                .bedtime_mut()
                .notify_failure("Could not change the theme", result);
        });
    }
    let mut motion = context.motion.enabled;
    if ui.add(Toggle::new(&mut motion, "Motion")).changed() {
        draw::update(ui, context.surface, move |policy: &mut MotionPolicy| {
            policy.enabled = motion
        });
    }
}

fn dialog(ui: &mut Ui, knobs: &mut Knobs) {
    let title = knobs.text("Title", "Sample error");
    let message = knobs.text("Message", "This is a preview. No files were changed.");
    let details = knobs
        .toggle("Technical details", true)
        .then(|| "Example diagnostic: document unavailable".to_owned());
    ui.add(
        Text::new("Open a modal, expand the diagnostic, then dismiss it with Enter or Escape.")
            .wrap()
            .muted(),
    );
    if ui
        .add(Button::new("Open dialog").icon(BuiltinIcon::CircleAlert))
        .clicked()
    {
        draw::queue(ui, move |world: &mut World| {
            world.request_error_dialog(ErrorDialog {
                title,
                message,
                details,
            })
        });
    }
}

/// Widgets that are an action or a setting: nothing is passed to them and
/// nothing is done with what they return. They read the world the story is
/// drawn in and ask for the change themselves.
fn bound(ui: &mut Ui, _: &mut Knobs) {
    Column::new().gap(Space::Xl).show(ui, |ui| {
        Column::new().gap(Space::Sm).show(ui, |ui| {
            ui.add(Text::caption("ActionButton: the action's label, whether it can run, its keys on hover").muted());
            Row::new().wrap().show(ui, |ui| {
                ui.add(ActionButton::<Show<SettingsPanel>>::new());
                ui.add(ActionButton::<ShowCommandPalette>::new().ghost());
                ui.add(ActionButton::<Show<Controls>>::new().text("Another Controls panel").ghost());
            });
        });
        Column::new().gap(Space::Sm).show(ui, |ui| {
            ui.add(Text::caption("SettingToggle: the setting's value, set when it's flipped (see it change in Settings)").muted());
            ui.add(SettingToggle::<RainbowInk>::new());
            ui.add(SettingToggle::<RainbowInk>::new().checkbox().label("The same setting, as a checkbox"));
        });
    });
}
