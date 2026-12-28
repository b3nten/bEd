//! Celeste chat in bEd: a panel listing the sessions in the open folder's
//! Celeste workspace, and independent panels sharing one live state per thread.
//!
//! The panels draw from [`ChatState`] and [`CelesteListState`], and queue
//! intents applied in [`drive`] (before panels draw each frame). A Celeste
//! worker thread owns the connection to the local server; [`drive`] drains its
//! events into the panels and the shared catalog.
mod ambient;
mod attachments;
pub mod chat;
mod commands;
pub mod list;
mod models;
mod shader;
mod state;
mod status;
mod timeline;
mod tools;
mod worker;

pub use chat::{CelesteChatPanel, Reconnect, StopTurn, ToggleAutoApprove};
pub use list::{CelesteListState, CelestePanel};
pub use state::ChatState;
pub use worker::{CelesteConnection, ServerStatus};

use std::cmp::Reverse;
use std::collections::HashMap;

use bedtime::workbench::status::StatusAppExt as _;
use bedtime::workbench::{
    ActionAppExt as _, BedtimeWorldExt as _, Notification, OnWorkspaceClose, PanelPresentation,
    PanelsAppExt as _, Placement, Root,
};
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, Window};
use celeste_client::{SessionInfo, ThreadId};

use crate::celeste::state::{ChatLink, Notice, SETTINGS_PENDING};
use crate::celeste::worker::{Event, Request};

pub struct CelestePlugin;

impl Plugin for CelestePlugin {
    fn build(&self, app: &mut App) {
        app.register_action::<StopTurn>()
            .register_action::<Reconnect>()
            .register_action::<ToggleAutoApprove>()
            .register_type::<CelesteChatPanel>()
            .add_panel::<CelestePanel>()
            .add_global_status(status::global_item)
            .add_systems(OnWorkspaceClose, close)
            .add_systems(PreUpdate, drive.before(bedtime::ui::UiSystems::Draw));
        shader::install(app);
    }
}

/// Drop the worker (cancelling it) when the workspace closes or switches.
fn close(world: &mut World) {
    if world.get_resource::<CelesteConnection>().is_some() {
        world.remove_resource::<CelesteConnection>();
    }
}

/// Everything Celeste does each frame, before panels draw: start the worker
/// when a Celeste panel appears, fold the worker's events into the panels,
/// and apply what the panels asked for.
fn drive(world: &mut World) {
    let has_panels = world
        .query_filtered::<Entity, Or<(With<CelestePanel>, With<CelesteChatPanel>)>>()
        .iter(world)
        .next()
        .is_some();
    reconcile_open_chats(world);
    if !has_panels {
        if world.get_resource::<CelesteConnection>().is_some() {
            world.remove_resource::<CelesteConnection>();
        }
        return;
    }

    if world.get_resource::<CelesteConnection>().is_none() {
        match CelesteConnection::spawn(world) {
            Ok(connection) => {
                world.insert_resource(connection);
            }
            Err(error) => {
                warn!("Celeste couldn't start its worker: {error}");
                return;
            }
        }
    }

    let events = world.resource::<CelesteConnection>().drain();
    for event in events {
        dispatch(world, event);
    }

    chat::apply_intents(world);
    list::apply_intents(world);
    ensure_work(world);
    sync_titles(world);
    shader::sync_halos(world);
}

/// Rebuild runtime links from persisted thread IDs. Only the last panel closing
/// releases the live session, including when it was in an inactive layout.
fn reconcile_open_chats(world: &mut World) {
    let mut unused: HashMap<_, _> = world
        .query::<(Entity, &ChatState)>()
        .iter(world)
        .map(|(id, state)| (state.thread_id, id))
        .collect();
    let panels: Vec<_> = world
        .query::<(Entity, &CelesteChatPanel)>()
        .iter(world)
        .map(|(id, panel)| (id, ThreadId(panel.thread_id)))
        .collect();
    let mut used = HashMap::new();
    for (panel, thread) in panels {
        let entity = *used.entry(thread).or_insert_with(|| {
            unused.remove(&thread).unwrap_or_else(|| {
                let saved = world.get::<CelesteChatPanel>(panel).unwrap();
                let state = ChatState::new(thread, saved.session_id, saved.title.clone());
                world.spawn((state, bedtime::workbench::InWorkspace)).id()
            })
        });
        if world
            .get::<ChatLink>(panel)
            .is_none_or(|link| link.0 != entity)
        {
            world.entity_mut(panel).insert(ChatLink(entity));
        }
    }
    for (thread_id, entity) in unused {
        if let Some(connection) = world.get_resource::<CelesteConnection>() {
            let _ = connection.send(Request::Detach { thread_id });
        }
        world.despawn(entity);
    }
}

/// Attach chat panels and load session lists once the server is ready.
/// How often the visible session list checks for changes made elsewhere.
const REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);

fn ensure_work(world: &mut World) {
    let server = world
        .get_resource::<CelesteConnection>()
        .map(|connection| connection.server.clone());
    if server != Some(ServerStatus::Ready) {
        return;
    }
    let cwd = world
        .get_resource::<Root>()
        .map(|root| root.0.clone())
        .unwrap_or_default();
    let now = std::time::Instant::now();
    let window_focused = world
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .is_none_or(|window| window.focused);

    let lists: Vec<Entity> = world
        .query_filtered::<Entity, With<CelestePanel>>()
        .iter(world)
        .collect();
    for panel in lists {
        let visible = world
            .get::<PanelPresentation>(panel)
            .is_some_and(|presentation| presentation.visible);
        let (refresh, shown, focused) = world
            .get::<CelesteListState>(panel)
            .map(|state| {
                // Celeste has no workspace event stream: refresh when the list
                // is shown again, when bEd regains focus, and quietly while it
                // stays visible, so changes from other clients turn up.
                let became_visible = visible && !state.was_visible;
                let focus_gained = window_focused && !state.window_focused;
                let stale = state
                    .last_refresh
                    .is_none_or(|at| now.duration_since(at) >= REFRESH_INTERVAL);
                let quiet_poll =
                    visible && state.loaded && !state.loading && state.error.is_none() && stale;
                let refresh = !state.loading
                    && state.error.is_none()
                    && (!state.loaded
                        || state.directory.as_deref() != Some(cwd.as_path())
                        || became_visible
                        || focus_gained
                        || quiet_poll);
                (refresh, visible, window_focused)
            })
            .unwrap_or((false, visible, window_focused));
        if let Some(mut state) = world.get_mut::<CelesteListState>(panel) {
            state.was_visible = shown;
            state.window_focused = focused;
        }
        if refresh {
            let sent = world
                .resource::<CelesteConnection>()
                .send(Request::ListSessions {
                    workspace_dir: cwd.clone(),
                });
            if sent.is_ok()
                && let Some(mut state) = world.get_mut::<CelesteListState>(panel)
            {
                state.loading = true;
                state.error = None;
                state.directory = Some(cwd.clone());
                state.last_refresh = Some(now);
            }
        }
    }

    let chats: Vec<Entity> = world
        .query_filtered::<Entity, With<ChatState>>()
        .iter(world)
        .collect();
    for shared in chats {
        let needs = world.get::<ChatState>(shared).is_some_and(|state| {
            !state.attach_requested
                && !state.attached
                && !state.attaching
                && !state.deleting
                && state.attach_error.is_none()
        });
        if needs {
            chat::request_attach(world, shared, &cwd);
        }
    }
}

/// Keep each panel's tab title and saved title in step with the thread.
fn sync_titles(world: &mut World) {
    let panels: Vec<(Entity, String, String)> = world
        .query::<(Entity, &ChatLink, &CelesteChatPanel)>()
        .iter(world)
        .filter_map(|(entity, link, saved)| {
            Some((
                entity,
                world.get::<ChatState>(link.0)?.title.clone(),
                saved.title.clone(),
            ))
        })
        .collect();
    for (panel, title, saved_title) in panels {
        let desired = if title.trim().is_empty() {
            if saved_title.trim().is_empty() {
                "Chat".to_owned()
            } else {
                saved_title.clone()
            }
        } else {
            title.clone()
        };
        if !title.trim().is_empty()
            && title != saved_title
            && let Some(mut saved) = world.get_mut::<CelesteChatPanel>(panel)
        {
            saved.title = title;
        }
        if world
            .get::<bedtime::workbench::PanelInstance>(panel)
            .is_some_and(|instance| instance.title != desired)
            && let Some(mut instance) = world.get_mut::<bedtime::workbench::PanelInstance>(panel)
        {
            instance.title = desired;
        }
    }
}

/// Ask every list panel to reload its sessions.
fn refresh_lists(world: &mut World) {
    let cwd = world
        .get_resource::<Root>()
        .map(|root| root.0.clone())
        .unwrap_or_default();
    let lists: Vec<Entity> = world
        .query_filtered::<Entity, With<CelestePanel>>()
        .iter(world)
        .collect();
    for panel in lists {
        let sent = world
            .resource::<CelesteConnection>()
            .send(Request::ListSessions {
                workspace_dir: cwd.clone(),
            });
        if sent.is_ok()
            && let Some(mut state) = world.get_mut::<CelesteListState>(panel)
        {
            state.loading = true;
            state.error = None;
            state.directory = Some(cwd.clone());
            state.last_refresh = Some(std::time::Instant::now());
        }
    }
}

fn close_chat_panel(world: &mut World, panel: Entity) {
    let result = world.bedtime_mut().layouts_mut().close_panel(panel);
    world
        .bedtime_mut()
        .notify_failure("Couldn't close the chat", result);
}

fn dispatch(world: &mut World, event: Event) {
    match event {
        Event::ServerReady { result } => {
            let mut connection = world.resource_mut::<CelesteConnection>();
            match result {
                Ok(catalog) => {
                    connection.server = ServerStatus::Ready;
                    connection.set_catalog(catalog);
                }
                Err(error) => {
                    connection.server = ServerStatus::Error(error);
                }
            }
        }
        Event::Catalog { result } => match result {
            Ok(catalog) => world
                .resource_mut::<CelesteConnection>()
                .set_catalog(catalog),
            Err(error) => {
                world.bedtime_mut().notify(Notification::warning(format!(
                    "Couldn't refresh Celeste models: {error}"
                )));
            }
        },
        Event::Sessions {
            workspace_dir,
            result,
        } => {
            let panels: Vec<Entity> = world
                .query_filtered::<Entity, With<CelestePanel>>()
                .iter(world)
                .collect();
            for panel in panels {
                if let Some(mut state) = world.get_mut::<CelesteListState>(panel) {
                    state.loading = false;
                    state.directory = Some(workspace_dir.clone());
                    match &result {
                        Ok(sessions) => {
                            let mut sessions = sessions.clone();
                            sessions.sort_by_key(|session| Reverse(session.id));
                            state.sessions = sessions;
                            state.loaded = true;
                            state.error = None;
                        }
                        Err(error) => {
                            state.error = Some(error.clone());
                        }
                    }
                }
            }
        }
        Event::ChatCreated { result } => match result {
            Ok(thread) => {
                let list = world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                    .find(|(_, state)| state.new_chat_pending)
                    .map(|(entity, mut state)| {
                        state.new_chat_pending = false;
                        entity
                    });
                let placement = list.map(Placement::From).unwrap_or(Placement::Focused);
                let opened = chat::open_chat(
                    world,
                    thread.id,
                    Some(thread.session_id),
                    thread.title.clone(),
                    placement,
                );
                world
                    .bedtime_mut()
                    .notify_failure("Couldn't open the new chat", opened);
                refresh_lists(world);
            }
            Err(error) => {
                let mut shown = false;
                for (_, mut state) in world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                {
                    if state.new_chat_pending {
                        state.new_chat_pending = false;
                        state.notice =
                            Some(Notice::Error(format!("Couldn't start a chat: {error}")));
                        shown = true;
                    }
                }
                if !shown {
                    world.bedtime_mut().notify(Notification::warning(format!(
                        "Couldn't start a chat: {error}"
                    )));
                }
            }
        },
        Event::ThreadCreated { result } => match result {
            Ok(thread) => {
                let mut origin = None;
                for (entity, mut state) in world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                {
                    if state.opening == Some(thread.session_id) {
                        state.opening = None;
                        origin = Some(entity);
                        break;
                    }
                }
                if origin.is_none() {
                    for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world)
                    {
                        if state.new_thread_pending.is_some()
                            && state.session_id == Some(thread.session_id)
                        {
                            origin = state.new_thread_pending.take();
                            break;
                        }
                    }
                }
                let placement = origin
                    .filter(|&p| world.entities().contains(p))
                    .map(Placement::From)
                    .unwrap_or(Placement::Focused);
                let opened = chat::open_chat(
                    world,
                    thread.id,
                    Some(thread.session_id),
                    thread.title.clone(),
                    placement,
                );
                world
                    .bedtime_mut()
                    .notify_failure("Couldn't open the new thread", opened);
                refresh_lists(world);
            }
            Err(error) => {
                let mut shown = false;
                for (_, mut state) in world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                {
                    if state.opening.is_some() {
                        state.opening = None;
                        state.notice =
                            Some(Notice::Error(format!("Couldn't start a thread: {error}")));
                        shown = true;
                    }
                }
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.new_thread_pending.take().is_some() {
                        state.error(format!("Couldn't start a thread: {error}"));
                        shown = true;
                    }
                }
                if !shown {
                    world.bedtime_mut().notify(Notification::warning(format!(
                        "Couldn't start a thread: {error}"
                    )));
                }
            }
        },
        Event::Threads { session_id, result } => match result {
            Ok(mut threads) => {
                threads.sort_by_key(|thread| Reverse(thread.id));
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.session_id != Some(session_id) {
                        continue;
                    }
                    if let Some(info) = threads.iter().find(|info| info.id == state.thread_id) {
                        state.title = info.title.clone();
                        state.options.worker = info.options.worker.clone();
                    }
                    state.threads = threads.clone();
                }
            }
            Err(error) => {
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.session_id == Some(session_id) {
                        state.error(format!("Couldn't load threads: {error}"));
                    }
                }
            }
        },
        Event::SessionRenamed { result } => match result {
            Ok(session) => {
                update_session_everywhere(world, &session);
                for (_, mut state) in world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                {
                    state.dialog = None;
                    state.notice = Some(Notice::Note("Session title updated".into()));
                }
            }
            Err(error) => {
                for (_, mut state) in world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                {
                    state.dialog = None;
                    state.notice = Some(Notice::Error(format!(
                        "Couldn't rename the session: {error}"
                    )));
                }
            }
        },
        Event::SessionDeleted { session_id, result } => match result {
            Ok(()) => {
                let panels: Vec<Entity> = world
                    .query::<(Entity, &CelesteChatPanel)>()
                    .iter(world)
                    .filter(|(_, panel)| panel.session_id == Some(session_id))
                    .map(|(entity, _)| entity)
                    .collect();
                for panel in panels {
                    close_chat_panel(world, panel);
                }
                for (_, mut state) in world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                {
                    state.sessions.retain(|session| session.id != session_id);
                }
                world
                    .bedtime_mut()
                    .notify(Notification::info("Deleted session"));
            }
            Err(error) => {
                for (_, mut state) in world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                {
                    state.notice = Some(Notice::Error(format!(
                        "Couldn't delete the session: {error}"
                    )));
                }
                // The chats we detached to delete can reconnect.
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.session_id == Some(session_id) {
                        state.deleting = false;
                        state.attached = false;
                        state.attach_requested = false;
                        state.attaching = false;
                    }
                }
            }
        },
        Event::SessionUpdated { session_id, result } => match result {
            Ok(session) => update_session_everywhere(world, &session),
            Err(error) => {
                for (_, mut state) in world
                    .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
                    .iter_mut(world)
                {
                    state.notice = Some(Notice::Error(format!(
                        "Couldn't change the session: {error}"
                    )));
                }
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.session_id == Some(session_id) {
                        let previous = state.auto_approve_previous.take();
                        if let (Some(session), Some(previous)) = (state.session.as_mut(), previous)
                        {
                            session.auto_approve = previous;
                        }
                        state.error(format!("Couldn't change the session: {error}"));
                    }
                }
            }
        },
        Event::ThreadRenamed { thread_id, result } => match result {
            Ok(thread) => {
                update_thread_everywhere(world, &thread);
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.thread_id == thread_id {
                        state.title = thread.title.clone();
                        state.options.worker = thread.options.worker.clone();
                        state.note("Thread title updated");
                    }
                }
            }
            Err(error) => {
                chat::notify_panel(
                    world,
                    thread_id,
                    format!("Couldn't rename the thread: {error}"),
                );
            }
        },
        Event::ThreadDeleted { thread_id, result } => match result {
            Ok(session) => {
                let panels: Vec<Entity> = world
                    .query::<(Entity, &CelesteChatPanel)>()
                    .iter(world)
                    .filter(|(_, panel)| panel.thread_id == thread_id.get())
                    .map(|(entity, _)| entity)
                    .collect();
                for panel in panels {
                    close_chat_panel(world, panel);
                }
                update_session_everywhere(world, &session);
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.session_id == Some(session.id) {
                        state.threads.retain(|thread| thread.id != thread_id);
                        state.session = Some(session.clone());
                    }
                }
                world
                    .bedtime_mut()
                    .notify(Notification::info("Deleted thread"));
                refresh_lists(world);
            }
            Err(error) => {
                let mut found = false;
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.thread_id == thread_id {
                        found = true;
                        state.deleting = false;
                        state.attach_requested = false;
                        state.attached = false;
                        state.attaching = false;
                        state.error(format!("Couldn't delete the thread: {error}"));
                    }
                }
                if !found {
                    world.bedtime_mut().notify(Notification::warning(format!(
                        "Couldn't delete the thread: {error}"
                    )));
                }
            }
        },
        Event::ThreadPromoted { thread_id, result } => match result {
            Ok(session) => {
                update_session_everywhere(world, &session);
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.session_id == Some(session.id) {
                        state.session = Some(session.clone());
                        if state.thread_id == thread_id {
                            state.note("Main thread updated");
                        }
                    }
                }
            }
            Err(error) => {
                chat::notify_panel(
                    world,
                    thread_id,
                    format!("Couldn't make this thread main: {error}"),
                );
            }
        },
        Event::ThreadForked { parent, result } => match result {
            Ok(thread) => {
                let origin = world
                    .query::<(Entity, &mut ChatState)>()
                    .iter_mut(world)
                    .find_map(|(_, mut state)| {
                        if state.thread_id == parent {
                            state.fork_pending.take()
                        } else {
                            None
                        }
                    });
                let placement = origin
                    .filter(|&p| world.entities().contains(p))
                    .map(Placement::From)
                    .unwrap_or(Placement::Focused);
                let opened = chat::open_chat(
                    world,
                    thread.id,
                    Some(thread.session_id),
                    thread.title.clone(),
                    placement,
                );
                world
                    .bedtime_mut()
                    .notify_failure("Couldn't open the fork", opened);
                update_thread_everywhere(world, &thread);
                refresh_lists(world);
            }
            Err(error) => {
                let mut found = false;
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.thread_id == parent && state.fork_pending.take().is_some() {
                        state.error(format!("Couldn't fork the thread: {error}"));
                        found = true;
                    }
                }
                if !found {
                    world.bedtime_mut().notify(Notification::warning(format!(
                        "Couldn't fork the thread: {error}"
                    )));
                }
            }
        },
        Event::WorkerSet { thread_id, result } => match result {
            Ok(thread) => {
                update_thread_everywhere(world, &thread);
                for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                    if state.thread_id == thread_id {
                        state.options.worker = thread.options.worker.clone();
                        let label = state.worker_label();
                        state.note(format!("Worker: {label}"));
                    }
                }
            }
            Err(error) => {
                chat::notify_panel(
                    world,
                    thread_id,
                    format!("Couldn't change the worker: {error}"),
                );
            }
        },
        Event::ModelApplied {
            thread_id,
            token,
            result,
        } => {
            for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                if state.thread_id != thread_id || state.token != token {
                    continue;
                }
                match &result {
                    Ok(()) => {
                        state.pending_settings += 1;
                        if state.busy() {
                            state.note(SETTINGS_PENDING);
                        }
                    }
                    Err(error) => {
                        state.error(format!("Settings unchanged: {error}"));
                    }
                }
            }
        }
        Event::FavouriteSet { result } => match result {
            Ok(preferences) => {
                world
                    .resource_mut::<CelesteConnection>()
                    .set_preferences(preferences);
            }
            Err(error) => {
                world.bedtime_mut().notify(Notification::warning(format!(
                    "Couldn't update favourites: {error}"
                )));
            }
        },
        Event::WorkerStopped { thread_id, result } => {
            if let Err(error) = result {
                chat::notify_panel(
                    world,
                    thread_id,
                    format!("Couldn't stop the worker: {error}"),
                );
            }
        }
        Event::StatusFinished { thread_id, result } => {
            if let Err(error) = result {
                chat::notify_panel(world, thread_id, format!("Status unavailable: {error}"));
            }
        }
        Event::Attached {
            thread,
            token,
            result,
        } => {
            for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                if state.thread_id != thread || state.token != token {
                    continue;
                }
                match &result {
                    Ok(info) => state.attach_snapshot(info.clone()),
                    Err(error) => state.attach_failed(error.clone()),
                }
            }
        }
        Event::ThreadEvent {
            thread,
            token,
            event,
        } => {
            for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                if state.thread_id == thread && state.token == token {
                    state.apply_server_event(event.clone());
                }
            }
        }
        Event::Disconnected {
            thread,
            token,
            error,
        } => {
            for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                if state.thread_id == thread && state.token == token {
                    state.disconnected(error.clone());
                }
            }
        }
        Event::LiveError {
            thread,
            token,
            error,
        } => {
            for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
                if state.thread_id == thread && state.token == token {
                    state.error(error.clone());
                }
            }
        }
    }
}

fn update_session_everywhere(world: &mut World, session: &SessionInfo) {
    for (_, mut state) in world
        .query_filtered::<(Entity, &mut CelesteListState), With<CelestePanel>>()
        .iter_mut(world)
    {
        if let Some(row) = state.sessions.iter_mut().find(|row| row.id == session.id) {
            *row = session.clone();
        }
    }
    for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
        if state.session_id == Some(session.id) {
            let was = state.session.as_ref().map(|own| own.auto_approve);
            if was.is_some_and(|was| was != session.auto_approve) {
                state.note(if session.auto_approve {
                    "Auto-approve ON"
                } else {
                    "Auto-approve OFF"
                });
            }
            state.session = Some(session.clone());
        }
    }
}

fn update_thread_everywhere(world: &mut World, thread: &celeste_client::ThreadInfo) {
    for (_, mut state) in world.query::<(Entity, &mut ChatState)>().iter_mut(world) {
        if state.session_id == Some(thread.session_id) {
            state.upsert_thread(thread.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicking_a_thread_reuses_only_a_panel_in_the_active_layout() {
        let mut app = App::new();
        app.add_plugins(bedtime::workbench::AppCorePlugins);
        let world = app.world_mut();
        let first = world.bedtime_mut().layouts_mut().create("First").unwrap();
        let second = world.bedtime_mut().layouts_mut().create("Second").unwrap();
        let open = |world: &mut World| {
            chat::open_chat(
                world,
                ThreadId(7),
                Some(3),
                "Chat".into(),
                Placement::Focused,
            )
            .unwrap()
        };
        world.bedtime_mut().layouts_mut().activate(first).unwrap();
        let a = open(world);
        assert_eq!(open(world), a);
        world.bedtime_mut().layouts_mut().activate(second).unwrap();
        let b = open(world);
        assert_ne!(a, b);
        assert_eq!(open(world), b);
        reconcile_open_chats(world);
        assert_eq!(
            world.get::<ChatLink>(a).unwrap().0,
            world.get::<ChatLink>(b).unwrap().0
        );
    }

    #[test]
    fn dropping_a_session_creates_another_panel_instead_of_moving_the_first() {
        let mut app = App::new();
        app.add_plugins(bedtime::workbench::AppCorePlugins);
        let world = app.world_mut();
        let layout = world.bedtime_mut().layouts_mut().create("Test").unwrap();
        world.bedtime_mut().layouts_mut().activate(layout).unwrap();
        let area = world.bedtime().layouts().destination_area(layout).unwrap();
        let factory = list::session_factory(ThreadId(7), 3, "Chat".into());
        let a = (factory.create)(world, area);
        let b = (factory.create)(world, area);
        assert_ne!(a, b);
        reconcile_open_chats(world);
        assert_eq!(
            world.get::<ChatLink>(a).unwrap().0,
            world.get::<ChatLink>(b).unwrap().0
        );
    }

    #[test]
    fn panels_share_one_thread_until_the_last_closes() {
        use state::ChatView;
        let mut world = World::new();
        let saved = CelesteChatPanel {
            thread_id: 7,
            session_id: Some(3),
            title: "Restored".into(),
        };
        let a = world.spawn(saved.clone()).id();
        reconcile_open_chats(&mut world);
        let thread = world.get::<ChatLink>(a).unwrap().0;
        let mut state = world.get_mut::<ChatState>(thread).unwrap();
        assert_eq!(state.thread_id, ThreadId(7));
        assert_eq!(state.session_id, Some(3));
        assert_eq!(state.title, "Restored");
        state.token = 42;
        world.get_mut::<ChatView>(a).unwrap().input = "draft".into();
        let b = world.spawn(saved).id();
        reconcile_open_chats(&mut world);
        assert_eq!(world.get::<ChatLink>(b).unwrap().0, thread);
        assert!(world.get::<ChatView>(b).unwrap().input.is_empty());
        world.despawn(a);
        reconcile_open_chats(&mut world);
        assert_eq!(world.get::<ChatState>(thread).unwrap().token, 42);
        world.despawn(b);
        reconcile_open_chats(&mut world);
        assert!(world.get::<ChatState>(thread).is_none());
    }
}
