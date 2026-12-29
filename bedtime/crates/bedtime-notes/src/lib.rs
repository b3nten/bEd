//! Notes: personal plain-text notes for a workspace.
//!
//! On wide panels, the note list sits beside the editor (and can be collapsed).
//! On narrow panels, the panel switches automatically to a single-pane
//! drill-down view between the full-width note list and the selected note.
//!
//! The notes (`Notes`) are a document kept in the workspace's store
//! (`notes.ron`), not as files in its folder, so they never end up in the
//! project or its repository. Every change is saved as it's made, can be
//! undone, and the notes are read again if `notes.ron` is changed elsewhere.
//! Each panel remembers which note it shows.
//!
//! Drawing reads the notes and returns what was asked (`Intent`s); `apply`
//! makes them changes to the document, right after drawing.
use bedtime_ui::ContextMenuExt as _;
use bedtime_ui::Tip;
use bedtime_ui::{
    BuiltinIcon, Control, Radius, TextRole, UiContext, ViewUi, draw, egui, fonts, theme,
};
use bedtime_ui::{
    Button, MenuButton, MenuItem, Row, Separator, Space, Spinner, Text, TextArea, TextField,
};
use bedtime_workbench::PanelsAppExt as _;
use bedtime_workbench::{
    BedtimeWorldExt, ByteModel, DocumentHandle, DocumentModel, DocumentReference, DocumentStatus,
    DocumentUndoGroup, EditOptions, Panel,
    persistence::{ReflectPersist, WorkbenchStore},
};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

impl bedtime_workbench::ShowPanel for NotesPanel {
    const SHOW: &'static str = "notes.show";
}

/// The store entry the notes are kept in.
const ENTRY: &str = "notes";
/// Typing after a pause this long is a new undo step.
const TYPING_PAUSE: Duration = Duration::from_secs(1);
/// Panels narrower than this multiple of the body font size switch from a
/// side-by-side split to single-pane drill-down (~445pt at 13.5pt font).
const NARROW_WIDTH_EM: f32 = 33.0;

pub struct NotesPlugin;

impl Plugin for NotesPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<NotesPanel>()
            .add_panel::<NotesPanel>()
            .add_systems(Update, attach_documents);
    }
}

/// One note.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    /// May be empty: the list then shows the first line of the text.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    /// Pinned notes stay at the top of the list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

impl Note {
    /// What the list shows as its primary line.
    pub fn label(&self) -> String {
        let title = self.title.trim();
        if !title.is_empty() {
            return title.to_owned();
        }
        self.text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map_or_else(|| "Untitled".to_owned(), str::to_owned)
    }

    /// A short preview line from the body, skipping the line already used as
    /// the label when the note has no explicit title.
    pub fn preview(&self) -> Option<&str> {
        let mut lines = self
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        if self.title.trim().is_empty() {
            lines.next();
        }
        lines.next()
    }
}

/// The workspace's notes, newest first unless moved: a document, kept in
/// the workspace's store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notes {
    #[serde(default)]
    pub notes: Vec<Note>,
    /// The id the next note gets.
    #[serde(default)]
    pub next_id: u64,
}

/// A change to the notes. Each returns its inverse, so it can be undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteChange {
    /// Put `note` at `at` in the list (or last, if that's past the end).
    Insert { at: usize, note: Note },
    Remove { id: u64 },
    SetTitle { id: u64, title: String },
    SetPinned { id: u64, pinned: bool },
    /// Replace `range` (in bytes) of a note's text with `text`.
    EditText {
        id: u64,
        range: Range<usize>,
        text: String,
    },
}

impl DocumentModel for Notes {
    type Change = NoteChange;
    type OpenState = ();

    fn apply(&mut self, change: &NoteChange) -> Result<NoteChange, String> {
        match change {
            NoteChange::Insert { at, note } => {
                if self.get(note.id).is_some() {
                    return Err(format!("There's already a note {}", note.id));
                }
                self.notes.insert((*at).min(self.notes.len()), note.clone());
                self.next_id = self.next_id.max(note.id + 1);
                Ok(NoteChange::Remove { id: note.id })
            }
            NoteChange::Remove { id } => {
                let at = self.index(*id)?;
                let note = self.notes.remove(at);
                Ok(NoteChange::Insert { at, note })
            }
            NoteChange::SetTitle { id, title } => {
                let at = self.index(*id)?;
                let old = std::mem::replace(&mut self.notes[at].title, title.clone());
                Ok(NoteChange::SetTitle {
                    id: *id,
                    title: old,
                })
            }
            NoteChange::SetPinned { id, pinned } => {
                let at = self.index(*id)?;
                let old = std::mem::replace(&mut self.notes[at].pinned, *pinned);
                Ok(NoteChange::SetPinned {
                    id: *id,
                    pinned: old,
                })
            }
            NoteChange::EditText { id, range, text } => {
                let at = self.index(*id)?;
                let note = &mut self.notes[at].text;
                if range.start > range.end
                    || range.end > note.len()
                    || !note.is_char_boundary(range.start)
                    || !note.is_char_boundary(range.end)
                {
                    return Err("That range isn't in the note".into());
                }
                let old = note[range.clone()].to_owned();
                note.replace_range(range.clone(), text);
                Ok(NoteChange::EditText {
                    id: *id,
                    range: range.start..range.start + text.len(),
                    text: old,
                })
            }
        }
    }
}

/// Kept as RON (`notes.ron`). Nothing there yet is no notes.
impl ByteModel for Notes {
    fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Self::default());
        }
        ron::de::from_bytes(bytes).map_err(|e| e.to_string())
    }

    fn encode(&self, out: &mut dyn std::io::Write) -> std::io::Result<()> {
        let text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(std::io::Error::other)?;
        out.write_all(text.as_bytes())
    }
}

impl Notes {
    pub fn get(&self, id: u64) -> Option<&Note> {
        self.notes.iter().find(|note| note.id == id)
    }

    /// Notes in display order: pinned first, then unpinned, preserving relative order.
    pub fn ordered(&self) -> Vec<&Note> {
        self.notes
            .iter()
            .filter(|note| note.pinned)
            .chain(self.notes.iter().filter(|note| !note.pinned))
            .collect()
    }

    /// The first note shown in display order.
    pub fn first_id(&self) -> Option<u64> {
        self.ordered().first().map(|note| note.id)
    }

    fn index(&self, id: u64) -> Result<usize, String> {
        self.notes
            .iter()
            .position(|note| note.id == id)
            .ok_or_else(|| format!("There's no note {id}"))
    }

    /// The id a new note gets: never one in use, even if `next_id` was lost
    /// or edited by hand.
    fn fresh_id(&self) -> u64 {
        self.next_id
            .max(self.notes.iter().map(|note| note.id + 1).max().unwrap_or(0))
    }

    /// A new note at the top of the list: its id, and the change.
    pub fn new_note(&self, title: impl Into<String>, text: impl Into<String>) -> (u64, NoteChange) {
        let id = self.fresh_id();
        let note = Note {
            id,
            title: title.into(),
            text: text.into(),
            pinned: false,
        };
        (id, NoteChange::Insert { at: 0, note })
    }

    /// A copy of note `id`, just below it: the copy's id, and the change.
    pub fn copy_note(&self, id: u64) -> Option<(u64, NoteChange)> {
        let at = self.index(id).ok()?;
        let original = &self.notes[at];
        let copy = self.fresh_id();
        let note = Note {
            id: copy,
            title: format!("{} copy", original.label()),
            text: original.text.clone(),
            pinned: false,
        };
        Some((copy, NoteChange::Insert { at: at + 1, note }))
    }

    /// The note to show once `id` is removed: the one that takes its place
    /// in display order, else the one before.
    pub fn shown_after_removing(&self, id: u64) -> Option<u64> {
        let ordered = self.ordered();
        let at = ordered.iter().position(|note| note.id == id)?;
        ordered
            .get(at + 1)
            .or_else(|| ordered.get(at.wrapping_sub(1)))
            .map(|note| note.id)
    }

    /// The edit that turns note `id`'s text into `text`: the part between
    /// what they start and end with.
    pub fn text_change(&self, id: u64, text: &str) -> Option<NoteChange> {
        let old = &self.get(id)?.text;
        if old == text {
            return None;
        }
        let mut start = old
            .bytes()
            .zip(text.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(start) || !text.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = old.len().min(text.len()) - start;
        end = old.as_bytes()[start..]
            .iter()
            .rev()
            .zip(text.as_bytes()[start..].iter().rev())
            .take(end)
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(old.len() - end) || !text.is_char_boundary(text.len() - end) {
            end -= 1;
        }
        Some(NoteChange::EditText {
            id,
            range: start..old.len() - end,
            text: text[start..text.len() - end].to_owned(),
        })
    }
}

/// The Notes panel. Which note it shows, and whether the list is hidden on
/// wide panels, are saved with it.
#[bedtime_ui::panel]
#[derive(Reflect, Default)]
#[reflect(Component, Default, Persist)]
#[require(NotesView)]
pub struct NotesPanel {
    pub selected: Option<u64>,
    /// On wide panels, the list of notes is collapsed, leaving the editor the whole panel.
    #[reflect(default)]
    pub list_hidden: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeleteSource {
    List,
    Editor,
}

/// A panel's prompts, narrow-mode navigation and pending focus. Not saved.
#[derive(Component, Default)]
pub struct NotesView {
    /// The note being renamed in the list, and its name so far.
    renaming: Option<(u64, String)>,
    focus_rename: bool,
    /// Asking whether to delete this note, and where the prompt was opened.
    confirm_delete: Option<(u64, DeleteSource)>,
    /// Give the keyboard to the title (a new note) or the text.
    focus: Option<Field>,
    /// Only notes whose label or text has this are listed.
    filter: String,
    /// Typing in a note's title or text: one undo step until a pause, or
    /// something else is done.
    typing: Option<Typing>,
    /// On narrow panels, true shows the full-width list; false shows the editor.
    narrow_list: bool,
}

struct Typing {
    note: u64,
    field: Field,
    group: DocumentUndoGroup,
    last: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Title,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditorMode {
    Wide { list_hidden: bool },
    Narrow,
}

/// What drawing asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    New,
    Select(u64),
    Rename(u64, String),
    SetText(u64, String),
    SetPinned(u64, bool),
    Duplicate(u64),
    Delete(u64),
    /// Hide the list of notes (true) or show it on wide panels.
    HideList(bool),
}

/// The notes document `panel` shows, if it has one.
fn document(world: &World, panel: Entity) -> Option<DocumentHandle<Notes>> {
    let id = world.get::<DocumentReference>(panel)?.document();
    world.bedtime().cast_document(id).ok()
}

/// Give Notes panels the workspace's notes: restored, opened, or after
/// switching workspace.
fn attach_documents(world: &mut World) {
    let panels: Vec<Entity> = world
        .query_filtered::<Entity, (With<NotesPanel>, Without<DocumentReference>)>()
        .iter(world)
        .collect();
    for panel in panels {
        attach(world, panel);
    }
}

fn attach(world: &mut World, panel: Entity) {
    match world
        .bedtime_mut()
        .store_document::<Notes, WorkbenchStore>(ENTRY, "Notes")
    {
        Ok(notes) => {
            world.entity_mut(panel).insert(DocumentReference::of(notes));
        }
        Err(error) => warn!("The notes couldn't be opened: {error}"),
    }
}

/// Do what panel `panel` asked: changes to the notes, made one at a time.
pub fn apply(world: &mut World, panel: Entity, intents: Vec<Intent>) {
    for intent in intents {
        if let Intent::HideList(hidden) = intent {
            if let Some(mut shown) = world.get_mut::<NotesPanel>(panel)
                && shown.list_hidden != hidden
            {
                shown.list_hidden = hidden;
            }
            continue;
        }
        let Some(handle) = document(world, panel) else {
            return;
        };
        let Ok(notes) = world.bedtime().read_document(handle) else {
            return;
        };
        let shown = world.get::<NotesPanel>(panel).and_then(|p| p.selected);
        // The change, its label, typing in which field, what to select, and
        // whether narrow mode should open the editor.
        let (change, label, typing, select, open_editor) = match intent {
            Intent::HideList(_) => unreachable!(),
            Intent::New => {
                let (id, change) = notes.new_note("", "");
                (
                    Some(change),
                    "New Note",
                    None,
                    Some((Some(id), Some(Field::Title))),
                    true,
                )
            }
            Intent::Select(id) => (None, "", None, Some((Some(id), None)), true),
            Intent::Rename(id, title) => {
                let changed = notes.get(id).is_some_and(|note| note.title != title);
                let change = changed.then_some(NoteChange::SetTitle { id, title });
                (change, "Rename Note", Some((id, Field::Title)), None, false)
            }
            Intent::SetText(id, text) => {
                let change = notes.text_change(id, &text);
                (change, "Typing", Some((id, Field::Text)), None, false)
            }
            Intent::SetPinned(id, pinned) => {
                let changed = notes.get(id).is_some_and(|note| note.pinned != pinned);
                let change = changed.then_some(NoteChange::SetPinned { id, pinned });
                let action = if pinned { "Pin Note" } else { "Unpin Note" };
                (change, action, None, None, false)
            }
            Intent::Duplicate(id) => match notes.copy_note(id) {
                Some((copy, change)) => (
                    Some(change),
                    "Duplicate Note",
                    None,
                    Some((Some(copy), None)),
                    true,
                ),
                None => (None, "", None, None, false),
            },
            Intent::Delete(id) => {
                let next = notes.shown_after_removing(id);
                let select = (shown == Some(id)).then_some((next, None));
                (
                    Some(NoteChange::Remove { id }),
                    "Delete Note",
                    None,
                    select,
                    false,
                )
            }
        };
        if let Some(change) = change
            && let Err(error) = edit(world, panel, handle, change, label, typing)
        {
            warn!("The notes couldn't be changed: {error}");
        }
        if let Some((selected, focus)) = select {
            if let Some(mut shown) = world.get_mut::<NotesPanel>(panel)
                && shown.selected != selected
            {
                shown.selected = selected;
            }
            if let Some(mut view) = world.get_mut::<NotesView>(panel) {
                view.focus = focus;
                view.confirm_delete = None;
                if open_editor {
                    view.narrow_list = false;
                }
            }
        }
    }
}

/// Make `change`. Typing in the same field of the same note, without a
/// pause, joins the last undo step; anything else starts a new one.
fn edit(
    world: &mut World,
    panel: Entity,
    handle: DocumentHandle<Notes>,
    change: NoteChange,
    label: &str,
    typing: Option<(u64, Field)>,
) -> Result<(), String> {
    let id = handle.id();
    let revision = world
        .bedtime()
        .inspect_document(id)
        .map_err(|e| e.to_string())?
        .revision;
    let now = Instant::now();
    let joined = world.get::<NotesView>(panel).and_then(|view| {
        let current = view.typing.as_ref()?;
        let (note, field) = typing?;
        (current.note == note && current.field == field && now - current.last < TYPING_PAUSE)
            .then_some(current.group)
    });
    let options = match (joined, typing) {
        (Some(group), _) => EditOptions::grouped(label, group),
        (None, Some((note, field))) => {
            let group = world
                .bedtime_mut()
                .begin_document_undo_group(id, panel)
                .map_err(|e| e.to_string())?;
            if let Some(mut view) = world.get_mut::<NotesView>(panel) {
                view.typing = Some(Typing {
                    note,
                    field,
                    group,
                    last: now,
                });
            }
            EditOptions::grouped(label, group)
        }
        (None, None) => {
            if let Some(mut view) = world.get_mut::<NotesView>(panel) {
                view.typing = None;
            }
            EditOptions::new(label)
        }
    };
    match world
        .bedtime_mut()
        .edit_document(handle, revision, change.clone(), options)
    {
        Ok(_) => {}
        // Something else changed the notes since (an undo): start a new step.
        Err(bedtime_workbench::DocumentError::StaleUndoGroup) if joined.is_some() => {
            if let Some(mut view) = world.get_mut::<NotesView>(panel) {
                view.typing = None;
            }
            return edit(world, panel, handle, change, label, typing);
        }
        Err(error) => return Err(error.to_string()),
    }
    if let Some(typing) = world
        .get_mut::<NotesView>(panel)
        .and_then(|view| view.into_inner().typing.as_mut())
    {
        typing.last = now;
    }
    Ok(())
}

/// Whether `note` is listed while filtering by `filter`.
fn listed(note: &Note, filter: &str) -> bool {
    let filter = filter.trim().to_lowercase();
    filter.is_empty()
        || note.label().to_lowercase().contains(&filter)
        || note.text.to_lowercase().contains(&filter)
}

/// Whether a panel of `width` points (at body font `font_size`) uses the
/// single-pane narrow drill-down layout instead of the side-by-side split.
pub(crate) fn is_narrow_width(width: f32, font_size: f32) -> bool {
    width < font_size * NARROW_WIDTH_EM
}

impl Panel for NotesPanel {
    const LABEL: &'static str = "Notes";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        draw::with_view(
            ui,
            world,
            context,
            panel,
            |view: &mut NotesView| view,
            notes_panel,
        );
    }
}

/// The panel, drawn: a system that reads the notes and which one the panel
/// shows, with the panel's view (its prompts, filter and pending focus) lent
/// to it. What's asked for is done when the draw is.
fn notes_panel(
    ViewUi {
        ui,
        entity: panel,
        view,
        context,
    }: ViewUi<NotesView>,
    panels: Query<&NotesPanel>,
    world: &World,
    mut commands: Commands,
) {
    let Ok(saved) = panels.get(panel) else {
        return;
    };
    let context = &context;
    let loaded = document(world, panel).and_then(|handle| {
        let info = world.bedtime().inspect_document(handle.id()).ok()?;
        match info.status {
            DocumentStatus::Ready => world.bedtime().read_document(handle).ok(),
            DocumentStatus::Loading => {
                ui.centered_and_justified(|ui| ui.add(Spinner::new()));
                None
            }
            DocumentStatus::Failed(error) => {
                ui.centered_and_justified(|ui| {
                    ui.add(Text::new(format!("The notes can't be read: {error}")).muted());
                });
                None
            }
        }
    });
    let Some(notes) = loaded else {
        return;
    };
    // A note deleted elsewhere (or none chosen yet): show the top note.
    let mut selected = saved.selected;
    if selected.is_none_or(|id| notes.get(id).is_none()) {
        selected = notes.first_id();
    }
    let shown = NotesPanel {
        selected,
        list_hidden: saved.list_hidden,
    };
    let mut intents = Vec::new();
    let font_size = Control::font(ui);
    let available = ui.available_width();
    let narrow = is_narrow_width(available, font_size);

    if narrow {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                if notes.notes.is_empty() {
                    view.narrow_list = false;
                    empty_state(ui, context, false, &mut intents);
                } else if view.narrow_list || shown.selected.is_none() {
                    // Escape returns to the open note when not typing in filter or rename.
                    if shown.selected.is_some()
                        && view.renaming.is_none()
                        && !ui.memory(|memory| memory.focused().is_some())
                        && ui.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        view.narrow_list = false;
                    }
                    note_list(ui, context, panel, notes, &shown, view, &mut intents, true);
                } else if let Some(note) = shown.selected.and_then(|id| notes.get(id)) {
                    editor(
                        ui,
                        context,
                        panel,
                        note,
                        EditorMode::Narrow,
                        view,
                        &mut intents,
                    );
                }
            });
    } else {
        let p = &context.theme.palette;
        let hidden = shown.list_hidden;
        if !hidden {
            let min_width = (font_size * 10.5).round();
            let max_width = (available * 0.52)
                .min((font_size * 26.0).round())
                .max(min_width);
            let default_width = (font_size * 14.5).round().clamp(min_width, max_width);
            let sidebar_bg = theme::color(theme::mix(p.panel_background, p.surface, 0.45));
            egui::Panel::left(egui::Id::new((panel, "notes-list")))
                .resizable(true)
                .default_size(default_width)
                .size_range(min_width..=max_width)
                .frame(egui::Frame::NONE.fill(sidebar_bg))
                .show(ui, |ui| {
                    note_list(ui, context, panel, notes, &shown, view, &mut intents, false);
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| match shown.selected.and_then(|id| notes.get(id)) {
                Some(note) => editor(
                    ui,
                    context,
                    panel,
                    note,
                    EditorMode::Wide {
                        list_hidden: hidden,
                    },
                    view,
                    &mut intents,
                ),
                None => empty_state(ui, context, hidden, &mut intents),
            });
    }

    let chosen = (selected != saved.selected).then_some(selected);
    if chosen.is_some() || !intents.is_empty() {
        commands.queue(move |world: &mut World| {
            if let Some(selected) = chosen
                && let Some(mut shown) = world.get_mut::<NotesPanel>(panel)
            {
                shown.selected = selected;
            }
            apply(world, panel, intents);
        });
    }
}

/// A shared top toolbar bar with consistent height and a subtle bottom hairline,
/// so the sidebar and editor headers align in wide mode and stay crisp in narrow mode.
fn header_bar<R>(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let p = &context.theme.palette;
    let pad_x = Space::Sm.px(ui);
    let pad_y = Space::Xs.px(ui);
    let height = Control::height(ui) + pad_y * 2.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let inner = rect.shrink2(egui::vec2(pad_x, pad_y));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.spacing_mut().item_spacing.x = Space::Xs.px(ui);
    let result = contents(&mut child);

    let line_color = theme::color(theme::mix(p.panel_background, p.border, 0.55));
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0, line_color),
    );
    result
}

fn note_list(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    notes: &Notes,
    shown: &NotesPanel,
    view: &mut NotesView,
    intents: &mut Vec<Intent>,
    narrow: bool,
) {
    ui.spacing_mut().item_spacing.y = 0.0;
    header_bar(ui, context, |ui| {
        if narrow {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = Space::Xs.px(ui);
                let new = ui
                    .add(Button::icon_only(BuiltinIcon::Plus, "New Note").ghost())
                    .tip("New Note");
                if new.clicked() {
                    intents.push(Intent::New);
                }
                ui.add(
                    TextField::new(&mut view.filter)
                        .hint("Filter notes…")
                        .label("Filter")
                        .icon(BuiltinIcon::Search)
                        .clearable()
                        .fill_width(),
                );
            });
        } else {
            list_toggle(ui, false, intents);
            if !notes.notes.is_empty() {
                ui.add(Text::small(notes.notes.len().to_string()).muted());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let new = ui
                    .add(Button::icon_only(BuiltinIcon::Plus, "New Note").ghost())
                    .tip("New Note");
                if new.clicked() {
                    intents.push(Intent::New);
                }
            });
        }
    });

    let pad_x = Space::Sm.px(ui);
    let pad_y = Space::Sm.px(ui);
    let has_filter = !narrow && (notes.notes.len() > 1 || !view.filter.is_empty());
    if has_filter {
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: pad_x as i8,
                right: pad_x as i8,
                top: pad_y as i8,
                bottom: Space::Xs.px(ui) as i8,
            })
            .show(ui, |ui| {
                ui.add(
                    TextField::new(&mut view.filter)
                        .hint("Filter notes…")
                        .label("Filter")
                        .icon(BuiltinIcon::Search)
                        .clearable()
                        .fill_width(),
                );
            });
    }

    let ordered = notes.ordered();
    let filter = view.filter.clone();
    let filtered: Vec<&Note> = ordered
        .into_iter()
        .filter(|note| listed(note, &filter))
        .collect();

    egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: pad_x as i8,
            right: pad_x as i8,
            top: if has_filter {
                Space::Xs.px(ui) as i8
            } else {
                pad_y as i8
            },
            bottom: pad_y as i8,
        })
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt((panel, "notes"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = (Space::Xs.px(ui) * 0.5).max(2.0);
                    let mut saw_pinned = false;
                    let mut drew_pin_divider = false;
                    for note in &filtered {
                        if note.pinned {
                            saw_pinned = true;
                        } else if saw_pinned && !drew_pin_divider {
                            drew_pin_divider = true;
                            ui.add(Separator::new().space(Space::Xs));
                        }
                        let id = note.id;
                        if view
                            .renaming
                            .as_ref()
                            .is_some_and(|(renaming, _)| *renaming == id)
                        {
                            rename_field(ui, panel, view, intents);
                            continue;
                        }
                        let label = note.label();
                        let preview = note.preview();
                        let is_selected = shown.selected == Some(id);
                        let response =
                            note_row(ui, context, is_selected, note.pinned, &label, preview);
                        if response.clicked() {
                            intents.push(Intent::Select(id));
                            if narrow {
                                view.narrow_list = false;
                            }
                        }
                        if !narrow && response.double_clicked() {
                            view.renaming = Some((id, note.title.clone()));
                            view.focus_rename = true;
                        }
                        response.context_menu_styled(|ui| {
                            let pin_label = if note.pinned { "Unpin" } else { "Pin" };
                            if ui
                                .add(MenuItem::new(pin_label).icon(BuiltinIcon::Pin))
                                .clicked()
                            {
                                intents.push(Intent::SetPinned(id, !note.pinned));
                                ui.close();
                            }
                            if ui.add(MenuItem::new("Rename")).clicked() {
                                view.renaming = Some((id, note.title.clone()));
                                view.focus_rename = true;
                                ui.close();
                            }
                            if ui.add(MenuItem::new("Duplicate")).clicked() {
                                intents.push(Intent::Duplicate(id));
                                ui.close();
                            }
                            ui.add(Separator::new().space(Space::Xs));
                            if ui
                                .add(MenuItem::new("Delete…").icon(BuiltinIcon::Trash).danger())
                                .clicked()
                            {
                                view.confirm_delete = Some((id, DeleteSource::List));
                                ui.close();
                            }
                        });
                        if view.confirm_delete == Some((id, DeleteSource::List)) {
                            list_delete_confirm(ui, context, id, view, intents);
                        }
                    }
                    if filtered.is_empty() && !notes.notes.is_empty() {
                        ui.add_space(Space::Sm.px(ui));
                        ui.add(
                            Text::small(format!("Nothing matches “{}”", filter.trim()))
                                .muted()
                                .wrap(),
                        );
                    }
                });
        });
}

fn list_delete_confirm(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    id: u64,
    view: &mut NotesView,
    intents: &mut Vec<Intent>,
) {
    let p = &context.theme.palette;
    let fill = theme::color(theme::mix(p.panel_background, p.error, 0.12));
    let stroke = theme::color(theme::mix(p.border, p.error, 0.35));
    egui::Frame::NONE
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(Radius::Md.px(ui))
        .inner_margin(egui::Margin::symmetric(
            Space::Sm.px(ui) as i8,
            Space::Xs.px(ui) as i8,
        ))
        .show(ui, |ui| {
            Row::new().show(ui, |ui| {
                ui.add(Text::small("Delete?").muted());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(Button::new("Cancel").ghost()).clicked() {
                        view.confirm_delete = None;
                    }
                    if ui.add(Button::new("Delete").danger()).clicked() {
                        intents.push(Intent::Delete(id));
                        view.confirm_delete = None;
                    }
                });
            });
        });
}

/// The button that hides the list (in its header) or shows it again (in the
/// editor header) on wide panels.
fn list_toggle(ui: &mut egui::Ui, hidden: bool, intents: &mut Vec<Intent>) {
    let label = if hidden {
        "Show Note List"
    } else {
        "Hide Note List"
    };
    let button = ui
        .add(Button::icon_only(BuiltinIcon::PanelLeft, label).ghost())
        .tip(label);
    if button.clicked() {
        intents.push(Intent::HideList(!hidden));
    }
}

/// The name of the note being renamed, in its row: Enter (or clicking away)
/// keeps it, Escape doesn't.
fn rename_field(ui: &mut egui::Ui, panel: Entity, view: &mut NotesView, intents: &mut Vec<Intent>) {
    let Some((id, name)) = view.renaming.as_mut() else {
        return;
    };
    let id = *id;
    // It starts with the keyboard and all of it selected, to type over.
    let starting = std::mem::take(&mut view.focus_rename);
    let all = 0..name.chars().count();
    let response = egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(0, Space::Xs.px(ui) as i8))
        .show(ui, |ui| {
            ui.add(
                TextField::new(name)
                    .id(egui::Id::new((panel, "notes-rename", id)))
                    .hint("Untitled")
                    .label("Name")
                    .fill_width()
                    .focus(starting)
                    .select(starting.then_some(all)),
            )
        })
        .inner;
    if starting {
        return;
    }
    if response.lost_focus() {
        if !ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            intents.push(Intent::Rename(id, name.trim().to_owned()));
        }
        view.renaming = None;
    }
}

/// The selected note: a slim top toolbar with its editable title and actions,
/// optional delete confirmation bar, then the full-height body.
#[allow(clippy::too_many_arguments)]
fn editor(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    note: &Note,
    mode: EditorMode,
    view: &mut NotesView,
    intents: &mut Vec<Intent>,
) {
    let narrow = matches!(mode, EditorMode::Narrow);
    let show_new_in_editor = matches!(
        mode,
        EditorMode::Narrow | EditorMode::Wide { list_hidden: true }
    );

    let mut title = note.title.clone();
    let title_id = egui::Id::new((panel, "notes-title", note.id));

    ui.spacing_mut().item_spacing.y = 0.0;
    let title_field = header_bar(ui, context, |ui| {
        match mode {
            EditorMode::Narrow => {
                let back = ui
                    .add(Button::icon_only(BuiltinIcon::ChevronLeft, "Show Note List").ghost())
                    .tip("Show Note List");
                if back.clicked() {
                    view.narrow_list = true;
                    view.confirm_delete = None;
                }
            }
            EditorMode::Wide { list_hidden: true } => {
                list_toggle(ui, true, intents);
            }
            EditorMode::Wide { list_hidden: false } => {}
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = Space::Xs.px(ui);
            MenuButton::new(Button::icon_only(BuiltinIcon::Settings, "Note Actions").ghost())
                .show(ui, |ui| {
                    let pin_label = if note.pinned { "Unpin" } else { "Pin" };
                    if ui
                        .add(MenuItem::new(pin_label).icon(BuiltinIcon::Pin))
                        .clicked()
                    {
                        intents.push(Intent::SetPinned(note.id, !note.pinned));
                        ui.close();
                    }
                    if ui.add(MenuItem::new("Duplicate")).clicked() {
                        intents.push(Intent::Duplicate(note.id));
                        ui.close();
                    }
                    ui.add(Separator::new().space(Space::Xs));
                    if ui
                        .add(MenuItem::new("Delete…").icon(BuiltinIcon::Trash).danger())
                        .clicked()
                    {
                        view.confirm_delete = Some((note.id, DeleteSource::Editor));
                        ui.close();
                    }
                })
                .tip("Note Actions");

            if show_new_in_editor {
                let new = ui
                    .add(Button::icon_only(BuiltinIcon::Plus, "New Note").ghost())
                    .tip("New Note");
                if new.clicked() {
                    intents.push(Intent::New);
                }
            }

            if !narrow && note.pinned {
                let pin = ui
                    .add(
                        Button::icon_only(BuiltinIcon::Pin, "Unpin Note")
                            .ghost()
                            .selected(true),
                    )
                    .tip("Pinned — click to unpin");
                if pin.clicked() {
                    intents.push(Intent::SetPinned(note.id, false));
                }
            }

            ui.add(
                TextField::new(&mut title)
                    .id(title_id)
                    .role(TextRole::Title)
                    .hint("Untitled")
                    .label("Title")
                    .plain()
                    .fill_width(),
            )
        })
        .inner
    });
    if title != note.title {
        intents.push(Intent::Rename(note.id, title));
    }
    // Enter in the title goes on to the text.
    if title_field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
        view.focus = Some(Field::Text);
    }

    if view.confirm_delete == Some((note.id, DeleteSource::Editor)) {
        editor_delete_confirm(ui, context, note.id, view, intents);
    }

    let pad_x = if narrow {
        Space::Sm.px(ui)
    } else {
        Space::Md.px(ui)
    } as i8;
    let pad_y = if narrow {
        Space::Sm.px(ui)
    } else {
        Space::Md.px(ui)
    } as i8;

    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            let mut text = note.text.clone();
            let text_id = egui::Id::new((panel, "notes-text", note.id));
            let output = egui::ScrollArea::vertical()
                .id_salt((panel, "notes-text-scroll", note.id))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        TextArea::new(&mut text)
                            .id(text_id)
                            .hint("Write something…")
                            .label("Note")
                            .font(egui::FontId::proportional(Control::font(ui)))
                            .plain()
                            .keeps_tab()
                            .fill_width()
                            .fill_height(),
                    )
                })
                .inner;
            if text != note.text {
                intents.push(Intent::SetText(note.id, text));
            }
            match view.focus.take() {
                Some(Field::Title) => title_field.request_focus(),
                Some(Field::Text) => output.request_focus(),
                None => {}
            }
        });
}

fn editor_delete_confirm(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    id: u64,
    view: &mut NotesView,
    intents: &mut Vec<Intent>,
) {
    let p = &context.theme.palette;
    let fill = theme::color(theme::mix(p.panel_background, p.error, 0.12));
    let line = theme::color(theme::mix(p.panel_background, p.error, 0.35));
    let response = egui::Frame::NONE
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(
            Space::Md.px(ui) as i8,
            Space::Xs.px(ui) as i8,
        ))
        .show(ui, |ui| {
            Row::new().show(ui, |ui| {
                ui.add(Text::small("Delete this note?"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(Button::new("Cancel").ghost()).clicked() {
                        view.confirm_delete = None;
                    }
                    if ui.add(Button::new("Delete").danger()).clicked() {
                        intents.push(Intent::Delete(id));
                        view.confirm_delete = None;
                    }
                });
            });
        })
        .response;
    ui.painter().hline(
        response.rect.left()..=response.rect.right(),
        response.rect.bottom() - 0.5,
        egui::Stroke::new(1.0, line),
    );
}

fn empty_state(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    show_list_toggle: bool,
    intents: &mut Vec<Intent>,
) {
    ui.spacing_mut().item_spacing.y = 0.0;
    if show_list_toggle {
        header_bar(ui, context, |ui| {
            list_toggle(ui, true, intents);
        });
    }
    let p = &context.theme.palette;
    let font_size = Control::font(ui);
    let avail = ui.available_rect_before_wrap();
    let max_width = (avail.width() - Space::Xl.px(ui) * 2.0)
        .min((font_size * 20.0).round())
        .max(0.0);
    let icon_side = (font_size * 2.1).round();
    let estimated_h = icon_side + font_size * 5.0 + Control::height(ui) + Space::Md.px(ui) * 2.0;
    let top = avail.top() + ((avail.height() - estimated_h) * 0.42).max(Space::Lg.px(ui));
    let center_x = avail.center().x;
    let block = egui::Rect::from_min_max(
        egui::pos2(center_x - max_width * 0.5, top),
        egui::pos2(center_x + max_width * 0.5, avail.bottom()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(block)
            .layout(egui::Layout::top_down(egui::Align::Center)),
    );
    context
        .frame(&mut child)
        .icon(BuiltinIcon::Notebook, icon_side, theme::color(p.muted));
    child.add_space(Space::Sm.px(&child));
    child.add(Text::title("No notes yet"));
    child.add_space(Space::Xs.px(&child));
    child.add(
        Text::small("Workspace notes stay local and out of your project files.")
            .muted()
            .wrap(),
    );
    child.add_space(Space::Md.px(&child));
    if child
        .add(Button::new("New Note").primary().icon(BuiltinIcon::Plus))
        .clicked()
    {
        intents.push(Intent::New);
    }
}

/// A selectable two-line note row: title on top (with a pin mark when pinned)
/// and a muted body preview underneath, or the title centred when there is no
/// preview.
fn note_row(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    selected: bool,
    pinned: bool,
    title: &str,
    preview: Option<&str>,
) -> egui::Response {
    let p = &context.theme.palette;
    let title_size = Control::font(ui);
    let preview_size = TextRole::Small.size(ui);
    let title_h = (title_size * 1.3).ceil();
    let preview_h = (preview_size * 1.3).ceil();
    let pad_y = (Space::Xs.px(ui) * 1.5).round().max(4.0);
    let row_gap = 1.0;
    let height = title_h + row_gap + preview_h + pad_y * 2.0;

    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, title)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let painter = ui.painter_at(rect);
    let radius = Radius::Md.px(ui);
    let fill = if selected {
        Some(p.selection)
    } else if response.hovered() {
        Some(theme::mix(p.panel_background, p.text, 0.07))
    } else {
        None
    };
    if let Some(fill) = fill {
        painter.rect_filled(rect, radius, theme::color(fill));
    }
    if selected {
        let bar_w = 2.5;
        let bar_inset_y = (height * 0.2).round();
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 2.5, rect.top() + bar_inset_y),
            egui::pos2(rect.left() + 2.5 + bar_w, rect.bottom() - bar_inset_y),
        );
        painter.rect_filled(bar, bar_w * 0.5, theme::color(p.accent));
    }

    let pad_x = Space::Md.px(ui);
    let text_left = rect.left() + pad_x;
    let text_right = rect.right() - Space::Sm.px(ui);
    let pin_side = (title_size * 0.85).round();
    let pin_reserve = if pinned {
        pin_side + Space::Xs.px(ui)
    } else {
        0.0
    };

    let title_font = fonts::styled(
        ui.ctx(),
        egui::FontId::proportional(title_size),
        selected,
        false,
    );
    let ink = theme::color(p.text);
    let mut title_job = egui::text::LayoutJob::single_section(
        title.to_owned(),
        egui::TextFormat::simple(title_font, ink),
    );
    title_job.wrap = egui::text::TextWrapping {
        max_width: (text_right - pin_reserve - text_left).max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let title_galley = painter.layout_job(title_job);

    let title_y = if preview.is_some() {
        rect.top() + pad_y + (title_h - title_galley.size().y) * 0.5
    } else {
        rect.center().y - title_galley.size().y * 0.5
    };
    painter.galley(egui::pos2(text_left, title_y), title_galley, ink);

    if pinned {
        let pin_center = egui::pos2(
            text_right - pin_side * 0.5,
            if preview.is_some() {
                rect.top() + pad_y + title_h * 0.5
            } else {
                rect.center().y
            },
        );
        let pin_tint = theme::color(if selected { p.accent } else { p.muted });
        context
            .frame(ui)
            .paint_icon(BuiltinIcon::Pin, pin_center, pin_side, pin_tint);
    }

    if let Some(snippet) = preview {
        let preview_ink = theme::color(if selected {
            theme::mix(p.text, p.muted, 0.65)
        } else {
            p.muted
        });
        let mut preview_job = egui::text::LayoutJob::single_section(
            snippet.to_owned(),
            egui::TextFormat::simple(egui::FontId::proportional(preview_size), preview_ink),
        );
        preview_job.wrap = egui::text::TextWrapping {
            max_width: (text_right - text_left).max(0.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let preview_galley = painter.layout_job(preview_job);
        let preview_y =
            rect.top() + pad_y + title_h + row_gap + (preview_h - preview_galley.size().y) * 0.5;
        painter.galley(egui::pos2(text_left, preview_y), preview_galley, preview_ink);
    }

    response
}

#[cfg(test)]
mod tests;
