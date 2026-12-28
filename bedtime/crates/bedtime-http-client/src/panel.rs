//! The HTTP client panel: a document viewer for `.http` / `.rest` files.
//!
//! Each panel shows one `.http` `TextBuffer` split into Request and Response
//! panes (side-by-side when wide, stacked when narrow):
//! - **Visual mode** (default): sleek URL/method/Send bar, compact Body /
//!   Params / Headers / Auth tabs, optional multi-request rail (auto-hidden
//!   when the file has only 1 request), Variables & Environments popover,
//!   paste/copy `curl`, and floating mode/format pills.
//! - **Source mode**: the real `bedtime-code` editor (`draw_editor`) editing
//!   the exact same `TextBuffer` live, with the caret picking which `###`
//!   request runs when you hit Send (`⌘↵`).
//! - **Response pane**: full-bleed edge-to-edge body viewer (highlighted JSON/
//!   code, `DataTree`, `ImageView`, or `HexViewer`) or headers table, with
//!   floating status/tab and action bars and in-memory response history.
use crate::{
    Error, Field, Method, Options, Response,
    content::{self, Content, Kind},
    curl,
    http_file::{
        self, Auth, BodyKind, Environments, HttpFile, HttpRequest, TextEdit,
    },
    json, send,
};
use bedtime_code::{EditorPanel, draw_editor, editor::editor_id};
use bedtime_document::{BufferEdit, TextBuffer};
use bedtime_ui::{
    BuiltinIcon, Button, Checkbox, CodeView, ContextMenuExt as _, Floating, ListRow, MenuItem,
    Row, Segmented, Select, Separator, Space, Spinner, Table, Text, TextArea, TextField, Tip,
    Tone, UiContext,
    data::{DataTree, Value},
    egui,
    hex::HexViewer,
    image::{Decoded, ImageView},
    theme,
};
use bedtime_workbench::{
    Action, ActionAppExt, ActionInvocation, ActionResult, BedtimeWorldExt, DocumentError,
    DocumentHandle, DocumentId, DocumentReference, DocumentStatus, DocumentUndoGroup, EditOptions,
    Format, FormatId, FormatsAppExt, Handler, InArea, ManagedTask, ManagedWork, MenusAppExt,
    Notification, OpenOptions, Panel, PanelPresentation, PanelsAppExt, PathOptions, PathPicker,
    Pick, Placement, Root, ShowPanel, StandardMenu, TEXT, Target, Untitled, ViewerId,
    ViewersAppExt, WorkStatus, persistence::ReflectPersist,
};
use bevy::prelude::*;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

/// `.http` and `.rest` files, conforming to plain text so the code editor can
/// open them too.
pub const HTTP: FormatId = FormatId("http");
/// File extensions registered for HTTP request files.
pub const EXTENSIONS: &[&str] = &["http", "rest"];
/// Breakpoint between side-by-side and stacked Request/Response layout.
const WIDE_THRESHOLD: f32 = 720.0;
/// Edits within this pause join one undo step.
const UNDO_PAUSE: Duration = Duration::from_secs(1);
/// Maximum in-memory responses kept per `(DocumentId, request_index)`.
const MAX_HISTORY: usize = 10;
/// How often `http-client.env.json` is re-checked from disk.
const ENV_REFRESH: Duration = Duration::from_secs(2);

/// Open a new untitled `.http` file in the HTTP Client panel.
pub struct NewHttpRequest;
impl Action for NewHttpRequest {
    const KEY: &'static str = "http_client.new";
    const LABEL: &'static str = "New HTTP Request";
}

/// Toggle the focused HTTP Client panel between Visual and Source mode.
pub struct ToggleHttpSource;
impl Action for ToggleHttpSource {
    const KEY: &'static str = "http_client.toggle_source";
    const LABEL: &'static str = "Toggle HTTP Source Mode";
}

impl ShowPanel for HttpClientPanel {
    const SHOW: &'static str = "http_client.show";
}

pub struct HttpClientPlugin;

impl Plugin for HttpClientPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<HttpClientPanel>()
            .register_type::<ClientMode>()
            .register_format(
                Format::new(HTTP)
                    .extensions(EXTENSIONS.iter().copied())
                    .conforms_to([TEXT]),
            )
            .register_viewer::<TextBuffer, HttpClientPanel>("HTTP Client")
            .formats([HTTP]);
        app.add_panel_opened_by::<HttpClientPanel>(Handler::new(new_http_request))
            .add_action_handler::<NewHttpRequest>(Handler::new(new_http_request))
            .add_menu_item::<NewHttpRequest>(StandardMenu::File, "new")
            .add_action_handler::<ToggleHttpSource>(
                Handler::new(toggle_source).available_when(|world, panel| {
                    panel.is_some_and(|p| world.get::<HttpClientPanel>(p).is_some())
                }),
            )
            .init_resource::<Exchanges>()
            .init_resource::<Intents>()
            .add_systems(
                Update,
                (apply_intents, collect_responses)
                    .chain()
                    .in_set(HttpClientSystems),
            )
            .add_systems(
                bedtime_workbench::OnWorkspaceClose,
                |mut commands: Commands| commands.insert_resource(Exchanges::default()),
            );
    }
}

/// Processing intents and collecting responses in `Update`.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct HttpClientSystems;

/// How the Request side of the panel is edited.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClientMode {
    #[default]
    Visual,
    Source,
}

/// The HTTP client panel: a viewer over a `.http` `TextBuffer`.
#[bedtime_ui::panel]
#[derive(Reflect, Clone, PartialEq)]
#[reflect(Component, Default, Persist)]
#[require(EditorPanel, HttpClientView)]
pub struct HttpClientPanel {
    /// Visual composer (default) or raw `.http` source via `EditorPanel`.
    #[reflect(default)]
    pub mode: ClientMode,
    /// Active request block index (0-based).
    #[reflect(default)]
    pub selected: usize,
    /// Selected environment name from `http-client.env.json` (if any).
    #[reflect(default)]
    pub environment: Option<String>,
    /// Multi-request sidebar override (`None` = auto: shown when 2+ requests).
    #[reflect(default)]
    pub sidebar_open: Option<bool>,
    /// Split ratio between Request and Response panes.
    #[reflect(default = "default_split")]
    pub split_fraction: f32,
}

fn default_split() -> f32 {
    0.48
}

impl Default for HttpClientPanel {
    fn default() -> Self {
        Self {
            mode: ClientMode::Visual,
            selected: 0,
            environment: None,
            sidebar_open: None,
            split_fraction: default_split(),
        }
    }
}

/// View-local (unsaved) state for an `HttpClientPanel`.
#[derive(Component, Default)]
pub struct HttpClientView {
    request_tab: RequestTab,
    response_tab: ResponseTab,
    json: JsonMode,
    no_wrap: bool,
    body: Option<BodyView>,
    image: Option<(u64, ImageView)>,
    tree: Option<(u64, DataTree)>,
    hex: Option<(u64, HexViewer)>,
    /// Cached parsed `.http` file for `(document, revision)`.
    parsed: Option<(DocumentId, u64, String, HttpFile)>,
    /// Cached `http-client.env.json` environments.
    envs: Option<(Option<PathBuf>, Instant, Environments)>,
    /// Which history entry to display (`0` = latest).
    history_index: usize,
    /// Popover open state for Variables & Environments.
    show_vars: bool,
    /// Inline delete confirmation in the multi-request rail.
    confirm_delete: Option<usize>,
    /// Inline rename buffer for a request in the multi-request rail.
    renaming: Option<(usize, String)>,
    /// Request focus into the URL bar on the next draw.
    focus_url: bool,
    /// Undo grouping for rapid typing in Visual mode.
    editing: Option<(DocumentUndoGroup, Instant)>,
    /// Last observed caret position in Source mode so caret motion selects a block.
    last_caret: Option<usize>,
    /// Last mode drawn so switching Source -> Visual surrenders editor focus cleanly.
    last_mode: Option<ClientMode>,
    /// Transient local text for a header row whose name was cleared mid-edit.
    empty_header: Option<(usize, usize, String)>,
    /// Transient local text for a variable row whose name was cleared mid-edit.
    empty_var: Option<(usize, String)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum RequestTab {
    #[default]
    Body,
    Params,
    Headers,
    Auth,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ResponseTab {
    #[default]
    Body,
    Headers,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum JsonMode {
    #[default]
    Indented,
    Raw,
    Tree,
}

struct BodyView {
    serial: u64,
    pretty: bool,
    view: CodeView,
}

/// Key identifying a request's exchanges: `(document, request_index)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExchangeKey {
    pub document: DocumentId,
    pub index: usize,
}

/// In-memory exchanges and response history per `(DocumentId, request_index)`.
#[derive(Resource, Default)]
pub struct Exchanges(HashMap<ExchangeKey, RequestExchanges>);

#[derive(Default)]
pub struct RequestExchanges {
    pub sending: Option<InFlight>,
    /// Most recent first (`history[0]` is latest).
    pub history: VecDeque<ExchangeEntry>,
}

pub struct InFlight {
    pub task: ManagedTask<Result<Received, Error>>,
    pub started: Instant,
}

pub struct ExchangeEntry {
    pub result: Result<Box<Received>, Error>,
}

/// Legacy-friendly view of the latest state of a request exchange (used in tests).
pub enum Exchange<'a> {
    Sending { started: Instant },
    Done(&'a Result<Box<Received>, Error>),
}

impl Exchanges {
    pub fn entry(&self, document: DocumentId, index: usize) -> Option<&RequestExchanges> {
        self.0.get(&ExchangeKey { document, index })
    }

    pub fn latest(&self, document: DocumentId, index: usize) -> Option<Exchange<'_>> {
        let slot = self.entry(document, index)?;
        if let Some(in_flight) = &slot.sending {
            return Some(Exchange::Sending {
                started: in_flight.started,
            });
        }
        slot.history.front().map(|e| Exchange::Done(&e.result))
    }

    pub fn is_sending(&self, document: DocumentId, index: usize) -> bool {
        self.entry(document, index)
            .is_some_and(|slot| slot.sending.is_some())
    }

    fn any_sending(&self) -> bool {
        self.0.values().any(|slot| slot.sending.is_some())
    }
}

/// A response with its body prepared for display off the UI thread.
pub struct Received {
    pub response: Response,
    pub content: Content,
    pub text: Option<Shown>,
    pub pretty: Option<Shown>,
    pub tree: Option<Arc<Value>>,
    pub image: Option<Result<Arc<Decoded>, String>>,
    pub serial: u64,
}

pub struct Shown {
    pub text: String,
    pub clipped: bool,
}

const SHOWN: usize = 1 << 20;
const PRETTY_MAX: usize = 8 << 20;

impl Received {
    fn new(response: Response) -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        let mut content = content::decode(response.header("content-type"), &response.body);
        let full = content.text.take();
        let text = full.as_deref().map(Shown::new);
        let small = full.filter(|text| text.len() <= PRETTY_MAX);
        let pretty = small
            .as_deref()
            .and_then(|text| json::pretty(text.as_bytes()))
            .map(|pretty| Shown::new(&pretty));
        let tree = small
            .filter(|_| pretty.is_some())
            .and_then(|text| bedtime_ui::data::parse(bedtime_ui::data::Format::Json, &text).ok())
            .map(Arc::new);
        let image = (content.kind == Kind::Image)
            .then(|| bedtime_ui::image::decode(&response.body).map(Arc::new));
        Self {
            response,
            content,
            text,
            pretty,
            tree,
            image,
            serial: SERIAL.fetch_add(1, Ordering::Relaxed),
        }
    }
}

impl Shown {
    fn new(text: &str) -> Self {
        let mut end = text.len().min(SHOWN);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Self {
            text: text[..end].to_owned(),
            clipped: end < text.len(),
        }
    }
}

/// Actions queued during drawing and executed in `Update`.
#[derive(Debug, Clone)]
pub(crate) enum Intent {
    Send(usize),
    Cancel(usize),
    NewRequest,
    Duplicate(usize),
    Delete(usize),
    CopyCurl(usize),
    SaveResponse { bytes: Vec<u8>, suggested_name: String },
    OpenEnvFile(PathBuf),
}

#[derive(Resource, Default)]
struct Intents(Vec<(Entity, Intent)>);

/// Open a new untitled `.http` document in `HttpClientPanel`.
fn new_http_request(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let area = invocation
        .entity
        .filter(|&panel| world.get::<DocumentReference>(panel).is_some())
        .and_then(|panel| world.get::<InArea>(panel).map(|area| area.0));
    let panel = world
        .bedtime_mut()
        .new_untitled::<TextBuffer>(OpenOptions {
            target: Target::New,
            place: area.map(Placement::In),
            viewer: Some(ViewerId::of::<HttpClientPanel>()),
            ..default()
        })?;
    if let Some(doc_id) = world
        .get::<DocumentReference>(panel)
        .map(DocumentReference::document)
        && let Some(mut untitled) = world.get_mut::<Untitled>(doc_id.0)
    {
        untitled.extension = "http";
    }
    if let Some(mut view) = world.get_mut::<HttpClientView>(panel) {
        view.focus_url = true;
    }
    Ok(())
}

fn toggle_source(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let panel = invocation.entity.ok_or("No HTTP Client panel is focused")?;
    let mut http = world
        .get_mut::<HttpClientPanel>(panel)
        .ok_or("No HTTP Client panel is focused")?;
    http.mode = match http.mode {
        ClientMode::Visual => ClientMode::Source,
        ClientMode::Source => ClientMode::Visual,
    };
    Ok(())
}

fn document_handle(world: &World, panel: Entity) -> Option<DocumentHandle<TextBuffer>> {
    let id = world.get::<DocumentReference>(panel)?.document();
    world.bedtime().cast_document(id).ok()
}

fn read_text(world: &World, handle: DocumentHandle<TextBuffer>) -> Option<(u64, String)> {
    let info = world.bedtime().inspect_document(handle.id()).ok()?;
    if info.status != DocumentStatus::Ready {
        return None;
    }
    let buffer = world.bedtime().read_document(handle).ok()?;
    Some((info.revision, buffer.to_string()))
}

fn apply_text_edit(
    world: &mut World,
    panel: Entity,
    edit: TextEdit,
    label: &str,
    typing: bool,
) -> Result<(), DocumentError> {
    let Some(handle) = document_handle(world, panel) else {
        return Ok(());
    };
    let id = handle.id();
    let revision = world.bedtime().inspect_document(id)?.revision;
    let now = Instant::now();
    let last = world
        .get::<HttpClientView>(panel)
        .and_then(|view| view.editing);
    let options = match (typing, last) {
        (true, Some((group, at))) if now - at < UNDO_PAUSE => EditOptions::grouped(label, group),
        (true, _) => {
            let group = world.bedtime_mut().begin_document_undo_group(id, panel)?;
            EditOptions::grouped(label, group)
        }
        (false, _) => EditOptions::new(label),
    };
    let group = options.group;
    let change = BufferEdit::new(edit.range.clone(), edit.replacement.clone());
    let result = world
        .bedtime_mut()
        .edit_document(handle, revision, change, options);
    match result {
        Ok(_) => {
            if let Some(mut view) = world.get_mut::<HttpClientView>(panel) {
                view.editing = group.map(|g| (g, now));
            }
            Ok(())
        }
        Err(DocumentError::StaleUndoGroup) if last.is_some() => {
            if let Some(mut view) = world.get_mut::<HttpClientView>(panel) {
                view.editing = None;
            }
            apply_text_edit(world, panel, edit, label, typing)
        }
        Err(error) => Err(error),
    }
}

fn load_envs_for(world: &World, panel: Entity) -> Environments {
    let file_dir = world
        .bedtime()
        .holder_file(panel)
        .and_then(|f| f.parent().map(PathBuf::from));
    let root = world.get_resource::<Root>().map(|r| r.0.clone());
    Environments::load(file_dir.as_deref(), root.as_deref())
}

fn apply_intents(world: &mut World) {
    let intents = std::mem::take(&mut world.resource_mut::<Intents>().0);
    for (panel, intent) in intents {
        if world.get_entity(panel).is_err() {
            continue;
        }
        match intent {
            Intent::Send(index) => start_request(world, panel, index),
            Intent::Cancel(index) => {
                if let Some(handle) = document_handle(world, panel) {
                    cancel_request(world, handle.id(), index);
                }
            }
            Intent::NewRequest => {
                let Some(handle) = document_handle(world, panel) else {
                    continue;
                };
                let Some((_, src)) = read_text(world, handle) else {
                    continue;
                };
                let file = HttpFile::parse(&src);
                let new_idx = file.requests.len();
                let edit = http_file::append_request(&src, &file, Method::Get, "", "");
                if let Err(err) = apply_text_edit(world, panel, edit, "New Request", false) {
                    warn!("Couldn't add request: {err}");
                    continue;
                }
                if let Some(mut http) = world.get_mut::<HttpClientPanel>(panel) {
                    http.selected = new_idx;
                }
                if let Some(mut view) = world.get_mut::<HttpClientView>(panel) {
                    view.focus_url = true;
                    view.history_index = 0;
                }
            }
            Intent::Duplicate(index) => {
                let Some(handle) = document_handle(world, panel) else {
                    continue;
                };
                let Some((_, src)) = read_text(world, handle) else {
                    continue;
                };
                let file = HttpFile::parse(&src);
                if let Some(edit) = http_file::duplicate_request(&src, &file, index) {
                    if let Err(err) =
                        apply_text_edit(world, panel, edit, "Duplicate Request", false)
                    {
                        warn!("Couldn't duplicate request: {err}");
                    } else if let Some(mut http) = world.get_mut::<HttpClientPanel>(panel) {
                        http.selected = index + 1;
                    }
                }
            }
            Intent::Delete(index) => {
                let Some(handle) = document_handle(world, panel) else {
                    continue;
                };
                let Some((_, src)) = read_text(world, handle) else {
                    continue;
                };
                let file = HttpFile::parse(&src);
                if let Some(edit) = http_file::delete_request(&src, &file, index) {
                    cancel_request(world, handle.id(), index);
                    if let Err(err) = apply_text_edit(world, panel, edit, "Delete Request", false) {
                        warn!("Couldn't delete request: {err}");
                    } else if let Some(mut http) = world.get_mut::<HttpClientPanel>(panel) {
                        let remaining = file.requests.len().saturating_sub(1);
                        http.selected = if remaining == 0 {
                            0
                        } else {
                            index.min(remaining - 1)
                        };
                    }
                }
            }
            Intent::CopyCurl(index) => {
                let Some(handle) = document_handle(world, panel) else {
                    continue;
                };
                let Some((_, src)) = read_text(world, handle) else {
                    continue;
                };
                let file = HttpFile::parse(&src);
                let envs = load_envs_for(world, panel);
                let env_name = world
                    .get::<HttpClientPanel>(panel)
                    .and_then(|p| p.environment.as_deref());
                let env_vars = envs.variables(env_name);
                match file.resolve(index, env_vars) {
                    Ok(req) => {
                        let cmd = curl::to_curl(&req);
                        if let Some(mut clipboard) =
                            world.get_resource_mut::<bedtime_workbench::Clipboard>()
                        {
                            let _ = clipboard.write_text(&cmd);
                            world
                                .bedtime_mut()
                                .notify(Notification::info("Copied as cURL"));
                        }
                    }
                    Err(why) => {
                        world
                            .bedtime_mut()
                            .notify(Notification::warning(format!("Couldn't copy cURL: {why}")));
                    }
                }
            }
            Intent::SaveResponse {
                bytes,
                suggested_name,
            } => {
                let mut picker = PathPicker::new(
                    "Save Response",
                    Pick::SaveAs {
                        name: suggested_name,
                    },
                );
                if let Some(dir) = world
                    .bedtime()
                    .holder_file(panel)
                    .and_then(|f| f.parent().map(PathBuf::from))
                    .or_else(|| world.get_resource::<Root>().map(|r| r.0.clone()))
                {
                    picker = picker.in_directory(dir);
                }
                world.bedtime_mut().pick_path(picker, move |world, chosen| {
                    let Some(path) = chosen else {
                        return;
                    };
                    if let Err(err) = std::fs::write(&path, &bytes) {
                        world
                            .bedtime_mut()
                            .notify(Notification::error(format!("Couldn't save response: {err}")));
                    } else {
                        world
                            .bedtime_mut()
                            .notify(Notification::info("Response saved"));
                    }
                });
            }
            Intent::OpenEnvFile(path) => {
                let result = world
                    .bedtime_mut()
                    .open_path(&path, PathOptions::default());
                if let Err(err) = result {
                    world
                        .bedtime_mut()
                        .notify(Notification::warning(format!("Couldn't open env file: {err}")));
                }
            }
        }
    }
}

fn start_request(world: &mut World, panel: Entity, index: usize) {
    let Some(handle) = document_handle(world, panel) else {
        return;
    };
    let doc_id = handle.id();
    cancel_request(world, doc_id, index);
    if let Some(mut view) = world.get_mut::<HttpClientView>(panel) {
        view.history_index = 0;
    }

    let resolved = match read_text(world, handle) {
        None => Err("The file isn't ready yet".to_owned()),
        Some((_, src)) => {
            let file = HttpFile::parse(&src);
            let envs = load_envs_for(world, panel);
            let env_name = world
                .get::<HttpClientPanel>(panel)
                .and_then(|p| p.environment.as_deref());
            file.resolve(index, envs.variables(env_name))
        }
    };

    let key = ExchangeKey {
        document: doc_id,
        index,
    };
    match resolved {
        Err(why) => {
            let mut exchanges = world.resource_mut::<Exchanges>();
            let slot = exchanges.0.entry(key).or_default();
            push_history(slot, Err(Error::Invalid(why)));
        }
        Ok(request) => {
            let label = format!("{} {}", request.method, request.url);
            let spawned = world
                .resource_mut::<ManagedWork>()
                .spawn_task(Some(panel), label, move |cancel| {
                    send(&request, &Options::default(), || cancel.is_cancelled()).map(Received::new)
                });
            let mut exchanges = world.resource_mut::<Exchanges>();
            let slot = exchanges.0.entry(key).or_default();
            match spawned {
                Ok(task) => {
                    slot.sending = Some(InFlight {
                        task,
                        started: Instant::now(),
                    });
                }
                Err(why) => push_history(slot, Err(Error::Failed(why))),
            }
        }
    }
}

fn cancel_request(world: &mut World, document: DocumentId, index: usize) {
    let key = ExchangeKey { document, index };
    let mut exchanges = world.resource_mut::<Exchanges>();
    if let Some(slot) = exchanges.0.get_mut(&key)
        && let Some(in_flight) = slot.sending.take()
    {
        in_flight.task.cancel();
        push_history(slot, Err(Error::Cancelled));
    }
}

fn push_history(slot: &mut RequestExchanges, result: Result<Box<Received>, Error>) {
    slot.history.push_front(ExchangeEntry { result });
    while slot.history.len() > MAX_HISTORY {
        slot.history.pop_back();
    }
}

fn collect_responses(mut exchanges: ResMut<Exchanges>) {
    if !exchanges.any_sending() {
        return;
    }
    for slot in exchanges.0.values_mut() {
        let Some(in_flight) = &mut slot.sending else {
            continue;
        };
        let result = match in_flight.task.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => continue,
            Err(mpsc::TryRecvError::Disconnected) => match in_flight.task.status() {
                WorkStatus::Cancelled | WorkStatus::Cancelling => Err(Error::Cancelled),
                WorkStatus::Failed(why) => Err(Error::Failed(why)),
                _ => Err(Error::Failed("The request stopped unexpectedly".into())),
            },
        };
        slot.sending = None;
        push_history(slot, result.map(Box::new));
    }
}

/// Edits queued during one frame of drawing Visual mode.
struct PendingEdit {
    edit: TextEdit,
    label: &'static str,
    typing: bool,
}

impl Panel for HttpClientPanel {
    const LABEL: &'static str = "HTTP Client";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let Some(handle) = document_handle(world, panel) else {
            ui.centered_and_justified(|ui| ui.add(Text::new("No .http document open.").muted()));
            return;
        };
        let doc_id = handle.id();
        let Ok(info) = world.bedtime().inspect_document(doc_id) else {
            return;
        };
        match info.status {
            DocumentStatus::Loading => {
                ui.centered_and_justified(|ui| ui.add(Spinner::new()));
                return;
            }
            DocumentStatus::Failed(ref error) => {
                egui::Frame::NONE.inner_margin(14).show(ui, |ui| {
                    ui.add(Text::new(format!("This file can't be opened: {error}")));
                });
                return;
            }
            DocumentStatus::Ready => {}
        }

        let revision = info.revision;
        let focused = world
            .get::<PanelPresentation>(panel)
            .is_some_and(|p| p.focused);
        let Some(saved_panel) = world.get::<HttpClientPanel>(panel).cloned() else {
            return;
        };
        let mut panel_state = saved_panel.clone();

        // Take view out temporarily so we can pass `&mut World` to `draw_editor` cleanly.
        let Some(mut view) = world.entity_mut(panel).take::<HttpClientView>() else {
            return;
        };

        // Ensure cached parse matches `(doc_id, revision)`.
        let parse_stale = view
            .parsed
            .as_ref()
            .is_none_or(|(d, r, _, _)| *d != doc_id || *r != revision);
        if parse_stale {
            let text = world
                .bedtime()
                .read_document(handle)
                .map(|b| b.to_string())
                .unwrap_or_default();
            let parsed = HttpFile::parse(&text);
            view.parsed = Some((doc_id, revision, text, parsed));
        }

        // Refresh `http-client.env.json` periodically or when file path changes.
        let file_dir = world
            .bedtime()
            .holder_file(panel)
            .and_then(|f| f.parent().map(PathBuf::from));
        let env_stale = view
            .envs
            .as_ref()
            .is_none_or(|(dir, at, _)| *dir != file_dir || at.elapsed() > ENV_REFRESH);
        if env_stale {
            let root = world.get_resource::<Root>().map(|r| r.0.clone());
            let envs = Environments::load(file_dir.as_deref(), root.as_deref());
            view.envs = Some((file_dir, Instant::now(), envs));
        }

        let (_, _, src, file) = view.parsed.as_ref().unwrap().clone();
        let envs = view.envs.as_ref().unwrap().2.clone();

        // Auto-select first environment only if selected env no longer exists.
        if let Some(ref selected_env) = panel_state.environment
            && !envs.envs.contains_key(selected_env)
        {
            panel_state.environment = None;
        }

        // Surrender EditorPanel focus when switching from Source to Visual.
        if view.last_mode == Some(ClientMode::Source) && panel_state.mode == ClientMode::Visual {
            let ed_id = editor_id(panel, doc_id);
            ui.memory_mut(|m| {
                if m.has_focus(ed_id) {
                    m.surrender_focus(ed_id);
                }
            });
        }
        view.last_mode = Some(panel_state.mode);

        // In Source mode, follow the editor's caret to pick the active request block.
        if panel_state.mode == ClientMode::Source
            && let Some(editor) = world.get::<EditorPanel>(panel)
        {
            let caret = editor.view.selection().head();
            if view.last_caret != Some(caret) {
                view.last_caret = Some(caret);
                if let Some(idx) = file.request_at_offset(caret)
                    && idx != panel_state.selected
                {
                    panel_state.selected = idx;
                    view.history_index = 0;
                }
            }
        }

        if !file.requests.is_empty() && panel_state.selected >= file.requests.len() {
            panel_state.selected = file.requests.len() - 1;
        }

        // Keep repainting while any request in this panel is in flight.
        let any_sending = world.resource::<Exchanges>().any_sending();
        if any_sending {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }

        let mut intents = Vec::new();
        let mut pending_edit: Option<PendingEdit> = None;

        // Cmd/Ctrl+Enter sends the active request in both Visual and Source modes.
        if focused
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter))
        {
            intents.push(Intent::Send(panel_state.selected));
        }

        // Responsive split: side-by-side when wide, stacked when narrow.
        let full_rect = ui.available_rect_before_wrap();
        let wide = full_rect.width() >= WIDE_THRESHOLD;
        let split = panel_state.split_fraction.clamp(0.25, 0.75);
        let divider_thickness = 1.0;
        let (request_rect, divider_rect, response_rect) = if wide {
            let split_x = (full_rect.left() + full_rect.width() * split).round();
            let left = egui::Rect::from_min_max(full_rect.min, egui::pos2(split_x, full_rect.bottom()));
            let div = egui::Rect::from_min_max(
                egui::pos2(split_x, full_rect.top()),
                egui::pos2(split_x + divider_thickness, full_rect.bottom()),
            );
            let right = egui::Rect::from_min_max(
                egui::pos2(split_x + divider_thickness, full_rect.top()),
                full_rect.max,
            );
            (left, div, right)
        } else {
            let split_y = (full_rect.top() + full_rect.height() * split).round();
            let top = egui::Rect::from_min_max(full_rect.min, egui::pos2(full_rect.right(), split_y));
            let div = egui::Rect::from_min_max(
                egui::pos2(full_rect.left(), split_y),
                egui::pos2(full_rect.right(), split_y + divider_thickness),
            );
            let bottom = egui::Rect::from_min_max(
                egui::pos2(full_rect.left(), split_y + divider_thickness),
                full_rect.max,
            );
            (top, div, bottom)
        };

        // Reserve the panel rect in parent ui.
        ui.allocate_rect(full_rect, egui::Sense::hover());

        // Interactive draggable divider.
        let hit_rect = if wide {
            divider_rect.expand2(egui::vec2(3.0, 0.0))
        } else {
            divider_rect.expand2(egui::vec2(0.0, 3.0))
        };
        let div_resp = ui.interact(
            hit_rect,
            egui::Id::new((panel, "http-split-divider")),
            egui::Sense::click_and_drag(),
        );
        if div_resp.hovered() || div_resp.dragged() {
            ui.ctx().set_cursor_icon(if wide {
                egui::CursorIcon::ResizeHorizontal
            } else {
                egui::CursorIcon::ResizeVertical
            });
        }
        if div_resp.dragged()
            && let Some(pos) = div_resp.interact_pointer_pos()
        {
            let ratio = if wide {
                (pos.x - full_rect.left()) / full_rect.width().max(1.0)
            } else {
                (pos.y - full_rect.top()) / full_rect.height().max(1.0)
            };
            panel_state.split_fraction = ratio.clamp(0.25, 0.75);
        }
        let border_color = if div_resp.hovered() || div_resp.dragged() {
            theme::color(context.theme.palette.accent)
        } else {
            theme::color(context.theme.palette.border)
        };
        ui.painter().rect_filled(divider_rect, 0.0, border_color);

        // --- LEFT / TOP: REQUEST PANE ---
        let mut req_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(request_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        req_ui.set_clip_rect(request_rect);

        match panel_state.mode {
            ClientMode::Source => {
                // Real bedtime-code editor edge-to-edge!
                draw_editor(&mut req_ui, world, context, panel);

                let selected = panel_state.selected;
                let sending = world.resource::<Exchanges>().is_sending(doc_id, selected);
                let active_label = file
                    .requests
                    .get(selected)
                    .map(|r| format!("{} {}", short(r.method), r.label()));
                let active_env = panel_state.environment.clone();
                let vars_count = file.variables.iter().filter(|v| v.enabled).count()
                    + envs.variables(active_env.as_deref()).len();

                let mut frame = context.frame(&mut req_ui);
                // Bottom-left pinned: Visual | Source toggle.
                draw_mode_floating(&mut frame, panel, request_rect, &mut panel_state.mode);
                // Bottom-right pinned: Env/Vars + Send/Cancel for request at caret.
                Floating::new(
                    egui::Id::new((panel, "http-source-actions")),
                    request_rect,
                    egui::Align2::RIGHT_BOTTOM,
                )
                .shown(true)
                .show(&mut frame, |f| {
                    let env_label = env_pill_label(active_env.as_deref(), vars_count);
                    if f.ui
                        .add(
                            Button::new(env_label)
                                .ghost()
                                .selected(view.show_vars),
                        )
                        .tip("Variables & Environments")
                        .clicked()
                    {
                        view.show_vars = !view.show_vars;
                    }
                    f.ui.add(Separator::new());
                    if sending {
                        if f.ui.add(Button::new("Cancel")).clicked() {
                            intents.push(Intent::Cancel(selected));
                        }
                    } else {
                        let tip = match active_label {
                            Some(lbl) => format!("Send {lbl} ({})", send_shortcut()),
                            None => format!("Send ({})", send_shortcut()),
                        };
                        if f.ui
                            .add(Button::new("Send").primary())
                            .tip(tip)
                            .clicked()
                        {
                            intents.push(Intent::Send(selected));
                        }
                    }
                });
            }
            ClientMode::Visual => {
                let exchanges_snapshot: Vec<bool> = (0..file.requests.len())
                    .map(|idx| world.resource::<Exchanges>().is_sending(doc_id, idx))
                    .collect();
                let sending = world
                    .resource::<Exchanges>()
                    .is_sending(doc_id, panel_state.selected);
                draw_visual_request(
                    &mut req_ui,
                    context,
                    panel,
                    request_rect,
                    &src,
                    &file,
                    &envs,
                    &exchanges_snapshot,
                    sending,
                    &mut panel_state,
                    &mut view,
                    &mut pending_edit,
                    &mut intents,
                );
            }
        }

        // Variables & Environments floating popover (anchored inside request pane).
        if view.show_vars {
            draw_vars_popover(
                ui,
                context,
                panel,
                request_rect,
                &src,
                &file,
                &envs,
                &mut panel_state,
                &mut view,
                &mut pending_edit,
                &mut intents,
            );
        }

        // --- RIGHT / BOTTOM: RESPONSE PANE (Full-bleed + Floating Chrome) ---
        let mut resp_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(response_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        resp_ui.set_clip_rect(response_rect);
        {
            let exchanges = world.resource::<Exchanges>();
            draw_response_pane(
                &mut resp_ui,
                context,
                panel,
                response_rect,
                doc_id,
                panel_state.selected,
                exchanges,
                &mut view,
                &mut intents,
            );
        }

        // Put view back, persist any panel changes, apply edits and queue intents.
        world.entity_mut(panel).insert(view);
        if panel_state != saved_panel
            && let Some(mut saved) = world.get_mut::<HttpClientPanel>(panel)
        {
            *saved = panel_state;
        }
        if let Some(PendingEdit {
            edit,
            label,
            typing,
        }) = pending_edit
            && let Err(error) = apply_text_edit(world, panel, edit, label, typing)
        {
            warn!("Couldn't edit .http document: {error}");
        }
        if !intents.is_empty() {
            world
                .resource_mut::<Intents>()
                .0
                .extend(intents.into_iter().map(|i| (panel, i)));
        }
    }
}

/// Pinned bottom-left `Visual | Source` floating pill (identical spot in both modes).
fn draw_mode_floating(
    frame: &mut bedtime_ui::UiFrame<'_>,
    panel: Entity,
    rect: egui::Rect,
    mode: &mut ClientMode,
) {
    Floating::new(
        egui::Id::new((panel, "http-mode-pill")),
        rect,
        egui::Align2::LEFT_BOTTOM,
    )
    .shown(true)
    .show(frame, |f| {
        f.ui.add(Segmented::with(
            mode,
            &[ClientMode::Visual, ClientMode::Source],
            |m| match m {
                ClientMode::Visual => "Visual".into(),
                ClientMode::Source => "Source".into(),
            },
        ));
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_visual_request(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    request_rect: egui::Rect,
    src: &str,
    file: &HttpFile,
    envs: &Environments,
    sending_flags: &[bool],
    sending: bool,
    panel_state: &mut HttpClientPanel,
    view: &mut HttpClientView,
    pending_edit: &mut Option<PendingEdit>,
    intents: &mut Vec<Intent>,
) {
    let show_rail = panel_state
        .sidebar_open
        .unwrap_or(file.requests.len() > 1);

    let composer_rect = if show_rail && request_rect.width() > 340.0 {
        let rail_w = 176.0_f32.min(request_rect.width() * 0.36);
        let rail_rect = egui::Rect::from_min_max(
            request_rect.min,
            egui::pos2(request_rect.left() + rail_w, request_rect.bottom()),
        );
        let border_rect = egui::Rect::from_min_max(
            egui::pos2(rail_rect.right(), request_rect.top()),
            egui::pos2(rail_rect.right() + 1.0, request_rect.bottom()),
        );
        ui.painter()
            .rect_filled(border_rect, 0.0, theme::color(context.theme.palette.border));

        let mut rail_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rail_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        rail_ui.set_clip_rect(rail_rect);
        draw_request_rail(
            &mut rail_ui,
            context,
            file,
            sending_flags,
            panel_state,
            view,
            pending_edit,
            intents,
        );

        egui::Rect::from_min_max(
            egui::pos2(border_rect.right(), request_rect.top()),
            request_rect.max,
        )
    } else {
        request_rect
    };

    let mut comp_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(composer_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    comp_ui.set_clip_rect(composer_rect);

    let selected = panel_state.selected;
    let req = file.requests.get(selected);
    let active_env_vars = envs.variables(panel_state.environment.as_deref());
    let effective_vars = file.effective_variables(active_env_vars);
    let (url_preview, missing_vars) = req
        .map(|r| r.preview(&effective_vars))
        .unwrap_or_default();

    // --- Anchored Top Command Bar: [Method] [URL] [Env/Vars] [Send] ---
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(&mut comp_ui, |ui| {
            Row::new().show(ui, |ui| {
                let mut method = req.map_or(Method::Get, |r| r.method);
                let prev_method = method;
                let m_color = method_color(context, method);
                ui.add(
                    Select::with(&mut method, &Method::ALL, |m| m.as_str().into()).color(m_color),
                );
                if method != prev_method {
                    *pending_edit = Some(PendingEdit {
                        edit: http_file::edit_method(src, file, selected, method),
                        label: "Change Method",
                        typing: false,
                    });
                }

                let vars_count = file.variables.iter().filter(|v| v.enabled).count()
                    + active_env_vars.len();
                let env_label = env_pill_label(panel_state.environment.as_deref(), vars_count);
                let env_btn = if !missing_vars.is_empty() {
                    Button::new(&env_label)
                        .ghost()
                        .selected(view.show_vars)
                        .danger()
                } else {
                    Button::new(&env_label).ghost().selected(view.show_vars)
                };
                let cancel_btn = Button::new("Cancel");
                let send_w = cancel_btn.width_in(ui);
                let env_w = env_btn.width_in(ui);
                let spacing = ui.spacing().item_spacing.x;
                let url_w = (ui.available_width() - send_w - env_w - spacing * 2.0).max(80.0);

                let mut url = req.map(|r| r.url.clone()).unwrap_or_default();
                let prev_url = url.clone();
                let url_resp = ui.add(
                    TextField::new(&mut url)
                        .id(egui::Id::new((panel, "http-url", selected)))
                        .hint("https://api.example.com/path  or  paste curl")
                        .width(url_w),
                );
                if view.focus_url {
                    url_resp.request_focus();
                    view.focus_url = false;
                }
                if prev_url.contains("{{") {
                    let tip = if missing_vars.is_empty() {
                        format!("Resolves to {url_preview}")
                    } else {
                        format!(
                            "Resolves to {url_preview}\nUndefined: {}",
                            missing_vars.join(", ")
                        )
                    };
                    url_resp.clone().tip(tip);
                }
                if url != prev_url {
                    // Check if the user pasted a `curl ...` command!
                    if let Some(parsed) = curl::parse_curl(&url) {
                        *pending_edit = Some(PendingEdit {
                            edit: http_file::replace_request(
                                src,
                                file,
                                selected,
                                parsed.method,
                                &parsed.url,
                                &parsed.headers,
                                &parsed.body,
                            ),
                            label: "Paste cURL",
                            typing: false,
                        });
                    } else {
                        *pending_edit = Some(PendingEdit {
                            edit: http_file::edit_url(src, file, selected, &url),
                            label: "Edit URL",
                            typing: true,
                        });
                    }
                }
                let entered = url_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                let env_tip = if !missing_vars.is_empty() {
                    format!("Undefined variables: {}", missing_vars.join(", "))
                } else {
                    "Variables & Environments".to_owned()
                };
                if ui.add(env_btn).tip(env_tip).clicked() {
                    view.show_vars = !view.show_vars;
                }

                if sending {
                    if ui.add(cancel_btn).clicked() {
                        intents.push(Intent::Cancel(selected));
                    }
                } else if ui
                    .add(Button::new("Send").primary().min_width(send_w))
                    .tip(format!("Send ({})", send_shortcut()))
                    .clicked()
                    || entered
                {
                    intents.push(Intent::Send(selected));
                }
            });

            ui.add_space(Space::Xs.px(ui));

            // --- Compact Tab Row: Body · Params · Headers · Auth   [Rail] [+] [cURL] ---
            Row::new().show(ui, |ui| {
                let body_lbl = if req.is_some_and(|r| !r.body.is_empty()) {
                    "Body •".to_owned()
                } else {
                    "Body".to_owned()
                };
                let params_count = req.map_or(0, |r| {
                    r.params()
                        .iter()
                        .filter(|p| p.enabled && !p.name.trim().is_empty())
                        .count()
                });
                let params_lbl = match params_count {
                    0 => "Params".to_owned(),
                    n => format!("Params ({n})"),
                };
                let headers_count = req.map_or(0, |r| {
                    r.headers
                        .iter()
                        .filter(|h| h.enabled && !h.name.trim().is_empty())
                        .count()
                });
                let headers_lbl = match headers_count {
                    0 => "Headers".to_owned(),
                    n => format!("Headers ({n})"),
                };
                let auth_active = req.is_some_and(|r| Auth::from_headers(&r.headers) != Auth::None);
                let auth_lbl = if auth_active {
                    "Auth •".to_owned()
                } else {
                    "Auth".to_owned()
                };

                ui.add(Segmented::with(
                    &mut view.request_tab,
                    &[
                        RequestTab::Body,
                        RequestTab::Params,
                        RequestTab::Headers,
                        RequestTab::Auth,
                    ],
                    |tab| match tab {
                        RequestTab::Body => body_lbl.clone(),
                        RequestTab::Params => params_lbl.clone(),
                        RequestTab::Headers => headers_lbl.clone(),
                        RequestTab::Auth => auth_lbl.clone(),
                    },
                ));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(Button::icon_only(BuiltinIcon::Plus, "Add Request").ghost())
                        .tip("Add another request to this .http file")
                        .clicked()
                    {
                        intents.push(Intent::NewRequest);
                    }
                    if file.requests.len() > 1 || show_rail {
                        if ui
                            .add(
                                Button::icon_only(BuiltinIcon::PanelLeft, "Toggle Requests")
                                    .ghost()
                                    .selected(show_rail),
                            )
                            .tip("Show or hide requests list")
                            .clicked()
                        {
                            panel_state.sidebar_open = Some(!show_rail);
                        }
                    }
                    if req.is_some_and(|r| !r.url.trim().is_empty())
                        && ui
                            .add(Button::icon_only(BuiltinIcon::Terminal, "Copy as cURL").ghost())
                            .tip("Copy as cURL")
                            .clicked()
                    {
                        intents.push(Intent::CopyCurl(selected));
                    }
                });
            });
        });

    // Hairline separator between top bar and full-bleed tab canvas.
    let sep_y = comp_ui.cursor().top();
    comp_ui.painter().line_segment(
        [
            egui::pos2(composer_rect.left(), sep_y),
            egui::pos2(composer_rect.right(), sep_y),
        ],
        egui::Stroke::new(1.0, theme::color(context.theme.palette.border)),
    );
    comp_ui.add_space(1.0);

    // --- Full-Bleed Tab Canvas ---
    let canvas_rect = comp_ui.available_rect_before_wrap();
    match view.request_tab {
        RequestTab::Body => {
            draw_body_canvas(
                &mut comp_ui,
                context,
                panel,
                canvas_rect,
                src,
                file,
                selected,
                pending_edit,
            );
        }
        RequestTab::Params => {
            draw_params_tab(&mut comp_ui, panel, src, file, selected, pending_edit);
        }
        RequestTab::Headers => {
            draw_headers_tab(&mut comp_ui, panel, src, file, selected, view, pending_edit);
        }
        RequestTab::Auth => {
            draw_auth_tab(&mut comp_ui, src, file, selected, pending_edit);
        }
    }

    // Bottom-left pinned `Visual | Source` floating pill over the composer canvas.
    let mut frame = context.frame(&mut comp_ui);
    draw_mode_floating(&mut frame, panel, composer_rect, &mut panel_state.mode);
}

#[allow(clippy::too_many_arguments)]
fn draw_request_rail(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    file: &HttpFile,
    sending_flags: &[bool],
    panel_state: &mut HttpClientPanel,
    view: &mut HttpClientView,
    pending_edit: &mut Option<PendingEdit>,
    intents: &mut Vec<Intent>,
) {
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(8, 8))
        .show(ui, |ui| {
            Row::new().show(ui, |ui| {
                ui.add(Text::new("Requests").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(Button::icon_only(BuiltinIcon::Plus, "New Request").ghost())
                        .tip("Add request")
                        .clicked()
                    {
                        intents.push(Intent::NewRequest);
                    }
                });
            });
            ui.add_space(Space::Xs.px(ui));
            egui::ScrollArea::vertical()
                .id_salt("http-rail")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    for (idx, req) in file.requests.iter().enumerate() {
                        let selected = panel_state.selected == idx;
                        let busy = sending_flags.get(idx).copied().unwrap_or(false);

                        if let Some((rename_idx, ref mut name_buf)) = view.renaming
                            && rename_idx == idx
                        {
                            let resp = ui.add(
                                TextField::new(name_buf)
                                    .hint("Request name")
                                    .fill_width(),
                            );
                            let commit = resp.lost_focus()
                                || ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            if cancel {
                                view.renaming = None;
                            } else if commit {
                                let new_name = name_buf.clone();
                                view.renaming = None;
                                *pending_edit = Some(PendingEdit {
                                    edit: http_file::edit_name("", file, idx, &new_name),
                                    label: "Rename Request",
                                    typing: false,
                                });
                            }
                            continue;
                        }

                        let row = ListRow::new(req.label())
                            .selected(selected)
                            .busy(busy)
                            .tag(short(req.method), method_color(context, req.method), "PATCH");
                        let resp = ui.add(row);
                        if resp.clicked() {
                            panel_state.selected = idx;
                            view.history_index = 0;
                        }
                        if resp.double_clicked() {
                            view.renaming = Some((idx, req.name.clone()));
                        }
                        resp.context_menu_styled(|ui| {
                            if ui.add(MenuItem::new("Rename…")).clicked() {
                                view.renaming = Some((idx, req.name.clone()));
                            }
                            if ui.add(MenuItem::new("Duplicate")).clicked() {
                                intents.push(Intent::Duplicate(idx));
                            }
                            if ui.add(MenuItem::new("Copy as cURL")).clicked() {
                                intents.push(Intent::CopyCurl(idx));
                            }
                            if ui.add(MenuItem::new("Delete…").danger()).clicked() {
                                view.confirm_delete = Some(idx);
                            }
                        });
                        if view.confirm_delete == Some(idx) {
                            Row::new().gap(Space::Xs).show(ui, |ui| {
                                ui.add(Text::new("Delete?").muted());
                                if ui.add(Button::new("Delete").danger()).clicked() {
                                    intents.push(Intent::Delete(idx));
                                    view.confirm_delete = None;
                                }
                                if ui.add(Button::new("Cancel")).clicked() {
                                    view.confirm_delete = None;
                                }
                            });
                        }
                    }
                });
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_body_canvas(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    canvas_rect: egui::Rect,
    src: &str,
    file: &HttpFile,
    selected: usize,
    pending_edit: &mut Option<PendingEdit>,
) {
    let req = file.requests.get(selected);
    let mut body = req.map(|r| r.body.clone()).unwrap_or_default();
    let prev_body = body.clone();
    let mut kind = req
        .map(|r| BodyKind::detect(&r.headers, &r.body))
        .unwrap_or(BodyKind::Json);
    let prev_kind = kind;

    egui::ScrollArea::vertical()
        .id_salt((panel, "http-body-scroll", selected))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: 12,
                    right: 12,
                    top: 10,
                    bottom: 48,
                })
                .show(ui, |ui| {
                    ui.add(
                        TextArea::new(&mut body)
                            .id(egui::Id::new((panel, "http-body-text", selected)))
                            .hint("Request body (JSON, XML, form, text…)")
                            .plain()
                            .keeps_tab()
                            .fill_width()
                            .fill_height(),
                    );
                });
        });

    if body != prev_body {
        *pending_edit = Some(PendingEdit {
            edit: http_file::edit_body(src, file, selected, &body),
            label: "Edit Body",
            typing: true,
        });
    }

    // Bottom-right floating bar: Body Content-Type + Format JSON.
    let mut frame = context.frame(ui);
    Floating::new(
        egui::Id::new((panel, "http-body-tools")),
        canvas_rect,
        egui::Align2::RIGHT_BOTTOM,
    )
    .shown(true)
    .show(&mut frame, |f| {
        f.ui.add(Select::with(&mut kind, &BodyKind::ALL, |k| {
            k.label().into()
        }));
        if kind != prev_kind {
            *pending_edit = Some(PendingEdit {
                edit: http_file::upsert_header(
                    src,
                    file,
                    selected,
                    "Content-Type",
                    kind.content_type(),
                ),
                label: "Set Content-Type",
                typing: false,
            });
        }
        if kind == BodyKind::Json && !prev_body.trim().is_empty() {
            f.ui.add(Separator::new());
            if f.ui
                .add(Button::new("Format").ghost())
                .tip("Pretty-print JSON body")
                .clicked()
                && let Some(formatted) = json::pretty(prev_body.as_bytes())
                && formatted != prev_body
            {
                *pending_edit = Some(PendingEdit {
                    edit: http_file::edit_body(src, file, selected, &formatted),
                    label: "Format JSON",
                    typing: false,
                });
            }
        }
    });
}

fn draw_params_tab(
    ui: &mut egui::Ui,
    panel: Entity,
    src: &str,
    file: &HttpFile,
    selected: usize,
    pending_edit: &mut Option<PendingEdit>,
) {
    let mut params = file
        .requests
        .get(selected)
        .map(HttpRequest::params)
        .unwrap_or_default();
    let prev = params.clone();

    egui::ScrollArea::vertical()
        .id_salt((panel, "http-params-scroll", selected))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: 10,
                    right: 10,
                    top: 10,
                    bottom: 48,
                })
                .show(ui, |ui| {
                    let mut remove = None;
                    for (idx, field) in params.iter_mut().enumerate() {
                        ui.push_id(("param", selected, idx), |ui| {
                            Row::new().show(ui, |ui| {
                                ui.add(Checkbox::new(&mut field.enabled, ""))
                                    .tip("Include parameter");
                                let rm = Button::icon_only(BuiltinIcon::Close, "Remove").ghost();
                                let spacing = ui.spacing().item_spacing.x;
                                let room =
                                    (ui.available_width() - rm.width_in(ui) - spacing * 2.0)
                                        .max(80.0);
                                let unused = !field.enabled;
                                ui.add(
                                    TextField::new(&mut field.name)
                                        .id(egui::Id::new((panel, "param-name", selected, idx)))
                                        .hint("Name")
                                        .muted(unused)
                                        .width(room * 0.4),
                                );
                                ui.add(
                                    TextField::new(&mut field.value)
                                        .id(egui::Id::new((panel, "param-val", selected, idx)))
                                        .hint("Value")
                                        .muted(unused)
                                        .width(room * 0.6),
                                );
                                if ui.add(rm).tip("Remove").clicked() {
                                    remove = Some(idx);
                                }
                            });
                        });
                    }
                    if let Some(idx) = remove {
                        params.remove(idx);
                    }

                    // Live ghost row at the bottom: typing creates a real param seamlessly!
                    let ghost_idx = params.len();
                    let mut ghost_name = String::new();
                    let mut ghost_val = String::new();
                    ui.push_id(("param-ghost", selected, ghost_idx), |ui| {
                        Row::new().show(ui, |ui| {
                            let mut checked = true;
                            ui.add_enabled(false, Checkbox::new(&mut checked, ""));
                            let rm_w =
                                Button::icon_only(BuiltinIcon::Close, "Remove").ghost().width_in(ui);
                            let spacing = ui.spacing().item_spacing.x;
                            let room = (ui.available_width() - rm_w - spacing * 2.0).max(80.0);
                            ui.add(
                                TextField::new(&mut ghost_name)
                                    .id(egui::Id::new((panel, "param-name", selected, ghost_idx)))
                                    .hint("Add parameter…")
                                    .width(room * 0.4),
                            );
                            ui.add(
                                TextField::new(&mut ghost_val)
                                    .id(egui::Id::new((panel, "param-val", selected, ghost_idx)))
                                    .hint("Value")
                                    .width(room * 0.6),
                            );
                        });
                    });
                    if !ghost_name.is_empty() || !ghost_val.is_empty() {
                        params.push(Field::new(ghost_name, ghost_val));
                    }
                });
        });

    if params != prev {
        *pending_edit = Some(PendingEdit {
            edit: http_file::edit_params(src, file, selected, &params),
            label: "Edit Params",
            typing: true,
        });
    }
}

fn draw_headers_tab(
    ui: &mut egui::Ui,
    panel: Entity,
    src: &str,
    file: &HttpFile,
    selected: usize,
    view: &mut HttpClientView,
    pending_edit: &mut Option<PendingEdit>,
) {
    let headers = file
        .requests
        .get(selected)
        .map(|r| r.headers.as_slice())
        .unwrap_or(&[]);

    egui::ScrollArea::vertical()
        .id_salt((panel, "http-headers-scroll", selected))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: 10,
                    right: 10,
                    top: 10,
                    bottom: 48,
                })
                .show(ui, |ui| {
                    for (idx, h) in headers.iter().enumerate() {
                        let mut enabled = h.enabled;
                        let is_empty_draft = view
                            .empty_header
                            .as_ref()
                            .is_some_and(|(r, hi, _)| *r == selected && *hi == idx);
                        let mut name = if is_empty_draft {
                            String::new()
                        } else {
                            h.name.clone()
                        };
                        let mut value = if is_empty_draft {
                            view.empty_header
                                .as_ref()
                                .map(|(_, _, v)| v.clone())
                                .unwrap_or_else(|| h.value.clone())
                        } else {
                            h.value.clone()
                        };
                        let prev_enabled = enabled;
                        let prev_name = name.clone();
                        let prev_value = value.clone();

                        ui.push_id(("header", selected, idx), |ui| {
                            Row::new().show(ui, |ui| {
                                ui.add(Checkbox::new(&mut enabled, ""))
                                    .tip("Include header (unchecking comments it out)");
                                let rm = Button::icon_only(BuiltinIcon::Close, "Remove").ghost();
                                let spacing = ui.spacing().item_spacing.x;
                                let room =
                                    (ui.available_width() - rm.width_in(ui) - spacing * 2.0)
                                        .max(80.0);
                                let unused = !enabled;
                                let name_resp = ui.add(
                                    TextField::new(&mut name)
                                        .id(egui::Id::new((panel, "header-name", selected, idx)))
                                        .hint("Header")
                                        .muted(unused)
                                        .width(room * 0.4),
                                );
                                let val_resp = ui.add(
                                    TextField::new(&mut value)
                                        .id(egui::Id::new((panel, "header-val", selected, idx)))
                                        .hint("Value")
                                        .muted(unused)
                                        .width(room * 0.6),
                                );
                                if ui.add(rm).tip("Remove").clicked() {
                                    view.empty_header = None;
                                    if let Some(edit) = http_file::remove_header(file, selected, idx)
                                    {
                                        *pending_edit = Some(PendingEdit {
                                            edit,
                                            label: "Remove Header",
                                            typing: false,
                                        });
                                    }
                                    return;
                                }
                                if enabled != prev_enabled
                                    || name != prev_name
                                    || value != prev_value
                                {
                                    if name.trim().is_empty() {
                                        view.empty_header = Some((selected, idx, value.clone()));
                                    } else {
                                        view.empty_header = None;
                                        if let Some(edit) = http_file::edit_header(
                                            file,
                                            selected,
                                            idx,
                                            enabled,
                                            name.trim(),
                                            &value,
                                        ) {
                                            *pending_edit = Some(PendingEdit {
                                                edit,
                                                label: "Edit Header",
                                                typing: enabled == prev_enabled,
                                            });
                                        }
                                    }
                                } else if is_empty_draft
                                    && !name_resp.has_focus()
                                    && !val_resp.has_focus()
                                {
                                    view.empty_header = None;
                                }
                            });
                        });
                    }

                    // Live ghost row: typing adds a real header line in `.http`.
                    let ghost_idx = headers.len();
                    let mut ghost_name = String::new();
                    let mut ghost_val = String::new();
                    ui.push_id(("header-ghost", selected, ghost_idx), |ui| {
                        Row::new().show(ui, |ui| {
                            let mut checked = true;
                            ui.add_enabled(false, Checkbox::new(&mut checked, ""));
                            let rm_w =
                                Button::icon_only(BuiltinIcon::Close, "Remove").ghost().width_in(ui);
                            let spacing = ui.spacing().item_spacing.x;
                            let room = (ui.available_width() - rm_w - spacing * 2.0).max(80.0);
                            ui.add(
                                TextField::new(&mut ghost_name)
                                    .id(egui::Id::new((panel, "header-name", selected, ghost_idx)))
                                    .hint("Add header…")
                                    .width(room * 0.4),
                            );
                            ui.add(
                                TextField::new(&mut ghost_val)
                                    .id(egui::Id::new((panel, "header-val", selected, ghost_idx)))
                                    .hint("Value")
                                    .width(room * 0.6),
                            );
                        });
                    });
                    if !ghost_name.trim().is_empty() {
                        *pending_edit = Some(PendingEdit {
                            edit: http_file::add_header(
                                src,
                                file,
                                selected,
                                ghost_name.trim(),
                                &ghost_val,
                            ),
                            label: "Add Header",
                            typing: true,
                        });
                    }
                });
        });
}

fn draw_auth_tab(
    ui: &mut egui::Ui,
    src: &str,
    file: &HttpFile,
    selected: usize,
    pending_edit: &mut Option<PendingEdit>,
) {
    let current = file
        .requests
        .get(selected)
        .map(|r| Auth::from_headers(&r.headers))
        .unwrap_or_default();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AuthChoice {
        None,
        Bearer,
        Basic,
    }
    let mut choice = match &current {
        Auth::None => AuthChoice::None,
        Auth::Bearer(_) => AuthChoice::Bearer,
        Auth::Basic { .. } => AuthChoice::Basic,
        Auth::Custom(_) => AuthChoice::Bearer,
    };
    let prev_choice = choice;

    egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: 12,
            right: 12,
            top: 12,
            bottom: 48,
        })
        .show(ui, |ui| {
            ui.add(Segmented::with(
                &mut choice,
                &[AuthChoice::None, AuthChoice::Bearer, AuthChoice::Basic],
                |c| match c {
                    AuthChoice::None => "None".into(),
                    AuthChoice::Bearer => "Bearer".into(),
                    AuthChoice::Basic => "Basic".into(),
                },
            ));
            ui.add_space(Space::Sm.px(ui));

            if choice != prev_choice {
                match choice {
                    AuthChoice::None => {
                        if let Some(edit) =
                            http_file::remove_header_by_name(file, selected, "Authorization")
                        {
                            *pending_edit = Some(PendingEdit {
                                edit,
                                label: "Remove Auth",
                                typing: false,
                            });
                        }
                    }
                    AuthChoice::Bearer => {
                        *pending_edit = Some(PendingEdit {
                            edit: http_file::upsert_header(
                                src,
                                file,
                                selected,
                                "Authorization",
                                "Bearer ",
                            ),
                            label: "Set Bearer Auth",
                            typing: false,
                        });
                    }
                    AuthChoice::Basic => {
                        let val = Auth::Basic {
                            username: String::new(),
                            password: String::new(),
                        }
                        .to_header_value()
                        .unwrap();
                        *pending_edit = Some(PendingEdit {
                            edit: http_file::upsert_header(
                                src,
                                file,
                                selected,
                                "Authorization",
                                &val,
                            ),
                            label: "Set Basic Auth",
                            typing: false,
                        });
                    }
                }
                return;
            }

            match current {
                Auth::None => {
                    ui.add(
                        Text::new(
                            "Writes a standard Authorization header directly into your .http file.",
                        )
                        .muted(),
                    );
                }
                Auth::Bearer(mut token) => {
                    let prev = token.clone();
                    ui.add(Text::small("Token").muted());
                    ui.add(
                        TextField::new(&mut token)
                            .hint("{{token}}  or  paste bearer token")
                            .fill_width(),
                    );
                    if token != prev {
                        let val = Auth::Bearer(token).to_header_value().unwrap();
                        *pending_edit = Some(PendingEdit {
                            edit: http_file::upsert_header(
                                src,
                                file,
                                selected,
                                "Authorization",
                                &val,
                            ),
                            label: "Edit Bearer Token",
                            typing: true,
                        });
                    }
                }
                Auth::Basic {
                    mut username,
                    mut password,
                } => {
                    let prev_u = username.clone();
                    let prev_p = password.clone();
                    ui.add(Text::small("Username").muted());
                    ui.add(TextField::new(&mut username).hint("Username").fill_width());
                    ui.add_space(Space::Xs.px(ui));
                    ui.add(Text::small("Password").muted());
                    ui.add(TextField::new(&mut password).hint("Password").fill_width());
                    if username != prev_u || password != prev_p {
                        let val = Auth::Basic { username, password }
                            .to_header_value()
                            .unwrap();
                        *pending_edit = Some(PendingEdit {
                            edit: http_file::upsert_header(
                                src,
                                file,
                                selected,
                                "Authorization",
                                &val,
                            ),
                            label: "Edit Basic Auth",
                            typing: true,
                        });
                    }
                }
                Auth::Custom(raw) => {
                    ui.add(Text::new(format!("Custom Authorization header: {raw}")).muted());
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_vars_popover(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    request_rect: egui::Rect,
    src: &str,
    file: &HttpFile,
    envs: &Environments,
    panel_state: &mut HttpClientPanel,
    view: &mut HttpClientView,
    pending_edit: &mut Option<PendingEdit>,
    intents: &mut Vec<Intent>,
) {
    let ctx = ui.ctx().clone();
    let p = &context.theme.palette;
    let mut fill = p.panel_background;
    fill[3] = 1.0;
    let fill = theme::color(fill);
    let stroke = egui::Stroke::new(1.0, theme::color(p.border));
    let popover_w = (request_rect.width() - 24.0).clamp(240.0, 420.0);
    let anchor_pos = if panel_state.mode == ClientMode::Visual {
        egui::pos2(request_rect.right() - 10.0, request_rect.top() + 44.0)
    } else {
        egui::pos2(request_rect.right() - 10.0, request_rect.bottom() - 48.0)
    };
    let pivot = if panel_state.mode == ClientMode::Visual {
        egui::Align2::RIGHT_TOP
    } else {
        egui::Align2::RIGHT_BOTTOM
    };

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        view.show_vars = false;
        return;
    }

    egui::Area::new(egui::Id::new((panel, "http-vars-popover")))
        .order(egui::Order::Foreground)
        .pivot(pivot)
        .fixed_pos(anchor_pos)
        .constrain_to(request_rect.shrink(6.0))
        .show(&ctx, |ui| {
            egui::Frame::new()
                .fill(fill)
                .stroke(stroke)
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(10))
                .shadow(egui::Shadow {
                    offset: [0, 4],
                    blur: 14,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(55),
                })
                .show(ui, |ui| {
                    ui.set_width(popover_w);
                    Row::new().show(ui, |ui| {
                        ui.add(Text::new("Variables & Environments").strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(Button::icon_only(BuiltinIcon::Close, "Close").ghost())
                                .clicked()
                            {
                                view.show_vars = false;
                            }
                        });
                    });
                    ui.add_space(Space::Xs.px(ui));

                    // Environment selector (if `http-client.env.json` exists).
                    let env_names = envs.names();
                    if !env_names.is_empty() {
                        let mut choices: Vec<Option<String>> = vec![None];
                        choices.extend(env_names.into_iter().map(Some));
                        Row::new().show(ui, |ui| {
                            ui.add(Text::small("Environment").muted());
                            ui.add(Select::with(
                                &mut panel_state.environment,
                                &choices,
                                |choice| match choice {
                                    None => "None (file only)".into(),
                                    Some(name) => name.clone(),
                                },
                            ));
                            if let Some(path) =
                                envs.shared_path.as_ref().or(envs.private_path.as_ref())
                                && ui
                                    .add(Button::new("Edit env").ghost())
                                    .tip(format!("Open {}", path.display()))
                                    .clicked()
                            {
                                intents.push(Intent::OpenEnvFile(path.clone()));
                                view.show_vars = false;
                            }
                        });

                        let active_env_vars =
                            envs.variables(panel_state.environment.as_deref());
                        if !active_env_vars.is_empty() {
                            ui.add_space(Space::Xs.px(ui));
                            for field in active_env_vars {
                                Row::new().show(ui, |ui| {
                                    ui.add(Text::small(&field.name).strong());
                                    ui.add(Text::small(&field.value).muted().truncate());
                                });
                            }
                        }
                        ui.add_space(Space::Xs.px(ui));
                        ui.separator();
                        ui.add_space(Space::Xs.px(ui));
                    } else {
                        ui.add(
                            Text::small(
                                "Add http-client.env.json in your project for shared environments.",
                            )
                            .muted(),
                        );
                        ui.add_space(Space::Xs.px(ui));
                    }

                    // File-level `@var = value` declarations.
                    ui.add(Text::small("File variables (@name = value)").muted());
                    ui.add_space(Space::Xs.px(ui));
                    egui::ScrollArea::vertical()
                        .id_salt((panel, "http-vars-list"))
                        .max_height(200.0)
                        .show(ui, |ui| {
                            for (idx, v) in file.variables.iter().enumerate() {
                                let mut enabled = v.enabled;
                                let is_empty_draft = view
                                    .empty_var
                                    .as_ref()
                                    .is_some_and(|(vi, _)| *vi == idx);
                                let mut name = if is_empty_draft {
                                    String::new()
                                } else {
                                    v.name.clone()
                                };
                                let mut value = if is_empty_draft {
                                    view.empty_var
                                        .as_ref()
                                        .map(|(_, val)| val.clone())
                                        .unwrap_or_else(|| v.value.clone())
                                } else {
                                    v.value.clone()
                                };
                                let prev_enabled = enabled;
                                let prev_name = name.clone();
                                let prev_value = value.clone();

                                ui.push_id(("var", idx), |ui| {
                                    Row::new().show(ui, |ui| {
                                        ui.add(Checkbox::new(&mut enabled, ""));
                                        let rm =
                                            Button::icon_only(BuiltinIcon::Close, "Remove").ghost();
                                        let spacing = ui.spacing().item_spacing.x;
                                        let room = (ui.available_width()
                                            - rm.width_in(ui)
                                            - spacing * 2.0)
                                            .max(80.0);
                                        let nr = ui.add(
                                            TextField::new(&mut name)
                                                .id(egui::Id::new((panel, "var-name", idx)))
                                                .hint("name")
                                                .muted(!enabled)
                                                .width(room * 0.4),
                                        );
                                        let vr = ui.add(
                                            TextField::new(&mut value)
                                                .id(egui::Id::new((panel, "var-val", idx)))
                                                .hint("value")
                                                .muted(!enabled)
                                                .width(room * 0.6),
                                        );
                                        if ui.add(rm).tip("Remove").clicked() {
                                            view.empty_var = None;
                                            if let Some(edit) = http_file::remove_var(file, idx) {
                                                *pending_edit = Some(PendingEdit {
                                                    edit,
                                                    label: "Remove Variable",
                                                    typing: false,
                                                });
                                            }
                                            return;
                                        }
                                        if enabled != prev_enabled
                                            || name != prev_name
                                            || value != prev_value
                                        {
                                            if name.trim().is_empty() {
                                                view.empty_var = Some((idx, value.clone()));
                                            } else {
                                                view.empty_var = None;
                                                if let Some(edit) = http_file::edit_var(
                                                    file,
                                                    idx,
                                                    enabled,
                                                    name.trim(),
                                                    &value,
                                                ) {
                                                    *pending_edit = Some(PendingEdit {
                                                        edit,
                                                        label: "Edit Variable",
                                                        typing: enabled == prev_enabled,
                                                    });
                                                }
                                            }
                                        } else if is_empty_draft
                                            && !nr.has_focus()
                                            && !vr.has_focus()
                                        {
                                            view.empty_var = None;
                                        }
                                    });
                                });
                            }

                            // Ghost row to add a new `@var = value`.
                            let ghost_idx = file.variables.len();
                            let mut ghost_name = String::new();
                            let mut ghost_val = String::new();
                            ui.push_id(("var-ghost", ghost_idx), |ui| {
                                Row::new().show(ui, |ui| {
                                    let mut checked = true;
                                    ui.add_enabled(false, Checkbox::new(&mut checked, ""));
                                    let rm_w = Button::icon_only(BuiltinIcon::Close, "Remove")
                                        .ghost()
                                        .width_in(ui);
                                    let spacing = ui.spacing().item_spacing.x;
                                    let room =
                                        (ui.available_width() - rm_w - spacing * 2.0).max(80.0);
                                    ui.add(
                                        TextField::new(&mut ghost_name)
                                            .id(egui::Id::new((panel, "var-name", ghost_idx)))
                                            .hint("Add variable…")
                                            .width(room * 0.4),
                                    );
                                    ui.add(
                                        TextField::new(&mut ghost_val)
                                            .id(egui::Id::new((panel, "var-val", ghost_idx)))
                                            .hint("value")
                                            .width(room * 0.6),
                                    );
                                });
                            });
                            if !ghost_name.trim().is_empty() {
                                *pending_edit = Some(PendingEdit {
                                    edit: http_file::add_var(
                                        src,
                                        file,
                                        ghost_name.trim(),
                                        &ghost_val,
                                    ),
                                    label: "Add Variable",
                                    typing: true,
                                });
                            }
                        });
                });
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_response_pane(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    response_rect: egui::Rect,
    doc_id: DocumentId,
    selected: usize,
    exchanges: &Exchanges,
    view: &mut HttpClientView,
    intents: &mut Vec<Intent>,
) {
    let slot = exchanges.entry(doc_id, selected);
    if let Some(in_flight) = slot.and_then(|s| s.sending.as_ref()) {
        ui.centered_and_justified(|ui| {
            ui.vertical_centered(|ui| {
                Row::new().show(ui, |ui| {
                    ui.add(Spinner::new());
                    ui.add(Text::new(format!(
                        "Sending… {:.1} s",
                        in_flight.started.elapsed().as_secs_f32()
                    )));
                    if ui.add(Button::new("Cancel").ghost()).clicked() {
                        intents.push(Intent::Cancel(selected));
                    }
                });
            });
        });
        return;
    }

    let Some(history) = slot.map(|s| &s.history).filter(|h| !h.is_empty()) else {
        ui.centered_and_justified(|ui| {
            ui.vertical_centered(|ui| {
                ui.add(
                    Text::new(format!("Send the request ({}) to see its response.", send_shortcut()))
                        .muted(),
                );
                ui.add_space(Space::Xs.px(ui));
                ui.add(
                    Text::small("Tip: paste a curl command into the URL bar to import it.").muted(),
                );
            });
        });
        return;
    };

    let history_idx = view.history_index.min(history.len() - 1);
    view.history_index = history_idx;
    let entry = &history[history_idx];

    match &entry.result {
        Err(error) => {
            egui::Frame::NONE
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    let title = match error {
                        Error::Cancelled => Text::new("Cancelled").muted(),
                        Error::TimedOut => Text::new("Timed out").tone(Tone::Error),
                        Error::Invalid(_) => Text::new("Couldn't send the request").tone(Tone::Error),
                        Error::Failed(_) => Text::new("The request failed").tone(Tone::Error),
                    };
                    ui.add(title.strong());
                    if let Error::Invalid(why) | Error::Failed(why) = error {
                        ui.add_space(Space::Xs.px(ui));
                        ui.add(Text::new(why).wrap());
                        if why.starts_with("Unknown variable") {
                            ui.add_space(Space::Sm.px(ui));
                            if ui.add(Button::new("Open Variables")).clicked() {
                                view.show_vars = true;
                            }
                        }
                    }
                });
            return;
        }
        Ok(received) => {
            draw_received_response(
                ui,
                context,
                panel,
                response_rect,
                received,
                history.len(),
                view,
                intents,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_received_response(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    response_rect: egui::Rect,
    received: &Received,
    history_len: usize,
    view: &mut HttpClientView,
    intents: &mut Vec<Intent>,
) {
    let response = &received.response;
    let is_image_or_binary = view.response_tab == ResponseTab::Body
        && received.text.is_none()
        && !response.body.is_empty();

    // --- Full-Bleed Response Canvas ---
    match view.response_tab {
        ResponseTab::Body => {
            draw_response_body(ui, context, received, view);
        }
        ResponseTab::Headers => {
            egui::ScrollArea::vertical()
                .id_salt((panel, "response-headers"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: 12,
                            right: 12,
                            top: 10,
                            bottom: 52,
                        })
                        .show(ui, |ui| {
                            ui.add(Text::small(&response.url).muted().truncate());
                            ui.add_space(Space::Xs.px(ui));
                            Table::new("response-headers")
                                .columns(2)
                                .striped()
                                .show(ui, |table| {
                                    for (name, value) in &response.headers {
                                        table.row(|ui| {
                                            ui.add(Text::new(name).strong());
                                            ui.add(Text::new(value).wrap());
                                        });
                                    }
                                });
                        });
                });
        }
    }

    // --- Floating Status & Body/Headers Pill (Pinned) ---
    // For ImageView / HexViewer, anchor at LEFT_TOP so we stay clear of their
    // own bottom / right-top floating controls.
    let status_anchor = if is_image_or_binary {
        egui::Align2::LEFT_TOP
    } else {
        egui::Align2::LEFT_BOTTOM
    };
    let status_tone = match response.status {
        200..=299 => Tone::Success,
        300..=399 => Tone::Accent,
        400..=499 => Tone::Warning,
        _ => Tone::Error,
    };

    let mut frame = context.frame(ui);
    Floating::new(
        egui::Id::new((panel, "http-response-status")),
        response_rect,
        status_anchor,
    )
    .shown(true)
    .show(&mut frame, |f| {
        f.ui.add(
            Text::new(format!(
                "{} {}",
                response.status,
                response.reason.unwrap_or("")
            ))
            .strong()
            .tone(status_tone),
        )
        .tip(&response.url);

        f.ui.add(
            Text::small(format!(
                "{} · {}",
                duration(response.elapsed),
                size(response.body.len())
            ))
            .muted(),
        );

        if response.truncated {
            f.ui.add(Text::small("Cut short").tone(Tone::Warning))
                .tip("The body was longer than 16 MB and was truncated.");
        }

        if history_len > 1 {
            f.ui.add(Separator::new());
            let mut idx = view.history_index;
            let choices: Vec<usize> = (0..history_len).collect();
            f.ui.add(Select::with(&mut idx, &choices, |&i| {
                if i == 0 {
                    "Latest".into()
                } else {
                    format!("-{i}")
                }
            }));
            view.history_index = idx;
        }

        f.ui.add(Separator::new());
        let headers_lbl = format!("Headers ({})", response.headers.len());
        f.ui.add(Segmented::with(
            &mut view.response_tab,
            &[ResponseTab::Body, ResponseTab::Headers],
            |tab| match tab {
                ResponseTab::Body => "Body".to_owned(),
                ResponseTab::Headers => headers_lbl.clone(),
            },
        ));
    });

    // --- Floating Response Actions (Top-Right, Text/JSON Bodies) ---
    if view.response_tab == ResponseTab::Body && received.text.is_some() {
        Floating::new(
            egui::Id::new((panel, "http-response-actions")),
            response_rect,
            egui::Align2::RIGHT_TOP,
        )
        .shown(true)
        .show(&mut frame, |f| {
            if received.pretty.is_some() {
                let mut modes = vec![JsonMode::Indented, JsonMode::Raw];
                if received.tree.is_some() {
                    modes.push(JsonMode::Tree);
                }
                f.ui.add(Segmented::with(&mut view.json, &modes, |mode| {
                    match mode {
                        JsonMode::Indented => "JSON",
                        JsonMode::Raw => "Raw",
                        JsonMode::Tree => "Tree",
                    }
                    .into()
                }));
                f.ui.add(Separator::new());
            }

            let is_tree = view.json == JsonMode::Tree && received.tree.is_some();
            if !is_tree {
                if f.ui
                    .add(Button::new("Wrap").ghost().selected(!view.no_wrap))
                    .tip("Wrap long lines")
                    .clicked()
                {
                    view.no_wrap = !view.no_wrap;
                }
            }

            if f.ui
                .add(Button::new("Copy").ghost())
                .tip("Copy shown body")
                .clicked()
            {
                let indented = view.json != JsonMode::Raw;
                let shown = match (&received.pretty, &received.text) {
                    (Some(pretty), _) if indented => Some(pretty),
                    (_, text) => text.as_ref(),
                };
                if let Some(shown) = shown {
                    f.ui.ctx().copy_text(shown.text.clone());
                }
            }

            if f.floating_button(BuiltinIcon::Save, "Save Response Body")
                .clicked()
            {
                intents.push(Intent::SaveResponse {
                    bytes: response.body.clone(),
                    suggested_name: suggested_filename(received),
                });
            }
        });
    }
}

fn draw_response_body(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    received: &Received,
    view: &mut HttpClientView,
) {
    let response = &received.response;
    if response.body.is_empty() {
        ui.centered_and_justified(|ui| ui.add(Text::new("No body").muted()));
        return;
    }

    if view.json == JsonMode::Tree
        && let Some(value) = &received.tree
    {
        let current = view
            .tree
            .as_ref()
            .is_some_and(|(serial, _)| *serial == received.serial);
        if !current {
            view.tree = Some((received.serial, DataTree::new(value.clone())));
        }
        if let Some((_, tree)) = &mut view.tree {
            egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: 8,
                    right: 8,
                    top: 38,
                    bottom: 44,
                })
                .show(ui, |ui| {
                    ui.push_id(received.serial, |ui| tree.show(ui, context));
                });
        }
        return;
    }

    let pretty = view.json != JsonMode::Raw && received.pretty.is_some();
    let shown = match (&received.pretty, &received.text) {
        (Some(indented), _) if pretty => indented,
        (_, Some(text)) => text,
        _ if matches!(received.image, Some(Ok(_))) => {
            let Some(Ok(picture)) = &received.image else {
                return;
            };
            let current = view
                .image
                .as_ref()
                .is_some_and(|(serial, _)| *serial == received.serial);
            if !current {
                view.image = Some((received.serial, ImageView::default()));
            }
            if let Some((_, image)) = &mut view.image {
                ui.push_id(received.serial, |ui| {
                    image.show(ui, context, picture, false)
                });
            }
            return;
        }
        _ => {
            let kind = match &received.image {
                Some(Err(why)) => format!("Image that couldn't be read ({why})"),
                _ => "Binary body".to_owned(),
            };
            let media = received
                .content
                .media_type
                .as_deref()
                .unwrap_or("unknown type");
            egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: 12,
                    right: 12,
                    top: 44,
                    bottom: 4,
                })
                .show(ui, |ui| {
                    ui.add(
                        Text::small(format!("{kind}: {} ({media})", size(response.body.len())))
                            .muted(),
                    );
                });
            let current = view
                .hex
                .as_ref()
                .is_some_and(|(serial, _)| *serial == received.serial);
            if !current {
                view.hex = Some((received.serial, HexViewer::default()));
            }
            if let Some((_, hex)) = &mut view.hex {
                ui.push_id(received.serial, |ui| {
                    hex.show(ui, context, &response.body, false)
                });
            }
            return;
        }
    };

    // Show quiet diagnostic notes only when applicable (clipped / charset / replacement).
    let has_notes =
        shown.clipped || received.content.charset.is_some() || received.content.replaced;
    if has_notes {
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 12,
                right: 12,
                top: 8,
                bottom: 0,
            })
            .show(ui, |ui| {
                let note = |ui: &mut egui::Ui, text: String, warning: bool| {
                    let text = Text::small(text);
                    ui.add(if warning {
                        text.tone(Tone::Warning)
                    } else {
                        text.muted()
                    });
                };
                if shown.clipped {
                    note(ui, format!("Showing the first {}", size(SHOWN)), true);
                }
                if let Some(charset) = received.content.charset {
                    note(ui, format!("Decoded from {charset}"), false);
                }
                if received.content.replaced {
                    note(
                        ui,
                        "Some bytes weren't valid in its charset and show as \u{fffd}".into(),
                        true,
                    );
                }
            });
    }

    let language = if pretty {
        Some("json")
    } else {
        match received.content.kind {
            Kind::Text { language } => language,
            _ => None,
        }
    };
    let current = view
        .body
        .as_ref()
        .is_some_and(|body| body.serial == received.serial && body.pretty == pretty);
    if !current {
        let code = CodeView::new(shown.text.clone());
        view.body = Some(BodyView {
            serial: received.serial,
            pretty,
            view: match language {
                Some(lang) => code.language(lang),
                None => code,
            },
        });
    }
    if let Some(body) = &mut view.body {
        body.view.wrap = !view.no_wrap;
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: if has_notes { 4 } else { 8 },
                bottom: 44,
            })
            .show(ui, |ui| {
                ui.push_id(received.serial, |ui| body.view.show(ui, context));
            });
    }
}

fn env_pill_label(env: Option<&str>, vars_count: usize) -> String {
    match (env, vars_count) {
        (Some(name), _) => format!("{name} ▾"),
        (None, 0) => "{{}}".to_owned(),
        (None, n) => format!("{{{{ {n} }}}}"),
    }
}

fn suggested_filename(received: &Received) -> String {
    let ext = match received.content.kind {
        Kind::Text {
            language: Some(lang),
        } => match lang {
            "json" => "json",
            "html" => "html",
            "xml" => "xml",
            "yaml" => "yaml",
            "css" => "css",
            "javascript" => "js",
            _ => "txt",
        },
        Kind::Text { language: None } => "txt",
        Kind::Image => match received.content.media_type.as_deref() {
            Some("image/jpeg") => "jpg",
            Some("image/gif") => "gif",
            Some("image/webp") => "webp",
            Some("image/svg+xml") => "svg",
            _ => "png",
        },
        Kind::Binary => "bin",
    };
    format!("response.{ext}")
}

fn send_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘↵"
    } else {
        "Ctrl+Enter"
    }
}

fn short(method: Method) -> &'static str {
    match method {
        Method::Delete => "DEL",
        Method::Options => "OPT",
        other => other.as_str(),
    }
}

fn method_color(context: &UiContext<'_>, method: Method) -> egui::Color32 {
    let p = &context.theme.palette;
    theme::color(match method {
        Method::Get => p.success,
        Method::Post => p.warning,
        Method::Put | Method::Patch => p.accent,
        Method::Delete => p.error,
        Method::Head | Method::Options => p.muted,
    })
}

pub(crate) fn duration(elapsed: Duration) -> String {
    match elapsed.as_millis() {
        ms @ 0..1000 => format!("{ms} ms"),
        _ => format!("{:.2} s", elapsed.as_secs_f64()),
    }
}

pub(crate) fn size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn settle(app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            app.update();
            if !app.world().resource::<Exchanges>().any_sending() || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn intend(app: &mut App, panel: Entity, intent: Intent) {
        app.world_mut()
            .resource_mut::<Intents>()
            .0
            .push((panel, intent));
    }

    pub(crate) use super::Intent as TestIntent;
}
