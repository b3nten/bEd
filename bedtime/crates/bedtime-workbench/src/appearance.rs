//! Appearance (`ui` and `persistence` features): the font, and the window's
//! and panels' look, as settings, applied to every `LayoutSurface` with its
//! theme. `AppearancePlugin` (in `WorkbenchPlugins`) registers them; disable
//! it to style surfaces yourself.
//!
//! The theme is `ColorTheme`, a theme id looked up in bedtime-ui's
//! `ThemeFolder` (without one, bedtime-ui's own dark and light themes, the
//! dark one until another's chosen). Which themes exist
//! is the app's: `ThemesPlugin` installs its shipped themes into its themes
//! folder and sets the default. `ThemeEditorPlugin` (opt-in) adds the Theme
//! Editor panel.
use crate::settings::{
    Setting, SettingsAppExt, settings,
    ui::{CONTROL_WIDTH, Marks, columns, row, select},
};
use crate::*;
use bedtime_persistence::StoreId;
use bedtime_ui::Tip;
use bedtime_ui::{
    BuiltinIcon, Button, Metrics, MotionPolicy, Row, Select, Space, Text, UiContext, egui,
    fonts::DEFAULT_FAMILY,
    theme::{FONT_SIZES, ThemeFolder},
};
use bevy::prelude::*;
use std::{ops::RangeInclusive, path::PathBuf};

mod theme_editor;
pub use theme_editor::{ThemeEditorPanel, ThemeEditorPlugin, open as open_theme_editor};

const OPACITY: RangeInclusive<f32> = 0.0..=1.0;
const PANEL_RADIUS: RangeInclusive<f32> = 0.0..=32.0;
const PANEL_GAP: RangeInclusive<f32> = 0.0..=32.0;

settings! {
    "Appearance" {
        /// A theme's id: the name of a file in the themes folder (`tokyo`).
        pub ColorTheme: String {
            default: String::new(),
            key: "appearance.theme",
            label: "Theme",
            ui: custom(theme_row),
            apply: |world, theme| world.resource_mut::<AppearanceSettings>().theme = theme.clone(),
        }
        /// An installed font family; `None` is the bundled Default.
        pub FontFamily: Option<String> {
            default: None,
            key: "appearance.font_family",
            label: "Font",
            ui: custom(font_family_row),
            apply: |world, family| world.resource_mut::<AppearanceSettings>().font_family = family.clone(),
        }
        /// Additional installed font families checked right after the primary
        /// font, ahead of Default and automatic system fallbacks.
        pub FallbackFonts: Vec<String> {
            default: Vec::new(),
            key: "appearance.fallback_fonts",
            label: "Fallback fonts",
            ui: custom(fallback_fonts_row),
            apply: |world, fallbacks| world.resource_mut::<AppearanceSettings>().fallback_fonts = fallbacks.clone(),
        }
        pub FontSize: f32 {
            default: 13.5,
            key: "appearance.font_size",
            ui: slider(FONT_SIZES).suffix(" pt").decimals(1),
            apply: |world, size| world.resource_mut::<AppearanceSettings>().font_size = crate::settings::limit(*size, FONT_SIZES, 13.5),
        }
        /// The caret, current line number and selected rows cycle through
        /// colours (repainting continuously while shown).
        pub RainbowInk: bool {
            default: true,
            key: "appearance.rainbow",
            label: "Rainbow caret",
            apply: |world, on| world.resource_mut::<AppearanceSettings>().rainbow = *on,
        }
    }
    "Window" {
        pub WindowOpacity: f32 {
            default: 1.0,
            key: "appearance.window_opacity",
            label: "Opacity",
            ui: slider(OPACITY),
            apply: |world, opacity| world.resource_mut::<AppearanceSettings>().window_opacity = crate::settings::limit(*opacity, OPACITY, 1.0),
        }
        pub WindowBlurEnabled: bool {
            default: false,
            key: "appearance.window_blur",
            label: "Blur",
            // Only macOS blurs behind windows.
            visible: |_, _| cfg!(target_os = "macos"),
            apply: |world, blur| world.resource_mut::<AppearanceSettings>().window_blur = *blur,
        }
    }
    "Panels" {
        pub PanelOpacity: f32 {
            default: 1.0,
            key: "appearance.panel_opacity",
            label: "Opacity",
            ui: slider(OPACITY),
            apply: |world, opacity| world.resource_mut::<AppearanceSettings>().panel_opacity = crate::settings::limit(*opacity, OPACITY, 1.0),
        }
        pub PanelRadius: f32 {
            default: 7.0,
            key: "appearance.panel_radius",
            label: "Corner radius",
            ui: slider(PANEL_RADIUS).decimals(1),
            apply: |world, radius| world.resource_mut::<AppearanceSettings>().panel_radius = crate::settings::limit(*radius, PANEL_RADIUS, 7.0),
        }
        pub PanelGap: f32 {
            default: 5.0,
            key: "appearance.panel_gap",
            label: "Gap",
            ui: slider(PANEL_GAP).decimals(1),
            apply: |world, gap| world.resource_mut::<AppearanceSettings>().panel_gap = crate::settings::limit(*gap, PANEL_GAP, 5.0),
        }
    }
}

/// How the window and workbench look, fed by the appearance settings.
#[derive(Resource, Clone, PartialEq)]
pub struct AppearanceSettings {
    /// A theme id in the `ThemeFolder`; the app's to set.
    pub theme: String,
    pub font_size: f32,
    pub font_family: Option<String>,
    pub fallback_fonts: Vec<String>,
    /// Rainbow ink for the caret and selection (`MotionPolicy::rainbow`).
    pub rainbow: bool,
    pub window_opacity: f32,
    pub window_blur: bool,
    pub panel_opacity: f32,
    pub panel_radius: f32,
    pub panel_gap: f32,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: String::new(),
            font_size: FontSize::default(),
            font_family: FontFamily::default(),
            fallback_fonts: FallbackFonts::default(),
            rainbow: RainbowInk::default(),
            window_opacity: WindowOpacity::default(),
            window_blur: WindowBlurEnabled::default(),
            panel_opacity: PanelOpacity::default(),
            panel_radius: PanelRadius::default(),
            panel_gap: PanelGap::default(),
        }
    }
}

/// The appearance settings, applied to every layout surface.
pub struct AppearancePlugin;

impl Plugin for AppearancePlugin {
    fn build(&self, app: &mut App) {
        // For the Font setting's list.
        #[cfg(feature = "system-fonts")]
        app.init_resource::<bedtime_ui::fonts::InstalledFonts>();
        app.init_resource::<AppearanceSettings>()
            .register_setting::<ColorTheme>()
            .register_setting::<FontFamily>()
            .register_setting::<FallbackFonts>()
            .register_setting::<FontSize>()
            .register_setting::<RainbowInk>()
            .register_setting::<WindowOpacity>()
            .register_setting::<WindowBlurEnabled>()
            .register_setting::<PanelOpacity>()
            .register_setting::<PanelRadius>()
            .register_setting::<PanelGap>()
            .add_systems(Update, apply_appearance);
    }
}

/// An app's themes: `folder` (none: bedtime-ui's own dark and light; relative:
/// under the `PersistenceDirectory`) gets the `shipped` themes it's missing
/// (edited ones are left alone), and `default` is the theme until one's
/// chosen.
pub struct ThemesPlugin {
    pub folder: Option<PathBuf>,
    /// Each shipped theme's id and file (RON).
    pub shipped: &'static [(&'static str, &'static str)],
    pub default: &'static str,
}

impl Plugin for ThemesPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(ShippedThemes(self.shipped))
            .set_setting_default::<ColorTheme>(self.default.into());
        // A relative folder is under the persistence directory, if there is one.
        let folder = match &self.folder {
            Some(folder) if folder.is_relative() => app
                .world()
                .get_resource::<crate::persistence::PersistenceDirectory>()
                .and_then(|directory| directory.join(folder)),
            folder => folder.clone(),
        };
        let Some(folder) = folder else {
            return;
        };
        let result = install(&folder, self.shipped);
        app.world_mut().bedtime_mut().notify_failure(
            &format!("Couldn't write themes to {}", folder.display()),
            result,
        );
        app.insert_resource(ThemeFolder::new(folder));
    }
}

/// The app's shipped themes: what the Theme Editor can reset one to.
#[derive(Resource, Clone, Copy)]
pub struct ShippedThemes(pub &'static [(&'static str, &'static str)]);

impl ShippedThemes {
    /// A shipped theme's file, if `id` is one.
    pub fn built_in(&self, id: &str) -> Option<&'static str> {
        self.0
            .iter()
            .find(|(shipped, _)| *shipped == id)
            .map(|(_, text)| *text)
    }
}

/// Write the shipped themes whose files are missing.
fn install(folder: &std::path::Path, shipped: &[(&str, &str)]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    for (id, text) in shipped {
        let path = folder.join(format!("{id}.ron"));
        if !path.exists() {
            std::fs::write(path, text)?;
        }
    }
    Ok(())
}

/// The folder's themes, by name; without a folder, bedtime-ui's own.
pub fn theme_choices(folder: Option<&ThemeFolder>) -> Vec<(String, String)> {
    let mut choices: Vec<_> = match folder {
        Some(folder) => folder
            .themes()
            .map(|(id, theme)| (id.to_owned(), theme.name.clone()))
            .collect(),
        None => bedtime_ui::Theme::built_in()
            .into_iter()
            .map(|(id, theme)| (id.to_owned(), theme.name))
            .collect(),
    };
    choices.sort_by(|a, b| a.1.cmp(&b.1));
    choices
}

/// The Theme row of the settings panel: the themes, a button to edit one in
/// the Theme Editor (when it's installed), and one to open the folder.
fn theme_row(ui: &mut egui::Ui, world: &World, context: &UiContext<'_>, layer: StoreId) {
    let settings = world.bedtime().settings();
    let chosen = settings.get_at::<ColorTheme>(layer);
    let set_here = settings.get_in::<ColorTheme>(layer).is_some();
    let marks = Marks::new(
        settings,
        layer,
        settings.overridden_above::<ColorTheme>(layer),
    );
    let themes = world.get_resource::<ThemeFolder>();
    let choices = theme_choices(themes);
    let found = match themes {
        Some(themes) => themes.get(&chosen).cloned(),
        // Nothing chosen yet is the dark one.
        None => bedtime_ui::Theme::built_in_named(&chosen)
            .or_else(|| chosen.is_empty().then(bedtime_ui::Theme::dark)),
    };
    let shown = found
        .as_ref()
        .map_or_else(|| chosen.clone(), |theme| theme.name.clone());
    let broken: Vec<String> = themes
        .into_iter()
        .flat_map(ThemeFolder::errors)
        .map(|(path, error)| format!("{}: {error}", path.display()))
        .collect();
    let folder = themes.map(|themes| themes.path().to_path_buf());
    let editor = world.contains_resource::<theme_editor::Installed>();
    let found = found.is_some();
    let mut value = chosen.clone();
    let mut reset = false;
    let mut open_folder = false;
    let mut edit = false;
    columns(
        ui,
        "Theme",
        None,
        |ui| marks.overridden(ui, context),
        |ui| {
            // A theme that isn't there shows as what was asked for.
            let ids: Vec<String> = choices.iter().map(|(id, _)| id.clone()).collect();
            let name = |id: &String| {
                choices
                    .iter()
                    .find(|(choice, _)| choice == id)
                    .map_or_else(|| id.clone(), |(_, name)| name.clone())
            };
            let themes = Select::with(&mut value, &ids, name)
                .placeholder(shown)
                .width(CONTROL_WIDTH);
            ui.add(if ids.len() > 12 {
                themes.searchable()
            } else {
                themes
            });
        },
        |ui| {
            reset = set_here && marks.reset(ui);
            if editor {
                let button = ui
                    .add(Button::icon_only(BuiltinIcon::Sliders, "Edit theme").ghost())
                    .tip("Edit this theme's colors, or make your own from it");
                edit = button.clicked();
            }
            if folder.is_some() {
                let button = ui
                    .add(Button::icon_only(BuiltinIcon::FolderOpen, "Open themes folder").ghost())
                    .tip("Open the themes folder to edit or add themes");
                open_folder = button.clicked();
            }
            if !found {
                ui.add(Text::new("Not found").muted());
            }
            if !broken.is_empty() {
                let warning = bedtime_ui::theme::color(context.theme.palette.warning);
                let mut frame = context.frame(ui);
                let side = bedtime_ui::theme::control_icon(context.metrics);
                let icon = frame.icon(BuiltinIcon::CircleAlert, side, warning);
                let label = format!("{} theme file(s) have errors", broken.len());
                icon.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label)
                });
                (&icon).tip(format!("{label}:\n{}", broken.join("\n")));
            }
        },
    );
    // What was asked for is done when the panel has drawn.
    if value == chosen && !reset && !edit && !open_folder {
        return;
    }
    bedtime_ui::draw::queue(ui, move |world: &mut World| {
        if value != chosen {
            let result = world
                .bedtime_mut()
                .settings_mut()
                .set::<ColorTheme>(layer, value);
            world
                .bedtime_mut()
                .notify_failure("Couldn't change the theme", result);
        }
        if reset {
            let result = world
                .bedtime_mut()
                .settings_mut()
                .clear::<ColorTheme>(layer);
            world
                .bedtime_mut()
                .notify_failure("Couldn't reset the theme", result);
        }
        if edit {
            // From the panel this row is in (the focused one: it was clicked).
            let from = world
                .bedtime()
                .layouts()
                .active()
                .and_then(|layout| world.bedtime().layouts().focused_panel(layout))
                .map_or(Placement::Focused, Placement::From);
            let result = theme_editor::open(world, Some(chosen.clone()), from);
            world
                .bedtime_mut()
                .notify_failure("Couldn't open the Theme Editor", result);
        }
        if open_folder && let Some(folder) = folder {
            let opener = if cfg!(target_os = "macos") {
                "open"
            } else if cfg!(windows) {
                "explorer"
            } else {
                "xdg-open"
            };
            let result = std::fs::create_dir_all(&folder)
                .and_then(|()| std::process::Command::new(opener).arg(&folder).spawn());
            world
                .bedtime_mut()
                .notify_failure(&format!("Couldn't open {}", folder.display()), result);
        }
    });
}

/// Puts the chosen theme and sizes on each surface: when the appearance or
/// the themes folder changes (a theme file was edited), and on a new surface.
fn apply_appearance(
    appearance: Res<AppearanceSettings>,
    folder: Option<Res<ThemeFolder>>,
    mut surfaces: Query<(Entity, &mut LayoutSurface, Option<&mut MotionPolicy>)>,
    mut commands: Commands,
) {
    let folder_changed = folder.as_ref().is_some_and(|folder| folder.is_changed());
    for (surface, mut style, motion) in &mut surfaces {
        if !appearance.is_changed() && !folder_changed && !style.is_added() {
            continue;
        }
        let mut theme = match &folder {
            Some(folder) => folder.get(&appearance.theme).cloned(),
            // No folder: bedtime-ui's own themes.
            None => bedtime_ui::Theme::built_in_named(&appearance.theme),
        }
        .unwrap_or_else(bedtime_ui::Theme::dark);
        theme.palette.background[3] = appearance.window_opacity;
        theme.palette.panel_background[3] = appearance.panel_opacity;
        let metrics = Metrics {
            font_size: appearance.font_size,
            font_family: appearance.font_family.clone(),
            fallback_fonts: appearance.fallback_fonts.clone(),
            ..default()
        };
        commands
            .entity(surface)
            .insert((theme, metrics, WindowBlur(appearance.window_blur)));
        if let Some(mut motion) = motion {
            motion.rainbow = appearance.rainbow;
        }
        style.rounding = appearance.panel_radius;
        style.panel_gap = appearance.panel_gap;
    }
}

/// The monospaced font families to choose from (the editor and terminal need
/// fixed-width text), and a note on them: still loading, an error, the chosen
/// one isn't installed.
#[cfg(feature = "system-fonts")]
fn font_choices(world: &World, chosen: &Option<String>) -> (Vec<String>, Option<String>) {
    use bedtime_ui::fonts::InstalledFonts;
    let installed = world.get_resource::<InstalledFonts>();
    let families: Vec<String> = installed
        .map(|fonts| fonts.families())
        .unwrap_or_default()
        .iter()
        .filter(|family| family.monospaced)
        .map(|family| family.name.clone())
        .collect();
    let note = match (installed, chosen) {
        (Some(fonts), _) if fonts.loading() => Some("Loading installed fonts…".to_owned()),
        (Some(fonts), _) if fonts.error().is_some() => fonts.error().map(str::to_owned),
        (_, Some(family)) if !families.contains(family) => {
            Some(format!("Not installed; using {DEFAULT_FAMILY}"))
        }
        _ => None,
    };
    (families, note)
}

/// Without installed fonts (no `system-fonts` feature): just the one chosen.
#[cfg(not(feature = "system-fonts"))]
fn font_choices(_: &World, chosen: &Option<String>) -> (Vec<String>, Option<String>) {
    (chosen.iter().cloned().collect(), None)
}

/// Default and the installed monospaced families.
fn font_family_row(ui: &mut egui::Ui, world: &World, context: &UiContext<'_>, layer: StoreId) {
    let chosen = world.bedtime().settings().get_at::<FontFamily>(layer);
    let (families, note) = font_choices(world, &chosen);
    row::<FontFamily>(ui, world, context, layer, note, |ui, family| {
        let mut fonts = vec![(None, DEFAULT_FAMILY.to_owned())];
        fonts.extend(families.into_iter().map(|name| (Some(name.clone()), name)));
        // One that isn't installed still shows as what was chosen.
        if let Some(missing) = family
            .clone()
            .filter(|chosen| !fonts.iter().any(|(font, _)| font.as_ref() == Some(chosen)))
        {
            fonts.push((Some(missing.clone()), missing));
        }
        select(ui, family, &fonts)
    });
}

/// All installed font families (including non-monospaced symbol/script fonts)
/// for the fallback list, plus any status note.
#[cfg(feature = "system-fonts")]
fn fallback_font_choices(world: &World, chosen: &[String]) -> (Vec<String>, Option<String>) {
    use bedtime_ui::fonts::InstalledFonts;
    let installed = world.get_resource::<InstalledFonts>();
    let families: Vec<String> = installed
        .map(|fonts| fonts.families())
        .unwrap_or_default()
        .iter()
        .map(|family| family.name.clone())
        .collect();
    let missing: Vec<&str> = chosen
        .iter()
        .map(String::as_str)
        .filter(|name| *name != DEFAULT_FAMILY && !families.iter().any(|f| f == name))
        .collect();
    let note = match installed {
        Some(fonts) if fonts.loading() => Some("Loading installed fonts…".to_owned()),
        Some(fonts) if fonts.error().is_some() => fonts.error().map(str::to_owned),
        _ if !missing.is_empty() => Some(format!("Not installed: {}", missing.join(", "))),
        _ => None,
    };
    (families, note)
}

#[cfg(not(feature = "system-fonts"))]
fn fallback_font_choices(_: &World, _: &[String]) -> (Vec<String>, Option<String>) {
    (Vec::new(), None)
}

/// Ordered list of explicit fallback font families, with a searchable picker to
/// add any installed font (including symbol/Nerd fonts).
fn fallback_fonts_row(ui: &mut egui::Ui, world: &World, context: &UiContext<'_>, layer: StoreId) {
    let chosen = world.bedtime().settings().get_at::<FallbackFonts>(layer);
    let (families, note) = fallback_font_choices(world, &chosen);
    row::<FallbackFonts>(ui, world, context, layer, note, |ui, fallbacks| {
        let mut changed = false;
        ui.vertical(|ui| {
            let mut move_up = None;
            let mut move_down = None;
            let mut remove = None;
            let count = fallbacks.len();
            for (i, name) in fallbacks.iter().enumerate() {
                Row::new().gap(Space::Xs).show(ui, |ui| {
                    ui.add(Text::new(name));
                    if count > 1 {
                        if ui
                            .add_enabled(
                                i > 0,
                                Button::icon_only(BuiltinIcon::ChevronUp, "Move up").ghost(),
                            )
                            .clicked()
                        {
                            move_up = Some(i);
                        }
                        if ui
                            .add_enabled(
                                i + 1 < count,
                                Button::icon_only(BuiltinIcon::ChevronDown, "Move down").ghost(),
                            )
                            .clicked()
                        {
                            move_down = Some(i);
                        }
                    }
                    if ui
                        .add(Button::icon_only(BuiltinIcon::Close, "Remove").ghost())
                        .clicked()
                    {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = move_up {
                fallbacks.swap(i - 1, i);
                changed = true;
            } else if let Some(i) = move_down {
                fallbacks.swap(i, i + 1);
                changed = true;
            } else if let Some(i) = remove {
                fallbacks.remove(i);
                changed = true;
            }

            let available: Vec<String> = families
                .iter()
                .filter(|name| *name != DEFAULT_FAMILY && !fallbacks.contains(name))
                .cloned()
                .collect();
            if !available.is_empty() {
                let mut picked = String::new();
                let picker = Select::with(&mut picked, &available, |name| name.clone())
                    .placeholder("Add fallback font…")
                    .width(CONTROL_WIDTH);
                let picker = if available.len() > 12 {
                    picker.searchable()
                } else {
                    picker
                };
                if ui.add(picker).changed() && !picked.is_empty() && !fallbacks.contains(&picked) {
                    fallbacks.push(picked);
                    changed = true;
                }
            }
        });
        changed
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SettingsAppExt;
    use bedtime_persistence::Store;

    struct Global;
    impl Store for Global {}
    struct Workspace;
    impl Store for Workspace {}

    #[test]
    fn appearance_follows_the_settings_and_stays_in_range() {
        let mut app = App::new();
        app.add_plugins((AppCorePlugins, AppearancePlugin))
            .add_settings_layer::<Global>()
            .add_settings_layer::<Workspace>();
        app.update();
        let global = StoreId::of::<Global>();
        let world = app.world_mut();
        world
            .bedtime_mut()
            .settings_mut()
            .set::<FontSize>(global, 20.0)
            .unwrap();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 20.0);
        // As if hand-edited: the value is kept, but what's applied is in range.
        world
            .bedtime_mut()
            .settings_mut()
            .set::<FontSize>(global, 500.0)
            .unwrap();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 72.0);
        world
            .bedtime_mut()
            .settings_mut()
            .clear::<FontSize>(global)
            .unwrap();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 13.5);
        // A workspace can choose its own font.
        let workspace = StoreId::of::<Workspace>();
        let settings = world.bedtime_mut().settings_mut();
        settings
            .set::<FontFamily>(global, Some("Menlo".into()))
            .unwrap();
        settings
            .set::<FontFamily>(workspace, Some("PT Mono".into()))
            .unwrap();
        let family = |world: &World| world.resource::<AppearanceSettings>().font_family.clone();
        assert_eq!(family(world).as_deref(), Some("PT Mono"));
        world
            .bedtime_mut()
            .settings_mut()
            .clear::<FontFamily>(workspace)
            .unwrap();
        assert_eq!(family(world).as_deref(), Some("Menlo"));
        // Explicit fallback fonts follow global/workspace layering too.
        let settings = world.bedtime_mut().settings_mut();
        settings
            .set::<FallbackFonts>(global, vec!["Symbols Nerd Font".into()])
            .unwrap();
        assert_eq!(
            world.resource::<AppearanceSettings>().fallback_fonts,
            vec!["Symbols Nerd Font".to_owned()]
        );
        world
            .bedtime_mut()
            .settings_mut()
            .clear::<FallbackFonts>(global)
            .unwrap();
        assert!(
            world
                .resource::<AppearanceSettings>()
                .fallback_fonts
                .is_empty()
        );
    }

    #[test]
    fn an_app_sets_its_own_defaults_for_a_plugins_settings() {
        let mut app = App::new();
        app.add_plugins((AppCorePlugins, AppearancePlugin))
            .add_settings_layer::<Global>()
            .set_setting_default::<FontSize>(13.0);
        app.update();
        let world = app.world_mut();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 13.0);
        let global = StoreId::of::<Global>();
        world
            .bedtime_mut()
            .settings_mut()
            .set::<FontSize>(global, 18.0)
            .unwrap();
        world
            .bedtime_mut()
            .settings_mut()
            .clear::<FontSize>(global)
            .unwrap();
        assert_eq!(world.resource::<AppearanceSettings>().font_size, 13.0);
    }
}
