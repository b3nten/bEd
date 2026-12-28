//! Icon-led workspace state, live updates and focused-panel state, left to right.
//! Both outer regions use the same item model: drop labels before counts.
//! The middle shares space between ongoing activities and recent notifications.
use crate::*;
use bedtime_ui::IconSource;
use bedtime_ui::{BuiltinIcon, Space, Spinner, Table, Text, Tip, UiContext, egui, theme};
use bevy::prelude::*;
use std::{collections::BTreeMap, time::Duration};

/// Room above and below the status bar's text, as a fraction of its font.
const STATUS_PADDING_SCALE: f32 = 0.3;

fn status_size(context: &UiContext<'_>) -> f32 {
    theme::small_font(context.metrics)
}

fn status_padding(context: &UiContext<'_>) -> f32 {
    (status_size(context) * STATUS_PADDING_SCALE)
        .round()
        .max(1.0)
}

fn status_font(ui: &egui::Ui, context: &UiContext<'_>) -> egui::FontId {
    egui::FontId {
        size: status_size(context),
        ..egui::TextStyle::Body.resolve(ui.style())
    }
}

/// How long a notification stays in the status bar.
const SHOWN_FOR: Duration = Duration::from_secs(8);

/// How a piece of status reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tone {
    /// The weak text colour: most status.
    #[default]
    Weak,
    /// The normal text colour.
    Normal,
    Warning,
    Error,
}

impl Tone {
    fn color(self, ui: &egui::Ui, context: &UiContext<'_>) -> egui::Color32 {
        let palette = &context.theme.palette;
        match self {
            Tone::Weak => ui.visuals().weak_text_color(),
            Tone::Normal => ui.visuals().text_color(),
            Tone::Warning => theme::color(palette.warning),
            Tone::Error => theme::color(palette.error),
        }
    }
}

#[derive(Debug, Default)]
pub struct Status(Vec<StatusItem>);
pub type GlobalStatus = Status;
pub type PanelStatus = Status;

impl Status {
    pub fn items(&self) -> &[StatusItem] {
        &self.0
    }
    pub fn item(&mut self, icon: impl Into<IconSource>) -> &mut StatusItem {
        self.0.push(StatusItem {
            icon: icon.into(),
            text: None,
            count: None,
            tone: None,
            lines: vec![],
            refresh: None,
            tooltip: None,
            spinning: false,
        });
        self.0.last_mut().unwrap()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusRow {
    pub label: String,
    pub value: String,
    pub tone: Tone,
}
impl StatusRow {
    pub fn tone(&mut self, tone: Tone) -> &mut Self {
        self.tone = tone;
        self
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Detail {
    Heading(String),
    Row(StatusRow),
}

#[derive(Debug)]
pub struct StatusItem {
    icon: IconSource,
    count: Option<usize>,
    tooltip: Option<String>,
    spinning: bool,
    text: Option<String>,
    tone: Option<Tone>,
    lines: Vec<Detail>,
    refresh: Option<Duration>,
}

impl StatusItem {
    /// Counts, unlike labels, remain visible when the bar is compact.
    pub fn count(&mut self, count: usize) -> &mut Self {
        self.count = Some(count);
        self
    }
    pub fn tooltip(&mut self, text: impl Into<String>) -> &mut Self {
        self.tooltip = Some(text.into());
        self
    }
    /// Show `text`: keep it short ("bed", "60 fps", "main").
    pub fn text(&mut self, text: impl Into<String>) -> &mut Self {
        self.text = Some(text.into());
        self
    }

    /// Colour the item `tone`, whatever its rows say.
    pub fn tone(&mut self, tone: Tone) -> &mut Self {
        self.tone = Some(tone);
        self
    }

    /// Start a group of rows ("Git").
    pub fn heading(&mut self, title: impl Into<String>) {
        self.lines.push(Detail::Heading(title.into()));
    }

    /// A row in the normal colour.
    pub fn row(&mut self, label: impl Into<String>, value: impl Into<String>) -> &mut StatusRow {
        self.lines.push(Detail::Row(StatusRow {
            label: label.into(),
            value: value.into(),
            tone: Tone::Normal,
        }));
        match self.lines.last_mut() {
            Some(Detail::Row(row)) => row,
            _ => unreachable!("just pushed a row"),
        }
    }

    /// Draw the bar again within `after`: for what changes without input
    /// ("60 fps").
    pub fn refresh_after(&mut self, after: Duration) {
        self.refresh = Some(self.refresh.map_or(after, |current| current.min(after)));
    }

    pub fn rows(&self) -> impl Iterator<Item = &StatusRow> {
        self.lines.iter().filter_map(|line| match line {
            Detail::Row(row) => Some(row),
            Detail::Heading(_) => None,
        })
    }

    /// The item's text, then a line per heading and row ("Branch: main"):
    /// for automation and screen readers, which can't hover.
    pub fn described(&self) -> String {
        let mut lines: Vec<String> = self.text.iter().cloned().collect();

        if let Some(count) = self.count
            && self.tooltip.is_none()
        {
            lines.push(count.to_string());
        }
        lines.extend(self.tooltip.iter().cloned());
        lines.extend(self.lines.iter().map(|line| match line {
            Detail::Heading(title) => title.clone(),
            Detail::Row(row) => format!("{}: {}", row.label, row.value),
        }));
        lines.join("\n")
    }

    fn severity(&self) -> Tone {
        self.tone.unwrap_or_else(|| {
            self.rows()
                .map(|row| row.tone)
                .filter(|&tone| tone >= Tone::Warning)
                .max()
                .unwrap_or(Tone::Weak)
        })
    }
}
/// An item of the global status: says what it shows, reading the world.
/// A callback may add zero or more icon-led items.
pub type GlobalStatusItem = fn(&World, &mut GlobalStatus);

/// The global status's items, in the order added.
#[derive(Resource, Default)]
pub struct GlobalStatusItems(Vec<GlobalStatusItem>);

/// An item about one panel: adds its pieces while `panel` is the one the
/// bar describes.
pub type PanelStatusItem = fn(&World, Entity, &mut PanelStatus);

/// The panel items, each with the panel kind it's for, in the order added.
#[derive(Resource, Default)]
pub struct PanelStatusItems(Vec<(IsFor, PanelStatusItem)>);

/// Whether a panel is of the kind an item is for.
type IsFor = fn(&World, Entity) -> bool;

fn is_a<P: Component>(world: &World, panel: Entity) -> bool {
    world.get::<P>(panel).is_some()
}

/// What's going on, by who's doing it ("rust-analyzer": "indexing"): shown
/// with a spinner alongside recent notifications. A
/// plugin sets its entry while working and clears it after.
#[derive(Resource, Default, Debug)]
pub struct StatusActivity(BTreeMap<String, String>);

impl StatusActivity {
    /// Say what `source` is doing; `None` says it's done.
    pub fn set(&mut self, source: impl Into<String>, doing: Option<String>) {
        let source = source.into();
        match doing {
            Some(doing) => {
                if self.0.get(&source) != Some(&doing) {
                    self.0.insert(source, doing);
                }
            }
            None => {
                self.0.remove(&source);
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(source, doing)| (source.as_str(), doing.as_str()))
    }
}

pub trait StatusAppExt {
    /// Show `item` in the global status, right of those added before.
    fn add_global_status(&mut self, item: GlobalStatusItem) -> &mut Self;

    /// Add `item`'s pieces while a `P` panel is the one the bar describes,
    /// after those of `P`'s items added before. The plugin that provides
    /// `P` adds these.
    fn add_panel_status<P: Component>(&mut self, item: PanelStatusItem) -> &mut Self;
}

impl StatusAppExt for App {
    fn add_global_status(&mut self, item: GlobalStatusItem) -> &mut Self {
        self.world_mut()
            .get_resource_or_init::<GlobalStatusItems>()
            .0
            .push(item);
        self
    }

    fn add_panel_status<P: Component>(&mut self, item: PanelStatusItem) -> &mut Self {
        self.world_mut()
            .get_resource_or_init::<PanelStatusItems>()
            .0
            .push((is_a::<P>, item));
        self
    }
}

pub fn global_status(world: &World) -> Status {
    let mut status = Status::default();
    if let Some(items) = world.get_resource::<GlobalStatusItems>() {
        for add in &items.0 {
            add(world, &mut status);
        }
    }
    status
}

pub fn panel_status(world: &World) -> Status {
    let mut status = Status::default();
    let Some(panel) = crate::lifecycle::focused_panel(world) else {
        return status;
    };
    if let Some(items) = world.get_resource::<PanelStatusItems>() {
        for (matches, add) in &items.0 {
            if matches(world, panel) {
                add(world, panel, &mut status);
            }
        }
    }
    if status.0.is_empty()
        && let Some(instance) = world.get::<PanelInstance>(panel)
        && !instance.title.trim().is_empty()
    {
        let icon = world
            .get::<IconSource>(panel)
            .cloned()
            .unwrap_or_else(|| BuiltinIcon::PanelLeft.into());
        status.item(icon).text(instance.title.trim());
    }
    status
}

pub fn body(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>) {
    let available = ui.available_rect_before_wrap();
    // A compact strip: a line of text, with the same room above and below.
    // The panels already leave their gap above the bar, so that counts
    // towards the room above the text.
    let font = status_font(ui, context);
    let size = font.size;
    let padding = status_padding(context);
    let line = ui.fonts_mut(|fonts| fonts.row_height(&font)).max(size);
    let above = (padding - panel_gap(world, context)).max(0.0);
    let height = (line + above + padding).min(available.height().max(0.0));
    let bar = egui::Rect::from_min_max(
        egui::pos2(available.left(), available.bottom() - height),
        available.max,
    );
    let panels = egui::Rect::from_min_max(available.min, egui::pos2(available.right(), bar.top()));
    let mut panels_ui = ui.new_child(egui::UiBuilder::new().id_salt("panels").max_rect(panels));
    view::show(&mut panels_ui, world, context);

    let background = bedtime_ui::window_fill(world, context.surface, context.theme);
    ui.painter().rect_filled(bar, 0.0, background);
    let inset = size.round();
    let content = egui::Rect::from_min_max(
        egui::pos2(bar.left() + inset, bar.top() + above),
        egui::pos2(bar.right() - inset, bar.bottom() - padding),
    );
    if content.is_positive() {
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("status-content")
                .max_rect(content),
        );
        row.set_clip_rect(content);
        draw(&mut row, world, context, content);
    }
    ui.advance_cursor_after_rect(available);
}

/// The gap the panels leave between themselves and the bar: none when one
/// area fills the window edge to edge (as the layout view draws it).
fn panel_gap(world: &World, context: &UiContext<'_>) -> f32 {
    let Some(surface) = world.get::<LayoutSurface>(context.surface) else {
        return 0.0;
    };
    let single = world
        .bedtime()
        .layouts()
        .active()
        .and_then(|layout| world.get::<LayoutAreas>(layout))
        .is_some_and(|areas| areas.entities().len() == 1);
    if surface.single_area_edge_to_edge && single {
        0.0
    } else {
        surface.panel_gap
    }
}

fn global_tooltip(ui: &mut egui::Ui, context: &UiContext<'_>, index: usize, global: &StatusItem) {
    Table::new(("status-global-rows", index))
        .columns(2)
        .gap(Space::Md)
        .show(ui, |table| {
            for line in &global.lines {
                match line {
                    Detail::Heading(title) => table.row(|ui| {
                        ui.add(Text::new(title).strong());
                    }),
                    Detail::Row(row) => table.row(|ui| {
                        ui.add(Text::new(&row.label).muted());
                        let color = row.tone.color(ui, context);
                        ui.add(Text::new(&row.value).color(color));
                    }),
                }
            }
        });
}

/// Merge without consuming notifications: other surfaces still own their history.
fn updates(world: &World) -> Status {
    let mut updates = Status::default();
    if let Some(active) = world.get_resource::<StatusActivity>() {
        for (source, doing) in active.iter() {
            updates
                .item(BuiltinIcon::RefreshCw)
                .text(format!("{source}: {doing}"))
                .spinning = true;
        }
    }
    if let Some(notes) = world.get_resource::<Notifications>() {
        for note in notes.iter().rev() {
            let Some(left) = SHOWN_FOR.checked_sub(note.at.elapsed()) else {
                continue;
            };
            let (icon, tone) = match note.level {
                NotificationLevel::Error => (BuiltinIcon::CircleAlert, Tone::Error),
                NotificationLevel::Warning => (BuiltinIcon::CircleAlert, Tone::Warning),
                NotificationLevel::Info => (BuiltinIcon::Info, Tone::Normal),
            };
            if updates
                .0
                .iter()
                .any(|i| i.tone == Some(tone) && i.text.as_ref() == Some(&note.text))
            {
                continue;
            }
            updates
                .item(icon)
                .text(&note.text)
                .tone(tone)
                .refresh_after(left);
        }
    }
    // Stable within each priority: activity by source, messages newest first.
    updates
        .0
        .sort_by_key(|item| std::cmp::Reverse(item.severity().max(Tone::Normal)));
    updates
}

/// Widths include an icon and optional count, then as much of the label as fits.
struct Measured<'a> {
    item: &'a StatusItem,
    compact: f32,
    width: f32,
}

fn measure<'a>(ui: &egui::Ui, context: &UiContext<'_>, status: &'a Status) -> Vec<Measured<'a>> {
    let size = status_size(context);
    let width = |text: String| {
        ui.painter()
            .layout_no_wrap(text, status_font(ui, context), egui::Color32::WHITE)
            .size()
            .x
    };
    status
        .items()
        .iter()
        .map(|item| {
            if let Some(after) = item.refresh {
                ui.ctx().request_repaint_after(after);
            }
            let compact = size + item.count.map_or(0., |n| size * 0.3 + width(n.to_string()));
            let label = item
                .text
                .as_ref()
                .map_or(0., |s| size * 0.3 + width(s.clone()).min(16. * size));
            Measured {
                item,
                compact,
                width: compact + label,
            }
        })
        .collect()
}

fn span(items: &[Measured], gap: f32) -> f32 {
    items.iter().map(|item| item.width).sum::<f32>() + gap * items.len().saturating_sub(1) as f32
}

/// Prefer dropping one long label over losing every short label in the region.
fn compact<'a>(left: &mut [Measured<'a>], right: &mut [Measured<'a>], mut deficit: f32) {
    while deficit > 0. {
        let Some(item) = left
            .iter_mut()
            .chain(right.iter_mut())
            .filter(|i| i.width > i.compact)
            .max_by(|a, b| (a.width - a.compact).total_cmp(&(b.width - b.compact)))
        else {
            break;
        };
        deficit -= item.width - item.compact;
        item.width = item.compact;
    }
}

/// At most three updates. Reserve room for overflow before committing to a label.
fn fit_updates(items: &mut [Measured], available: f32, gap: f32, badge: f32) -> usize {
    for n in (1..=items.len().min(3)).rev() {
        let overflow = if n < items.len() { badge + gap } else { 0. };
        let budget = available - overflow - gap * (n - 1) as f32;
        let min = |i: &Measured| i.width.min(gap * 5.);
        if items[..n].iter().map(min).sum::<f32>() <= budget {
            let mut spare = budget - items[..n].iter().map(min).sum::<f32>();
            for item in &mut items[..n] {
                let extra = (item.width - min(item)).min(spare);
                item.width = min(item) + extra;
                spare -= extra;
            }
            return n;
        }
    }
    0
}

fn draw(ui: &mut egui::Ui, world: &World, context: &UiContext<'_>, content: egui::Rect) {
    let global = global_status(world);
    let focused = panel_status(world);
    let activity = updates(world);
    let mut left = measure(ui, context, &global);
    let mut right = measure(ui, context, &focused);
    let mut middle = measure(ui, context, &activity);
    let gap = status_size(context);
    let badge = gap * 2.5;
    let divider = gap * 2.;
    let regions = [&left, &right, &middle]
        .iter()
        .filter(|r| !r.is_empty())
        .count();
    let room = content.width() - divider * regions.saturating_sub(1) as f32;
    let reserve = if middle.is_empty() { 0. } else { badge };
    let deficit = span(&left, gap) + span(&right, gap) + reserve - room;
    compact(&mut left, &mut right, deficit);
    // Even compact icons cannot all fit in a very narrow window.
    while span(&left, gap) + span(&right, gap) + reserve > room {
        if left.len() > right.len() {
            left.pop();
        } else if right.pop().is_none() {
            break;
        }
    }
    let mut x = content.left();
    let mut end = content.right();
    let mut index = 0;
    let mut paint = |ui: &mut egui::Ui, item: &Measured, x: f32| {
        let at = egui::Rect::from_min_size(
            egui::pos2(x, content.top()),
            egui::vec2(item.width, content.height()),
        );
        paint_item(ui, context, index, item, at);
        index += 1;
    };
    for item in &left {
        paint(ui, item, x);
        x += item.width + gap;
    }
    if !left.is_empty() && !middle.is_empty() {
        groove(ui, content, x);
        x += gap;
    }
    if !right.is_empty() {
        end -= span(&right, gap);
        let mut at = end;
        for item in &right {
            paint(ui, item, at);
            at += item.width + gap;
        }
        if !left.is_empty() || !middle.is_empty() {
            groove(ui, content, end - gap);
            end -= divider;
        }
    }
    let n = fit_updates(&mut middle, end - x, gap, badge);
    for item in &middle[..n] {
        paint(ui, item, x);
        x += item.width + gap;
    }
    if n < middle.len() {
        let hidden = &middle[n..];
        let label = format!("+{}", hidden.len());
        let details = hidden
            .iter()
            .map(|i| i.item.described())
            .collect::<Vec<_>>()
            .join("\n");
        let rect = egui::Rect::from_min_size(
            egui::pos2(x, content.top()),
            egui::vec2(badge, content.height()),
        );
        let color = hidden[0].item.severity().color(ui, context);
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            &label,
            status_font(ui, context),
            color,
        );
        let response = ui.interact(rect, ui.id().with("more-updates"), egui::Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("{label}\n{details}"))
        });
        response.tip(details);
    }
}

/// An inset groove, one physical pixel each of shadow and light.
fn groove(ui: &egui::Ui, bar: egui::Rect, x: f32) {
    let px = 1. / ui.ctx().pixels_per_point();
    let x = (x / px).round() * px;
    let y = bar.shrink(2. * px).y_range();
    for (x, color) in [
        (x - px, egui::Color32::from_black_alpha(90)),
        (x, egui::Color32::from_white_alpha(48)),
    ] {
        ui.painter()
            .rect_filled(egui::Rect::from_x_y_ranges(x..=x + px, y), 0., color);
    }
}

fn paint_item(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    measured: &Measured,
    rect: egui::Rect,
) {
    let item = measured.item;
    let size = status_size(context);
    let response = ui.interact(rect, ui.id().with(("status", index)), egui::Sense::hover());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, item.described()));
    if response.hovered() {
        let accent = theme::color(context.theme.palette.accent);
        ui.painter().rect_filled(
            rect.expand2(egui::vec2(size * 0.25, 0.)),
            0.,
            accent.gamma_multiply(0.16),
        );
    }
    let tone = item.severity();
    let tint = tone.max(Tone::Normal).color(ui, context);
    let icon = egui::Rect::from_center_size(
        rect.left_center() + egui::vec2(size / 2., 0.),
        egui::Vec2::splat(size),
    );
    if item.spinning {
        Spinner::new().color(tint).paint_at(ui, icon);
    } else {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(icon));
        context
            .frame(&mut child)
            .icon(item.icon.clone(), size, tint);
    }
    let label_width = measured.width - measured.compact;
    if label_width > 0.
        && let Some(text) = &item.text
    {
        let color = if tone >= Tone::Warning {
            tint
        } else {
            Tone::Weak.color(ui, context)
        };
        let mut job =
            egui::text::LayoutJob::simple_singleline(text.clone(), status_font(ui, context), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(label_width - size * 0.3);
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(
            egui::pos2(
                icon.right() + size * 0.3,
                rect.center().y - galley.size().y / 2.,
            ),
            galley,
            color,
        );
    }
    if let Some(count) = item.count {
        ui.painter().text(
            rect.right_center(),
            egui::Align2::RIGHT_CENTER,
            count,
            status_font(ui, context),
            tint,
        );
    }
    if !item.lines.is_empty() {
        context.frame(ui).tooltip_ui(&response, |frame| {
            global_tooltip(frame.ui, context, index, item)
        });
    } else if let Some(tip) = item.tooltip.as_ref().or(item.text.as_ref()) {
        response.tip(tip.clone());
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_is_set_and_cleared_by_source() {
        let mut activity = StatusActivity::default();
        activity.set("rust-analyzer", Some("indexing".into()));
        activity.set("git", Some("fetching".into()));
        activity.set("rust-analyzer", Some("checking".into()));
        assert_eq!(
            activity.iter().collect::<Vec<_>>(),
            [("git", "fetching"), ("rust-analyzer", "checking")]
        );
        activity.set("git", None);
        assert_eq!(activity.iter().count(), 1);
    }

    #[derive(Component)]
    struct Described;

    #[derive(Component)]
    struct Plain;

    fn noop(_: &World, _: Entity, _: &mut PanelStatus) {}

    fn focus(world: &mut World, layout: Entity, area: Entity, panel: Entity) {
        world.get_mut::<Area>(area).unwrap().selected = Some(panel);
        world.get_mut::<Layout>(layout).unwrap().focused_area = Some(area);
    }

    #[test]
    fn empty_contributions_fall_back_to_actual_focus() {
        let mut app = App::new();
        app.add_plugins(AppCorePlugins)
            .add_panel_status::<Plain>(noop)
            .add_panel_status::<Described>(|_, _, s| {
                s.item(BuiltinIcon::Code).text("Rust");
            });
        let world = app.world_mut();
        let layout = crate::tests::layout(world);
        let area = world.bedtime().layouts().destination_area(layout).unwrap();
        let editor = world.spawn((Described, InArea(area))).id();
        let files = world
            .spawn((
                Plain,
                InArea(area),
                PanelInstance {
                    title: "Files".into(),
                    ..default()
                },
            ))
            .id();
        focus(world, layout, area, editor);
        assert_eq!(panel_status(world).items()[0].described(), "Rust");
        focus(world, layout, area, files);
        assert_eq!(panel_status(world).items()[0].described(), "Files");
    }
    #[test]
    fn counts_survive_compaction_and_rows_set_severity() {
        let mut status = Status::default();
        status
            .item(BuiltinIcon::Diagnostics)
            .count(2)
            .row("Rust", "2 errors")
            .tone(Tone::Error);
        let item = &status.items()[0];
        assert_eq!(item.severity(), Tone::Error);
        assert!(item.described().contains("Rust: 2 errors"));
        let mut items = [Measured {
            item,
            compact: 32.,
            width: 80.,
        }];
        compact(&mut items, &mut [], 20.);
        assert_eq!(items[0].width, 32.);
    }
    #[test]
    fn updates_reserve_overflow_and_limit_visible_count() {
        let mut status = Status::default();
        for _ in 0..4 {
            status.item(BuiltinIcon::Info);
        }
        let mut items: Vec<_> = status
            .items()
            .iter()
            .map(|item| Measured {
                item,
                compact: 10.,
                width: 80.,
            })
            .collect();
        assert_eq!(fit_updates(&mut items, 500., 10., 30.), 3);
        assert_eq!(fit_updates(&mut items, 150., 10., 30.), 2);
        assert_eq!(fit_updates(&mut items, 85., 10., 30.), 0);
    }
}
