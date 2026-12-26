//! The Celeste worker: one thread with a small tokio runtime, bridging the
//! UI's requests and the local Celeste server's HTTP and WebSocket API.
//!
//! The server is started the way `celeste chat` starts it: if the endpoint
//! isn't reachable, run `celeste server up` (from the user's login-shell PATH)
//! and wait for the local client to answer. Every live chat thread has its own
//! task on the worker's runtime; closing or reattaching drops the old socket.
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};
use bedtime::ui::UiWaker;
use bedtime::workbench::{
    Cancellation, ManagedTask, ManagedWork,
    environment::{find_program, shell_environment},
};
use bevy::prelude::{Resource, World};
use celeste_client::{
    CancelScope, Client, Command, ModelConfig, PreferenceChange, Preferences, ProviderInfo,
    QueueId, ServerEvent, Session, SessionInfo, SessionOptions, SessionSnapshot, SettingsChange,
    StatusReport, ThreadId, ThreadInfo,
};
use celeste_core::Message;

/// The server's configured providers and preferences, fetched together.
#[derive(Clone, Debug)]
pub struct Catalog {
    pub providers: Vec<ProviderInfo>,
    pub preferences: Preferences,
}

/// How the connection to the local Celeste server is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ServerStatus {
    #[default]
    Starting,
    Ready,
    Error(String),
}

/// Commands sent from the UI thread to the worker.
pub enum Request {
    EnsureServer,
    RefreshCatalog,
    ListSessions {
        workspace_dir: PathBuf,
    },
    NewChat {
        workspace_dir: PathBuf,
    },
    StartThread {
        session_id: u64,
        options: Option<SessionOptions>,
    },
    ListThreads {
        session_id: u64,
    },
    Attach {
        thread_id: ThreadId,
        session_id: Option<u64>,
        cwd: PathBuf,
        token: u64,
    },
    Detach {
        thread_id: ThreadId,
    },
    Live {
        thread_id: ThreadId,
        token: u64,
        command: LiveCommand,
    },
    RenameSession {
        session_id: u64,
        title: String,
    },
    DeleteSession {
        session_id: u64,
    },
    SetAutoApprove {
        session_id: u64,
        enabled: bool,
    },
    RenameThread {
        thread_id: ThreadId,
        title: String,
    },
    DeleteThread {
        thread_id: ThreadId,
    },
    PromoteThread {
        thread_id: ThreadId,
    },
    ForkThread {
        thread_id: ThreadId,
    },
    SetWorker {
        thread_id: ThreadId,
        worker: Option<ModelConfig>,
    },
    ApplyModel {
        thread_id: ThreadId,
        token: u64,
        config: ModelConfig,
    },
    SetFavourite {
        config: ModelConfig,
        favourite: bool,
    },
    StopWorker {
        thread_id: ThreadId,
        name: String,
    },
    RequestStatus {
        thread_id: ThreadId,
    },
}

/// Commands sent to one live thread's socket.
pub enum LiveCommand {
    Say(Message),
    Interject(Message),
    DropQueued(QueueId),
    Retry,
    Compact(String),
    Configure(SettingsChange),
    Cancel(CancelScope),
    Decide { id: u64, allow: bool },
}

/// What an attachment brings back besides the live socket.
#[derive(Clone)]
pub struct AttachedInfo {
    pub snapshot: SessionSnapshot,
    pub active: bool,
    pub session: Option<SessionInfo>,
    pub thread: Option<ThreadInfo>,
    pub threads: Vec<ThreadInfo>,
}

/// Events sent from the worker back to the UI thread.
pub enum Event {
    ServerReady {
        result: Result<Catalog, String>,
    },
    Catalog {
        result: Result<Catalog, String>,
    },
    Sessions {
        workspace_dir: PathBuf,
        result: Result<Vec<SessionInfo>, String>,
    },
    ChatCreated {
        result: Result<ThreadInfo, String>,
    },
    ThreadCreated {
        result: Result<ThreadInfo, String>,
    },
    Threads {
        session_id: u64,
        result: Result<Vec<ThreadInfo>, String>,
    },
    SessionRenamed {
        result: Result<SessionInfo, String>,
    },
    SessionDeleted {
        session_id: u64,
        result: Result<(), String>,
    },
    SessionUpdated {
        session_id: u64,
        result: Result<SessionInfo, String>,
    },
    ThreadRenamed {
        thread_id: ThreadId,
        result: Result<ThreadInfo, String>,
    },
    ThreadDeleted {
        thread_id: ThreadId,
        result: Result<SessionInfo, String>,
    },
    ThreadPromoted {
        thread_id: ThreadId,
        result: Result<SessionInfo, String>,
    },
    ThreadForked {
        parent: ThreadId,
        result: Result<ThreadInfo, String>,
    },
    WorkerSet {
        thread_id: ThreadId,
        result: Result<ThreadInfo, String>,
    },
    ModelApplied {
        thread_id: ThreadId,
        token: u64,
        result: Result<(), String>,
    },
    FavouriteSet {
        result: Result<Preferences, String>,
    },
    WorkerStopped {
        thread_id: ThreadId,
        result: Result<(), String>,
    },
    StatusFinished {
        thread_id: ThreadId,
        result: Result<StatusReport, String>,
    },
    Attached {
        thread: ThreadId,
        token: u64,
        result: Result<AttachedInfo, String>,
    },
    ThreadEvent {
        thread: ThreadId,
        token: u64,
        event: ServerEvent,
    },
    Disconnected {
        thread: ThreadId,
        token: u64,
        error: String,
    },
    LiveError {
        thread: ThreadId,
        token: u64,
        error: String,
    },
}

/// The worker, as the UI sees it: what to send requests on, what to drain
/// events from, and what it last learned about the server's catalog.
#[derive(Resource)]
pub struct CelesteConnection {
    commands: Sender<Request>,
    events: Receiver<Event>,
    task: Option<ManagedTask<()>>,
    pub server: ServerStatus,
    pub catalog: Option<Catalog>,
    pub catalog_version: u64,
}

impl CelesteConnection {
    /// Start the worker (a `ManagedWork` task, stopped on workspace close or
    /// app exit) and ask it to make sure the server is up.
    pub fn spawn(world: &mut World) -> Result<Self, String> {
        let (commands, requests) = async_channel::unbounded();
        let (events_tx, events) = async_channel::unbounded();
        let waker = world.get_resource::<UiWaker>().cloned().unwrap_or_default();
        let task = {
            let mut work = world.resource_mut::<ManagedWork>();
            work.spawn_task(None, "Celeste", move |cancel| {
                run_worker(requests, events_tx, waker, cancel);
            })?
        };
        let connection = Self {
            commands,
            events,
            task: Some(task),
            server: ServerStatus::Starting,
            catalog: None,
            catalog_version: 0,
        };
        connection.send(Request::EnsureServer)?;
        Ok(connection)
    }

    pub fn send(&self, request: Request) -> Result<(), String> {
        self.commands
            .try_send(request)
            .map_err(|_| "The Celeste connection is closed".to_owned())
    }

    pub fn drain(&self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            events.push(event);
        }
        events
    }

    pub fn set_catalog(&mut self, catalog: Catalog) {
        self.catalog = Some(catalog);
        self.catalog_version = self.catalog_version.wrapping_add(1);
    }

    pub fn set_preferences(&mut self, preferences: Preferences) {
        if let Some(catalog) = &mut self.catalog {
            catalog.preferences = preferences;
            self.catalog_version = self.catalog_version.wrapping_add(1);
        }
    }

    pub fn retry_server(&mut self) {
        self.server = ServerStatus::Starting;
        let _ = self.send(Request::EnsureServer);
    }
}

impl Drop for CelesteConnection {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.cancel();
        }
        self.commands.close();
    }
}

#[derive(Clone)]
struct Emitter {
    events: Sender<Event>,
    waker: UiWaker,
}

impl Emitter {
    fn send(&self, event: Event) {
        let _ = self.events.try_send(event);
        self.waker.wake();
    }
}

struct LiveHandle {
    token: u64,
    commands: Sender<LiveCommand>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct LiveSessions {
    map: HashMap<ThreadId, LiveHandle>,
}

impl LiveSessions {
    fn remove(&mut self, thread: ThreadId) {
        if let Some(handle) = self.map.remove(&thread) {
            handle.task.abort();
        }
    }
}

fn run_worker(
    requests: Receiver<Request>,
    events: Sender<Event>,
    waker: UiWaker,
    cancel: Cancellation,
) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let emit = Emitter { events, waker };
    runtime.block_on(manager(requests, emit, cancel));
}

async fn manager(requests: Receiver<Request>, emit: Emitter, cancel: Cancellation) {
    let live: Arc<Mutex<LiveSessions>> = Arc::default();
    let ensuring = Arc::new(AtomicBool::new(false));
    loop {
        let request = tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if cancel.is_cancelled() { break; }
                continue;
            }
            request = requests.recv() => match request {
                Ok(request) => request,
                Err(_) => break,
            },
        };
        if cancel.is_cancelled() {
            break;
        }
        match request {
            Request::EnsureServer => {
                if !ensuring.swap(true, Ordering::AcqRel) {
                    let flag = Arc::clone(&ensuring);
                    let emit = emit.clone();
                    tokio::spawn(async move {
                        let result = ensure_server().await;
                        flag.store(false, Ordering::Release);
                        emit.send(Event::ServerReady { result });
                    });
                }
            }
            Request::RefreshCatalog => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = fetch_catalog().await;
                    emit.send(Event::Catalog { result });
                });
            }
            Request::ListSessions { workspace_dir } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = list_sessions(workspace_dir.clone()).await;
                    emit.send(Event::Sessions {
                        workspace_dir,
                        result,
                    });
                });
            }
            Request::NewChat { workspace_dir } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = new_chat(workspace_dir).await;
                    emit.send(Event::ChatCreated { result });
                });
            }
            Request::StartThread {
                session_id,
                options,
            } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = start_thread(session_id, options).await;
                    emit.send(Event::ThreadCreated { result });
                });
            }
            Request::ListThreads { session_id } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client.threads(session_id).await.map_err(error_text)
                    })
                    .await;
                    emit.send(Event::Threads { session_id, result });
                });
            }
            Request::Attach {
                thread_id,
                session_id,
                cwd,
                token,
            } => {
                attach(&live, &emit, thread_id, token, session_id, cwd);
            }
            Request::Detach { thread_id } => {
                if let Ok(mut sessions) = live.lock() {
                    sessions.remove(thread_id);
                }
            }
            Request::Live {
                thread_id,
                token,
                command,
            } => {
                let sent = live
                    .lock()
                    .ok()
                    .and_then(|sessions| {
                        sessions
                            .map
                            .get(&thread_id)
                            .filter(|handle| handle.token == token)
                            .map(|handle| handle.commands.clone())
                    })
                    .map(|commands| commands.try_send(command));
                if !matches!(sent, Some(Ok(()))) {
                    emit.send(Event::LiveError {
                        thread: thread_id,
                        token,
                        error: "The chat is not connected. Reconnect first.".into(),
                    });
                }
            }
            Request::RenameSession { session_id, title } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client
                            .set_title(session_id, &title)
                            .await
                            .map_err(error_text)
                    })
                    .await;
                    emit.send(Event::SessionRenamed { result });
                });
            }
            Request::DeleteSession { session_id } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        delete_session_with_retry(&client, session_id).await
                    })
                    .await;
                    emit.send(Event::SessionDeleted { session_id, result });
                });
            }
            Request::SetAutoApprove {
                session_id,
                enabled,
            } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client
                            .set_auto_approve(session_id, enabled)
                            .await
                            .map_err(error_text)
                    })
                    .await;
                    emit.send(Event::SessionUpdated { session_id, result });
                });
            }
            Request::RenameThread { thread_id, title } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client
                            .set_thread_title(thread_id, &title)
                            .await
                            .map_err(error_text)
                    })
                    .await;
                    emit.send(Event::ThreadRenamed { thread_id, result });
                });
            }
            Request::DeleteThread { thread_id } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        delete_thread_with_retry(&client, thread_id).await
                    })
                    .await;
                    emit.send(Event::ThreadDeleted { thread_id, result });
                });
            }
            Request::PromoteThread { thread_id } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client.promote_thread(thread_id).await.map_err(error_text)
                    })
                    .await;
                    emit.send(Event::ThreadPromoted { thread_id, result });
                });
            }
            Request::ForkThread { thread_id } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client.fork_thread(thread_id).await.map_err(error_text)
                    })
                    .await;
                    emit.send(Event::ThreadForked {
                        parent: thread_id,
                        result,
                    });
                });
            }
            Request::SetWorker { thread_id, worker } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client
                            .set_worker(thread_id, worker)
                            .await
                            .map_err(error_text)
                    })
                    .await;
                    emit.send(Event::WorkerSet { thread_id, result });
                });
            }
            Request::ApplyModel {
                thread_id,
                token,
                config,
            } => {
                let emit = emit.clone();
                let live = Arc::clone(&live);
                tokio::spawn(async move {
                    let result = apply_model(live, thread_id, token, config).await;
                    emit.send(Event::ModelApplied {
                        thread_id,
                        token,
                        result,
                    });
                });
            }
            Request::SetFavourite { config, favourite } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        let change = if favourite {
                            PreferenceChange::Favourite(config)
                        } else {
                            PreferenceChange::Unfavourite(config)
                        };
                        client.update_preferences(change).await.map_err(error_text)
                    })
                    .await;
                    emit.send(Event::FavouriteSet { result });
                });
            }
            Request::StopWorker { thread_id, name } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client
                            .stop_worker(thread_id, &name)
                            .await
                            .map_err(error_text)
                    })
                    .await;
                    emit.send(Event::WorkerStopped { thread_id, result });
                });
            }
            Request::RequestStatus { thread_id } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = with_client(|client| async move {
                        client.status(thread_id).await.map_err(error_text)
                    })
                    .await;
                    emit.send(Event::StatusFinished { thread_id, result });
                });
            }
        }
    }
    if let Ok(mut sessions) = live.lock() {
        for (_, handle) in sessions.map.drain() {
            handle.task.abort();
        }
    }
}

fn attach(
    live: &Arc<Mutex<LiveSessions>>,
    emit: &Emitter,
    thread: ThreadId,
    token: u64,
    session_id: Option<u64>,
    cwd: PathBuf,
) {
    if let Ok(mut sessions) = live.lock() {
        sessions.remove(thread);
    }
    let (commands, receiver) = async_channel::unbounded::<LiveCommand>();
    let emit = emit.clone();
    let live_for_task = Arc::clone(live);
    let task = tokio::spawn(async move {
        run_live(&emit, thread, token, session_id, cwd, receiver).await;
        if let Ok(mut sessions) = live_for_task.lock()
            && sessions
                .map
                .get(&thread)
                .is_some_and(|handle| handle.token == token)
        {
            sessions.map.remove(&thread);
        }
    });
    if let Ok(mut sessions) = live.lock() {
        sessions.map.insert(
            thread,
            LiveHandle {
                token,
                commands,
                task,
            },
        );
    }
}

async fn run_live(
    emit: &Emitter,
    thread: ThreadId,
    token: u64,
    session_id: Option<u64>,
    cwd: PathBuf,
    commands: Receiver<LiveCommand>,
) {
    let client = match local_client() {
        Ok(client) => client,
        Err(error) => {
            emit.send(Event::Attached {
                thread,
                token,
                result: Err(error),
            });
            return;
        }
    };
    let context = match resolve_thread(&client, &cwd, thread, session_id).await {
        Ok(context) => context,
        Err(error) => {
            emit.send(Event::Attached {
                thread,
                token,
                result: Err(error),
            });
            return;
        }
    };
    let mut session = match client.attach(thread).await {
        Ok(session) => session,
        Err(error) => {
            emit.send(Event::Attached {
                thread,
                token,
                result: Err(error.to_string()),
            });
            return;
        }
    };
    let info = AttachedInfo {
        snapshot: session.snapshot().clone(),
        active: session.active_at_attach(),
        session: context.session,
        thread: context.thread,
        threads: context.threads,
    };
    emit.send(Event::Attached {
        thread,
        token,
        result: Ok(info),
    });

    enum Wake {
        Command(Option<LiveCommand>),
        Event(Result<ServerEvent, celeste_client::Error>),
    }
    loop {
        let wake = tokio::select! {
            command = commands.recv() => Wake::Command(command.ok()),
            event = session.next_event() => Wake::Event(event),
        };
        match wake {
            Wake::Command(None) => break,
            Wake::Command(Some(command)) => {
                if let Err(error) = apply_command(&mut session, command).await {
                    emit.send(Event::LiveError {
                        thread,
                        token,
                        error: error.to_string(),
                    });
                }
            }
            Wake::Event(Ok(event)) => emit.send(Event::ThreadEvent {
                thread,
                token,
                event,
            }),
            Wake::Event(Err(error)) => {
                emit.send(Event::Disconnected {
                    thread,
                    token,
                    error: error.to_string(),
                });
                break;
            }
        }
    }
}

async fn apply_command(session: &mut Session, command: LiveCommand) -> celeste_client::Result<()> {
    match command {
        LiveCommand::Say(message) => session.say(message).await,
        LiveCommand::Interject(message) => session.interject(message).await,
        LiveCommand::DropQueued(id) => session.drop_queued(id).await,
        LiveCommand::Retry => session.retry().await,
        LiveCommand::Compact(instructions) => session.compact(instructions).await,
        LiveCommand::Configure(settings) => session.send(Command::Configure { settings }).await,
        LiveCommand::Cancel(scope) => session.send(Command::Cancel { scope }).await,
        LiveCommand::Decide { id, allow } => session.decide(id, allow).await,
    }
}

struct ThreadContext {
    session: Option<SessionInfo>,
    thread: Option<ThreadInfo>,
    threads: Vec<ThreadInfo>,
}

async fn resolve_thread(
    client: &Client,
    cwd: &Path,
    thread: ThreadId,
    session_id: Option<u64>,
) -> Result<ThreadContext, String> {
    let Some(session_id) = session_id else {
        return Ok(ThreadContext {
            session: None,
            thread: None,
            threads: Vec::new(),
        });
    };
    let workspace = client.create_workspace(cwd).await.map_err(error_text)?;
    let session = client
        .sessions(workspace.id)
        .await
        .map_err(error_text)?
        .into_iter()
        .find(|session| session.id == session_id)
        .ok_or_else(|| "This session is no longer on the server".to_owned())?;
    let threads = client.threads(session_id).await.map_err(error_text)?;
    let info = threads
        .iter()
        .find(|info| info.id == thread)
        .cloned()
        .ok_or_else(|| "This thread is no longer in the session".to_owned())?;
    Ok(ThreadContext {
        session: Some(session),
        thread: Some(info),
        threads,
    })
}

async fn apply_model(
    live: Arc<Mutex<LiveSessions>>,
    thread_id: ThreadId,
    token: u64,
    config: ModelConfig,
) -> Result<(), String> {
    let client = local_client()?;
    client
        .validate_model(&config.provider, &config.model)
        .await
        .map_err(error_text)?;
    let settings = SettingsChange {
        model: Some(format!("{}:{}", config.provider, config.model)),
        reasoning: config.reasoning,
    };
    let commands = live
        .lock()
        .ok()
        .and_then(|sessions| {
            sessions
                .map
                .get(&thread_id)
                .filter(|handle| handle.token == token)
                .map(|handle| handle.commands.clone())
        })
        .ok_or_else(|| "The chat is not connected. Reconnect first.".to_owned())?;
    commands
        .try_send(LiveCommand::Configure(settings))
        .map_err(|_| "The chat connection closed. Reconnect first.".to_owned())
}

fn local_client() -> Result<Client, String> {
    Client::local().map_err(|error| format!("Celeste server isn't reachable: {error}"))
}

async fn with_client<T, F, Fut>(work: F) -> Result<T, String>
where
    F: FnOnce(Client) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let client = local_client()?;
    work(client).await
}

fn error_text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

async fn fetch_catalog() -> Result<Catalog, String> {
    let client = local_client()?;
    fetch_catalog_for(&client).await
}

async fn fetch_catalog_for(client: &Client) -> Result<Catalog, String> {
    let providers = client.providers().await.map_err(error_text)?;
    let preferences = client.preferences().await.map_err(error_text)?;
    Ok(Catalog {
        providers,
        preferences,
    })
}

/// Make sure the local server is running (starting it as `celeste chat`
/// does), then fetch its catalog.
async fn ensure_server() -> Result<Catalog, String> {
    if let Ok(catalog) = fetch_catalog().await {
        return Ok(catalog);
    }
    start_server().await?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match fetch_catalog().await {
            Ok(catalog) => return Ok(catalog),
            Err(error) => {
                if Instant::now() >= deadline {
                    return Err(format!("The Celeste server didn't answer: {error}"));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn start_server() -> Result<(), String> {
    let program = tokio::task::spawn_blocking(find_celeste)
        .await
        .map_err(error_text)?
        .ok_or_else(|| {
            "Couldn't find the `celeste` program. Install Celeste or run `celeste server up` in a terminal."
                .to_owned()
        })?;
    let environment = worker_environment();
    let mut command = std::process::Command::new(program);
    command
        .arg("server")
        .arg("up")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .envs(environment);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Couldn't start the Celeste server: {error}"))?;
    tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return Ok(()),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Timed out starting the Celeste server".to_owned());
                }
                Err(error) => {
                    return Err(format!("Couldn't wait for the Celeste server: {error}"));
                }
            }
        }
    })
    .await
    .map_err(error_text)??;
    Ok(())
}

/// The app's environment over the user's login-shell environment, so a
/// Dock-launched bEd finds `celeste` and keeps any config override the app
/// was started with.
fn worker_environment() -> BTreeMap<String, String> {
    let mut environment = shell_environment().clone();
    for (name, value) in std::env::vars() {
        environment.insert(name, value);
    }
    environment
}

fn find_celeste() -> Option<PathBuf> {
    let environment = worker_environment();
    if let Some(path) = find_program("celeste", &environment) {
        return Some(path);
    }
    let mut candidates = Vec::new();
    if let Some(home) = environment
        .get("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    {
        candidates.push(home.join(".bin/celeste"));
        candidates.push(home.join(".local/bin/celeste"));
        candidates.push(home.join(".cargo/bin/celeste"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/celeste"));
    candidates.push(PathBuf::from("/usr/local/bin/celeste"));
    candidates.into_iter().find(|path| path.is_file())
}

/// The options a new session or thread starts with: the server's saved model
/// (or the first configured provider's first agent model), and saved worker.
pub fn default_options(catalog: &Catalog) -> Result<SessionOptions, String> {
    let model = match &catalog.preferences.model {
        Some(model) => model.clone(),
        None => catalog
            .providers
            .iter()
            .find(|provider| !provider.models.is_empty())
            .map(|provider| ModelConfig::new(provider.id.clone(), provider.models[0].clone()))
            .ok_or_else(|| {
                "No model is configured. Add a provider with `celeste provider add <id>` in a terminal, then choose a model."
                    .to_owned()
            })?,
    };
    let mut options: SessionOptions = model.into();
    options.worker = catalog.preferences.worker.clone();
    Ok(options)
}

async fn list_sessions(workspace_dir: PathBuf) -> Result<Vec<SessionInfo>, String> {
    let client = local_client()?;
    let workspace = client
        .create_workspace(&workspace_dir)
        .await
        .map_err(error_text)?;
    client.sessions(workspace.id).await.map_err(error_text)
}

async fn new_chat(workspace_dir: PathBuf) -> Result<ThreadInfo, String> {
    let client = local_client()?;
    let workspace = client
        .create_workspace(&workspace_dir)
        .await
        .map_err(error_text)?;
    let catalog = fetch_catalog_for(&client).await?;
    let options = default_options(&catalog)?;
    let session = client
        .create_session(workspace.id, "New session")
        .await
        .map_err(error_text)?;
    let live = client
        .create_thread(session.id, options)
        .await
        .map_err(error_text)?;
    let id = live.id();
    drop(live);
    let threads = client.threads(session.id).await.map_err(error_text)?;
    threads
        .into_iter()
        .find(|thread| thread.id == id)
        .ok_or_else(|| "The new thread is missing".to_owned())
}

async fn start_thread(
    session_id: u64,
    options: Option<SessionOptions>,
) -> Result<ThreadInfo, String> {
    let client = local_client()?;
    let options = match options {
        Some(options) => options,
        None => {
            let catalog = fetch_catalog_for(&client).await?;
            default_options(&catalog)?
        }
    };
    let live = client
        .create_thread(session_id, options)
        .await
        .map_err(error_text)?;
    let id = live.id();
    drop(live);
    let threads = client.threads(session_id).await.map_err(error_text)?;
    threads
        .into_iter()
        .find(|thread| thread.id == id)
        .ok_or_else(|| "The new thread is missing".to_owned())
}

/// Deleting waits a moment for our detached sockets to be noticed by the
/// server, which refuses to delete a session with a thread still open.
async fn delete_session_with_retry(client: &Client, session_id: u64) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..20 {
        match client.delete_session(session_id).await {
            Ok(()) => return Ok(()),
            Err(error) => {
                last = error.to_string();
                if !last.contains("still open") || attempt == 19 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    Err(last)
}

async fn delete_thread_with_retry(
    client: &Client,
    thread_id: ThreadId,
) -> Result<SessionInfo, String> {
    let mut last = String::new();
    for attempt in 0..20 {
        match client.delete_thread(thread_id).await {
            Ok(session) => return Ok(session),
            Err(error) => {
                last = error.to_string();
                if !(last.contains("still open") || last.contains("running")) || attempt == 19 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(id: &str, models: &[&str]) -> ProviderInfo {
        ProviderInfo {
            id: id.into(),
            models: models.iter().map(|model| (*model).to_owned()).collect(),
            details: Default::default(),
        }
    }

    #[test]
    fn a_new_chat_uses_saved_preferences_then_the_first_configured_model() {
        let catalog = Catalog {
            providers: vec![
                provider("openai", &[]),
                provider("deepseek", &["deepseek-flash"]),
            ],
            preferences: Preferences::default(),
        };
        let options = default_options(&catalog).unwrap();
        assert_eq!(options.provider, "deepseek");
        assert_eq!(options.model, "deepseek-flash");
        assert!(options.worker.is_none());

        let worker =
            ModelConfig::new("deepseek", "worker").with_reasoning(celeste_core::Reasoning::Low);
        let catalog = Catalog {
            providers: vec![provider("deepseek", &["deepseek-flash"])],
            preferences: Preferences {
                model: Some(
                    ModelConfig::new("openai", "gpt-5")
                        .with_reasoning(celeste_core::Reasoning::High),
                ),
                worker: Some(worker.clone()),
                favourites: vec![],
            },
        };
        let options = default_options(&catalog).unwrap();
        assert_eq!(options.provider, "openai");
        assert_eq!(options.model, "gpt-5");
        assert_eq!(options.reasoning, Some(celeste_core::Reasoning::High));
        assert_eq!(options.worker, Some(worker));
    }

    #[test]
    fn without_any_configured_model_the_error_says_what_to_do() {
        let catalog = Catalog {
            providers: vec![provider("openai", &[])],
            preferences: Preferences::default(),
        };
        let error = default_options(&catalog).unwrap_err();
        assert!(error.contains("celeste provider add"));
    }
}
