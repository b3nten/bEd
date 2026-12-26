//! Drawing menus with egui: a menu bar, the bar folded into one button, or a
//! context menu.
use crate::BedtimeWorldExt as _;
use crate::actions::ActionRequests;
use crate::menus::*;
use bedtime_ui::ContextMenuExt as _;
use bedtime_ui::{MenuItem, Separator, Space, Submenu, UiFrame, egui};

/// Where an entry was last drawn, for tests and automation. Native menus are
/// independent.
#[derive(Component, Default, Clone, Copy)]
pub struct MenuPresentation {
    pub visible: bool,
    pub rect: Rect,
}

fn observe_item(world: &mut World, entity: Entity, response: &egui::Response) {
    world.entity_mut(entity).insert(MenuPresentation {
        visible: true,
        rect: Rect::from_corners(
            Vec2::new(response.rect.min.x, response.rect.min.y),
            Vec2::new(response.rect.max.x, response.rect.max.y),
        ),
    });
}

/// Whether the operating system's menu bar is showing `root` (it's marked
/// `NativeMenuBar` and installed): an app can then leave the menus out of its
/// window. Never without the `native` feature.
pub fn native_menu_shown(world: &World, root: Entity) -> bool {
    #[cfg(feature = "native")]
    return world.get::<NativeMenuBar>(root).is_some() && native::installed(world, root);
    #[cfg(not(feature = "native"))]
    {
        let _ = (world, root);
        false
    }
}

/// Draw a menu bar's entries, followed by optional application content from a
/// `UiView` on the `MenuBar` entity (which it receives as its view), with
/// `inset` points of space at each side. The caller decides whether to, while
/// the native menu bar shows this root too (`native_menu_shown`).
pub fn draw_menu_bar(
    frame: &mut UiFrame,
    world: &mut World,
    root: Entity,
    inset: f32,
) -> Result<(), String> {
    let menu = world
        .bedtime()
        .menus()
        .snapshot(root, InvocationContext::Focused)?;
    let available = frame.ui.available_rect_before_wrap();
    let padding = inset.min(available.width() * 0.5);
    let inner = available.shrink2(egui::vec2(padding, 0.0));
    let mut row = frame.ui.new_child(egui::UiBuilder::new().max_rect(inner));
    row.set_clip_rect(frame.ui.clip_rect().intersect(inner));
    let style = egui::containers::menu::MenuConfig::new().style(bedtime_ui::theme::menu_style);
    let response = egui::MenuBar::new()
        .style(bedtime_ui::theme::menu_style)
        .config(style)
        .ui(&mut row, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
            draw_entries(ui, world, &menu.entries);
            if let Some(draw) = world.get::<bedtime_ui::UiView>(root).map(|view| view.draw) {
                draw(ui, world, &frame.context().for_view(root));
            }
        })
        .response;
    let bounds = egui::Rect::from_min_max(
        available.min,
        egui::pos2(available.max.x, response.rect.max.y),
    );
    frame.ui.advance_cursor_after_rect(bounds);
    frame.ui.painter().with_clip_rect(bounds).line_segment(
        [bounds.left_bottom(), bounds.right_bottom()],
        egui::Stroke::new(1.0, bedtime_ui::theme::color(frame.theme.palette.border)),
    );
    Ok(())
}

/// Draw the whole menu bar as one button, `button` drawing it: a click shows
/// every menu as a submenu.
pub fn draw_menu_button(
    frame: &mut UiFrame,
    world: &mut World,
    root: Entity,
    button: impl FnOnce(&mut UiFrame) -> egui::Response,
) -> Result<(), String> {
    let menu = world
        .bedtime()
        .menus()
        .snapshot(root, InvocationContext::Focused)?;
    let response = button(frame);
    egui::Popup::menu(&response)
        .style(bedtime_ui::theme::menu_style)
        .show(|ui| draw_entries(ui, world, &menu.entries));
    Ok(())
}

pub fn draw_popup_menu(
    _frame: &mut UiFrame,
    world: &mut World,
    response: &egui::Response,
    root: Entity,
    context: InvocationContext,
) -> Result<(), String> {
    let menu = world.bedtime().menus().snapshot(root, context)?;
    response.context_menu_styled(|ui| {
        draw_entries(ui, world, &menu.entries);
    });
    Ok(())
}

fn draw_entries(ui: &mut egui::Ui, world: &mut World, entries: &[MenuNode]) {
    for entry in entries {
        match entry {
            MenuNode::Menu {
                entity,
                label,
                entries,
            } => {
                let response = ui
                    .push_id(entity.to_bits(), |ui| {
                        Submenu::new(label).show(ui, |ui| draw_entries(ui, world, entries))
                    })
                    .inner;
                observe_item(world, *entity, &response);
            }
            MenuNode::Item {
                entity,
                label,
                enabled,
                shortcut,
                target,
                context,
            } => {
                let mut item = MenuItem::new(label);
                if let Some(shortcut) = shortcut {
                    item = item.shortcut(shortcut.label());
                }
                let response = ui
                    .push_id(entity.to_bits(), |ui| ui.add_enabled(*enabled, item))
                    .inner;
                observe_item(world, *entity, &response);
                if response.clicked() {
                    let request = ActionRequest {
                        action: target.clone().expect("Enabled menu action"),
                        context: *context,
                        source: Some(*entity),
                    };
                    world.resource_mut::<ActionRequests>().submit(request);
                }
            }
            MenuNode::Separator(_) => {
                ui.add(Separator::new().space(Space::Xs));
            }
        }
    }
}
