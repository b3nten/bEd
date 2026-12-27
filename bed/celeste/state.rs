//! A chat thread's transcript and live state: what the server sent, folded
//! into rows a panel draws. Kept free of the World so events and snapshots can
//! be applied (and tested) without Bevy.
use std::collections::{HashMap, HashSet, VecDeque};

use bedtime::ui::markdown::MarkdownView;
use bevy::prelude::Component;
use celeste_client::{
    Approval, CompactionId, CompactionOutcome, CompactionRecord, EventKind, HistoryItem,
    PendingMessage, ReviewEvent, ServerEvent, ServerExtension, ServerHistory, ServerItem,
    SessionInfo, SessionOptions, StatusId, StatusRecord, StatusReport, SubagentInstance, ThreadId,
    ThreadInfo, TurnOutcome,
};
use celeste_core::{Attachment, Delta, Message, Part, Role, ToolResult, ToolStatus, Usage};

use crate::celeste::attachments::PendingAttachment;
use crate::celeste::models::{self, ModelPicker};
use crate::celeste::worker::AttachedInfo;

/// A transient message above the composer.
pub enum Notice {
    Error(String),
    Note(String),
}

impl Notice {
    pub fn text(&self) -> &str {
        match self {
            Self::Error(text) | Self::Note(text) => text,
        }
    }
}

/// Latest context measurement for the header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Context {
    #[default]
    Unknown,
    Reported(Usage),
    Compacted(Option<u32>),
}

/// A reasoning summary: streamed while thinking, then committed.
pub struct ReasoningRow {
    pub text: String,
    pub expanded: bool,
    pub done: bool,
}

/// One tool call and (once it arrives) its result.
pub struct ToolRow {
    pub name: String,
    pub arguments: Option<serde_json::Value>,
    pub result: Option<ToolResult>,
    pub expanded: bool,
    pub reviewing: bool,
    /// Cached Markdown rendering of the tool's expanded details (read
    /// excerpts, write content, web pages, skill instructions).
    pub view: Option<MarkdownView>,
}

impl ToolRow {
    pub fn failed(&self) -> bool {
        self.result.as_ref().is_some_and(|result| {
            !matches!(result.status, ToolStatus::Ok)
                || result.output.exit_code.is_some_and(|code| code != 0)
        })
    }

    pub fn done(&self) -> bool {
        self.result.is_some()
    }

    /// A one-line hint of what the call is about: the file, command, or other
    /// target from its arguments, falling back to what a result says it wrote
    /// when a replayed transcript has no matching call.
    pub fn preview(&self) -> Option<String> {
        if let Some(arguments) = &self.arguments
            && let Some(preview) = argument_preview(&self.name, arguments)
        {
            if matches!(self.name.as_str(), "spawn_agent" | "spawn_worker")
                && let Some(id) = self
                    .result
                    .as_ref()
                    .and_then(|result| result.output.annotation.as_ref())
            {
                return Some(format!("{id} · {preview}"));
            }
            return Some(preview);
        }
        let result = self.result.as_ref()?;
        if let Some(path) = result.output.written.first() {
            return one_line(&path.display().to_string());
        }
        result.output.annotation.as_deref().and_then(one_line)
    }

    /// A path the call names, to open in the editor.
    pub fn target_path(&self) -> Option<String> {
        let arguments = self.arguments.as_ref()?;
        let arguments = match arguments {
            serde_json::Value::String(raw) => serde_json::from_str(raw).ok()?,
            other => other.clone(),
        };
        let field = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| arguments.get(*key).and_then(serde_json::Value::as_str))
                .map(str::to_owned)
        };
        match self.name.as_str() {
            "read" | "write" | "edit" | "view_image" => field(&["path", "file_path"]),
            _ => None,
        }
    }
}

pub struct CompactionRow {
    pub id: CompactionId,
    pub automatic: bool,
    pub instructions: Option<String>,
    pub outcome: Option<CompactionOutcome>,
    pub expanded: bool,
}

pub enum StatusState {
    Pending,
    Report(StatusReport),
    Failed(String),
}

pub struct StatusRow {
    pub id: StatusId,
    pub state: StatusState,
}

/// A worker's report, folded like reasoning with its own heading.
pub struct WorkerReport {
    pub label: String,
    pub body: String,
    pub expanded: bool,
    pub view: Option<MarkdownView>,
}

impl WorkerReport {
    pub fn new(text: &str) -> Self {
        let (label, body) = report_parts(text);
        // Never fold a request for input or an error into routine activity.
        let expanded = label.contains(" asks (")
            || label == "awaiting answer"
            || label.ends_with(" failed")
            || label.ends_with("stopped at the round limit");
        Self {
            label,
            body: body.trim().to_owned(),
            expanded,
            view: None,
        }
    }
}

/// An attachment on a sent user message, keeping its bytes for inline
/// thumbnail previews.
pub struct UserAttachment {
    pub label: String,
    pub attachment: Attachment,
}

/// One row of the chat transcript.
pub enum Entry {
    User {
        text: String,
        attachments: Vec<UserAttachment>,
    },
    Assistant {
        text: String,
        view: Option<MarkdownView>,
    },
    Subagent(WorkerReport),
    Reasoning(ReasoningRow),
    Tool(ToolRow),
    Compaction(CompactionRow),
    Status(StatusRow),
}

/// The transcript: committed history plus the reply still streaming.
#[derive(Default)]
pub struct Transcript {
    pub entries: Vec<Entry>,
    pending: HashMap<String, usize>,
    reviewing: HashSet<String>,
    pub streaming: String,
    pub pending_reasoning: bool,
    live_reasoning: Option<usize>,
    pub messages: usize,
    pub covered_messages: usize,
    pub context: Context,
}

impl Transcript {
    pub fn reset(&mut self, history: ServerHistory) {
        *self = Self::default();
        for item in history.items {
            self.apply_item(item);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.streaming.is_empty() && !self.pending_reasoning
    }

    pub fn can_compact(&self) -> bool {
        self.messages > self.covered_messages
    }

    pub fn compacted(&mut self, covered_messages: usize, estimated_tokens: Option<u32>) {
        self.covered_messages = covered_messages;
        self.context = Context::Compacted(estimated_tokens);
    }

    pub fn begin_reasoning(&mut self) {
        self.pending_reasoning = true;
    }

    pub fn push_reasoning(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.pending_reasoning = false;
        }
        let index = *self.live_reasoning.get_or_insert_with(|| {
            self.entries.push(Entry::Reasoning(ReasoningRow {
                text: String::new(),
                expanded: false,
                done: false,
            }));
            self.entries.len() - 1
        });
        if let Entry::Reasoning(row) = &mut self.entries[index] {
            row.text.push_str(text);
        }
    }

    fn take_stream(&mut self) -> Option<ReasoningRow> {
        self.streaming.clear();
        self.pending_reasoning = false;
        let index = self.live_reasoning.take()?;
        if index >= self.entries.len() {
            return None;
        }
        match self.entries.remove(index) {
            Entry::Reasoning(row) => Some(row),
            _ => None,
        }
    }

    pub fn clear_stream(&mut self) {
        self.take_stream();
    }

    pub fn commit(&mut self, message: Message) {
        self.messages += 1;
        let mut live = self.take_stream();
        if let Some(usage) = message.usage {
            self.context = Context::Reported(usage);
        }
        let has_reasoning = message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Reasoning { text } if !text.trim().is_empty()));
        if message.role == Role::Assistant && !has_reasoning {
            // Some streams supply a summary only in deltas, not the final message.
            if let Some(mut row) = live.take() {
                if !row.text.trim().is_empty() {
                    row.done = true;
                    self.entries.push(Entry::Reasoning(row));
                }
            }
        }
        if message.subagent_report {
            self.entries
                .push(Entry::Subagent(WorkerReport::new(&message.text())));
            return;
        }
        match message.role {
            Role::User => {
                let mut text = String::new();
                let mut attachments = Vec::new();
                for part in message.parts {
                    match part {
                        Part::Text { text: part } => {
                            if !part.trim().is_empty() {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(part.trim_matches(['\r', '\n']));
                            }
                        }
                        Part::Attachment(file) => attachments.push(UserAttachment {
                            label: attachment_label(&file),
                            attachment: file,
                        }),
                        _ => {}
                    }
                }
                if !text.is_empty() || !attachments.is_empty() {
                    self.entries.push(Entry::User { text, attachments });
                }
            }
            Role::Assistant | Role::Tool | Role::System => {
                for part in message.parts {
                    match part {
                        Part::Text { text } => {
                            let body = text.trim_matches(['\r', '\n']);
                            if !body.is_empty() {
                                self.entries.push(Entry::Assistant {
                                    text: body.to_owned(),
                                    view: None,
                                });
                            }
                        }
                        Part::Reasoning { text } => {
                            if !text.trim().is_empty() {
                                let expanded = live.take().is_some_and(|row| row.expanded);
                                self.entries.push(Entry::Reasoning(ReasoningRow {
                                    text,
                                    expanded,
                                    done: true,
                                }));
                            }
                        }
                        Part::Signature { .. } => {}
                        Part::Attachment(_) => {}
                        Part::ToolCall(call) => {
                            let reviewing = self.reviewing.contains(&call.id);
                            let index = self.entries.len();
                            self.pending.insert(call.id.clone(), index);
                            self.entries.push(Entry::Tool(ToolRow {
                                name: call.name,
                                arguments: Some(call.arguments),
                                result: None,
                                expanded: false,
                                reviewing,
                                view: None,
                            }));
                        }
                        Part::ToolResult(result) => {
                            if let Some(index) = self.pending.get(&result.id).copied() {
                                self.set_result(index, result);
                            } else {
                                self.entries.push(Entry::Tool(ToolRow {
                                    name: result.tool.clone(),
                                    arguments: None,
                                    result: Some(result),
                                    expanded: false,
                                    reviewing: false,
                                    view: None,
                                }));
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn finish_tool(&mut self, result: ToolResult) {
        if let Some(index) = self.pending.get(&result.id).copied() {
            self.set_result(index, result);
        } else {
            self.reviewing.remove(&result.id);
        }
    }

    /// The automatic reviewer has started looking at this tool call.
    pub fn review_started(&mut self, call_id: &str) {
        self.reviewing.insert(call_id.to_owned());
        self.set_reviewing(call_id, true);
    }

    /// The reviewer finished, failed, or the call otherwise left review.
    pub fn review_finished(&mut self, call_id: &str) {
        self.reviewing.remove(call_id);
        self.set_reviewing(call_id, false);
    }

    fn set_reviewing(&mut self, call_id: &str, reviewing: bool) {
        let Some(index) = self.pending.get(call_id).copied() else {
            return;
        };
        if let Some(Entry::Tool(tool)) = self.entries.get_mut(index) {
            tool.reviewing = reviewing;
        }
    }

    fn set_result(&mut self, index: usize, result: ToolResult) {
        self.reviewing.remove(&result.id);
        if let Some(Entry::Tool(tool)) = self.entries.get_mut(index) {
            tool.result = Some(result);
            tool.reviewing = false;
            tool.view = None;
        }
    }

    /// Append a journal entry: something that happened to the thread rather
    /// than something said in it.
    pub fn apply_item(&mut self, item: ServerItem) {
        match item {
            HistoryItem::Message(message) => self.commit(message),
            HistoryItem::Compaction(record) => self.apply_compaction(record),
            HistoryItem::Configured(_) => (),
            HistoryItem::Custom(ServerExtension::Status(record)) => self.apply_status(record),
        }
    }

    /// Fold a compaction start/end pair into one tool-like row.
    pub fn apply_compaction(&mut self, record: CompactionRecord) {
        match record {
            CompactionRecord::Started {
                id,
                automatic,
                instructions,
            } => {
                if let Some(index) = self.compaction_index(id) {
                    if let Some(Entry::Compaction(row)) = self.entries.get_mut(index) {
                        row.automatic = automatic;
                        row.instructions = instructions;
                    }
                } else {
                    self.entries.push(Entry::Compaction(CompactionRow {
                        id,
                        automatic,
                        instructions,
                        outcome: None,
                        expanded: false,
                    }));
                }
            }
            CompactionRecord::Ended { id, outcome } => {
                if let Some(index) = self.compaction_index(id) {
                    if let Some(Entry::Compaction(row)) = self.entries.get_mut(index) {
                        row.outcome = Some(outcome);
                    }
                } else {
                    self.entries.push(Entry::Compaction(CompactionRow {
                        id,
                        automatic: false,
                        instructions: None,
                        outcome: Some(outcome),
                        expanded: false,
                    }));
                }
            }
        }
    }

    fn compaction_index(&self, id: CompactionId) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| matches!(entry, Entry::Compaction(row) if row.id == id))
    }

    /// Fold a status request/completion pair into one status row or block.
    pub fn apply_status(&mut self, record: StatusRecord) {
        match record {
            StatusRecord::Requested { id } => {
                if self.status_index(id).is_none() {
                    self.entries.push(Entry::Status(StatusRow {
                        id,
                        state: StatusState::Pending,
                    }));
                }
            }
            StatusRecord::Received { id, report } => {
                self.update_status(id, StatusState::Report(report));
            }
            StatusRecord::Failed { id, error } => {
                self.update_status(id, StatusState::Failed(error));
            }
        }
    }

    fn status_index(&self, id: StatusId) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| matches!(entry, Entry::Status(row) if row.id == id))
    }

    fn update_status(&mut self, id: StatusId, state: StatusState) {
        if let Some(index) = self.status_index(id) {
            if let Some(Entry::Status(row)) = self.entries.get_mut(index) {
                row.state = state;
            }
        } else {
            self.entries.push(Entry::Status(StatusRow { id, state }));
        }
    }
}

/// A dialog the chat panel is showing.
pub enum ChatDialog {
    Rename { text: String },
}

/// Runtime state of a [`CelesteChatPanel`](crate::celeste::chat::CelesteChatPanel):
/// the thread's transcript and options, the composer, and what the panel is
/// showing on top of them.
#[derive(Component)]
pub struct ChatState {
    pub thread_id: ThreadId,
    pub session_id: Option<u64>,
    pub title: String,
    pub session: Option<SessionInfo>,
    pub threads: Vec<ThreadInfo>,
    pub options: SessionOptions,
    pub transcript: Transcript,
    pub pending: Vec<PendingMessage>,
    pub approvals: VecDeque<Approval>,
    pub running: bool,
    pub compacting: bool,
    pub retryable: bool,
    pub running_subagents: usize,
    pub waiting_for_subagents: bool,
    pub instances: Vec<SubagentInstance>,
    pub notice: Option<Notice>,
    pub pending_settings: usize,
    pub auto_approve_previous: Option<bool>,
    pub input: String,
    pub attachments: Vec<PendingAttachment>,
    pub attachment_error: Option<String>,
    /// The attach generation the panel is waiting for or attached with.
    pub token: u64,
    pub attach_requested: bool,
    pub attached: bool,
    pub attaching: bool,
    pub attach_error: Option<String>,
    pub scroll_to_bottom: bool,
    /// Last measured maximum vertical scroll offset of the transcript.
    pub last_max_scroll: f32,
    /// True when the user has scrolled meaningfully away from the bottom.
    pub scrolled_up: bool,
    /// Selected index in the inline `/` slash-command popup.
    pub slash_selected: usize,
    /// Per-burst expand/collapse overrides, keyed by the burst's first entry.
    pub burst_overrides: HashMap<usize, bool>,
    /// The transcript minimap's per-frame snapshot and pending scroll.
    pub minimap: crate::celeste::timeline::MinimapState,
    pub new_thread_pending: bool,
    pub fork_pending: bool,
    pub deleting: bool,
    pub picker: Option<ModelPicker>,
    pub workers_open: bool,
    pub worker_selected: usize,
    pub compact_open: bool,
    pub compact_text: String,
    pub dialog: Option<ChatDialog>,
    pub intents: Vec<ChatIntent>,
    /// Physical pixel size and scale of the panel's top halo shader band.
    pub halo_band_px: bevy::math::UVec2,
    pub halo_scale: f32,
    /// Whether a restored panel's saved fields have been copied in yet.
    pub initialized: bool,
}

impl Default for ChatState {
    fn default() -> Self {
        // Required components give a restored panel a default runtime state;
        // it isn't initialized until sync_restored copies the saved panel's
        // thread, session and title into it.
        Self {
            initialized: false,
            ..Self::new(ThreadId::FIRST, None, String::new())
        }
    }
}

impl ChatState {
    pub fn new(thread_id: ThreadId, session_id: Option<u64>, title: String) -> Self {
        Self {
            thread_id,
            session_id,
            title,
            session: None,
            threads: Vec::new(),
            options: SessionOptions::new("", ""),
            transcript: Transcript::default(),
            pending: Vec::new(),
            approvals: VecDeque::new(),
            running: false,
            compacting: false,
            retryable: false,
            running_subagents: 0,
            waiting_for_subagents: false,
            instances: Vec::new(),
            notice: None,
            pending_settings: 0,
            auto_approve_previous: None,
            input: String::new(),
            attachments: Vec::new(),
            attachment_error: None,
            token: 0,
            attach_requested: false,
            attached: false,
            attaching: false,
            attach_error: None,
            scroll_to_bottom: false,
            last_max_scroll: 0.0,
            scrolled_up: false,
            slash_selected: 0,
            burst_overrides: HashMap::new(),
            minimap: crate::celeste::timeline::MinimapState::default(),
            new_thread_pending: false,
            fork_pending: false,
            deleting: false,
            picker: None,
            workers_open: false,
            worker_selected: 0,
            compact_open: false,
            compact_text: String::new(),
            dialog: None,
            intents: Vec::new(),
            halo_band_px: bevy::math::UVec2::new(640, 112),
            halo_scale: 1.0,
            initialized: true,
        }
    }

    /// A restored panel's saved fields, when its runtime state is fresh.
    pub fn sync_from_panel(&mut self, thread_id: ThreadId, session_id: Option<u64>, title: String) {
        self.thread_id = thread_id;
        self.session_id = session_id;
        self.title = title;
        self.initialized = true;
    }

    pub fn error(&mut self, error: impl Into<String>) {
        self.notice = Some(Notice::Error(error.into()));
    }

    pub fn note(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice::Note(text.into()));
    }

    pub fn busy(&self) -> bool {
        self.running || self.compacting
    }

    pub fn main_thread(&self) -> Option<ThreadId> {
        self.session
            .as_ref()
            .and_then(|session| session.main_thread_id)
    }

    pub fn auto_approve(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.auto_approve)
    }

    pub fn model_label(&self) -> String {
        models::label(&self.options.main_model())
    }

    pub fn worker_label(&self) -> String {
        self.options
            .worker
            .as_ref()
            .map(models::label)
            .unwrap_or_else(|| "off".into())
    }

    pub fn context_label(&self) -> String {
        models::context_label(&self.transcript.context, self.options.context_window)
    }

    pub fn upsert_thread(&mut self, thread: ThreadInfo) {
        if let Some(row) = self.threads.iter_mut().find(|row| row.id == thread.id) {
            *row = thread;
        } else {
            self.threads.push(thread);
        }
        self.threads
            .sort_by_key(|thread| std::cmp::Reverse(thread.id));
    }

    /// Apply the snapshot and details from a fresh attachment.
    pub fn attach_snapshot(&mut self, info: AttachedInfo) {
        let AttachedInfo {
            snapshot,
            active,
            session,
            thread,
            threads,
        } = info;
        self.session = session;
        self.threads = threads;
        self.threads
            .sort_by_key(|thread| std::cmp::Reverse(thread.id));
        if let Some(thread) = thread {
            self.title = thread.title.clone();
            self.upsert_thread(thread);
        }
        self.options = snapshot.options.clone();
        self.transcript.reset(snapshot.history.clone());
        self.burst_overrides.clear();
        self.minimap.clear();
        self.pending = snapshot.pending.clone();
        self.retryable = self.pending.is_empty() && snapshot.turn.retryable();
        if let Some(checkpoint) = snapshot.checkpoint() {
            self.transcript.compacted(checkpoint.covered_messages, None);
        }
        self.running = active;
        self.compacting = false;
        self.attached = true;
        self.attaching = false;
        self.attach_error = None;
        self.approvals.clear();
        self.instances.clear();
        self.running_subagents = 0;
        self.waiting_for_subagents = false;
        self.pending_settings = 0;
        self.auto_approve_previous = None;
        self.scroll_to_bottom = true;
        self.notice = if self.retryable {
            match snapshot.turn.last_outcome {
                Some(TurnOutcome::Cancelled) => Some(Notice::Note("Turn cancelled · Retry".into())),
                Some(TurnOutcome::Failed) => Some(Notice::Note("Turn failed · Retry".into())),
                Some(TurnOutcome::Interrupted) => {
                    Some(Notice::Note("Turn interrupted · Retry".into()))
                }
                _ => None,
            }
        } else {
            None
        };
    }

    pub fn attach_failed(&mut self, error: String) {
        self.attaching = false;
        self.attached = false;
        self.attach_error = Some(error);
    }

    pub fn disconnected(&mut self, error: String) {
        self.attached = false;
        self.attaching = false;
        self.running = false;
        self.compacting = false;
        self.instances.clear();
        self.running_subagents = 0;
        self.waiting_for_subagents = false;
        self.pending_settings = 0;
        self.pending.clear();
        self.retryable = false;
        self.approvals.clear();
        self.attach_error = Some(error);
        self.error("Disconnected. Reconnect to continue.");
    }

    /// Fold one server event into the chat's state.
    pub fn apply_server_event(&mut self, event: ServerEvent) {
        let kind = match event {
            ServerEvent::Agent(event) => {
                if event.thread != self.thread_id {
                    return;
                }
                event.kind
            }
            ServerEvent::WorkerWarning(message) => {
                self.error(message);
                return;
            }
            ServerEvent::Item(item) => {
                self.transcript.apply_item(item);
                return;
            }
            ServerEvent::SessionUpdated(session) => {
                if self
                    .session
                    .as_ref()
                    .is_some_and(|own| own.id == session.id)
                {
                    self.session = Some(session);
                }
                return;
            }
            ServerEvent::ThreadUpdated(thread) => {
                self.upsert_thread(thread.clone());
                if thread.id == self.thread_id {
                    self.title = thread.title.clone();
                    self.options.worker = thread.options.worker.clone();
                }
                return;
            }
            ServerEvent::Approval(request) => {
                if !self
                    .approvals
                    .iter()
                    .any(|approval| approval.id == request.id)
                {
                    self.approvals.push_back(request);
                }
                self.notice = None;
                return;
            }
            ServerEvent::Review(event) => {
                match event {
                    ReviewEvent::Started { call_id, .. } => {
                        self.transcript.review_started(&call_id)
                    }
                    ReviewEvent::Finished { call_id, .. } | ReviewEvent::Failed { call_id, .. } => {
                        self.transcript.review_finished(&call_id)
                    }
                }
                return;
            }
            ServerEvent::Settled(id) => {
                self.approvals.retain(|approval| approval.id != id);
                return;
            }
        };
        self.apply_agent_event(kind);
    }

    fn apply_agent_event(&mut self, kind: EventKind) {
        match kind {
            EventKind::CompactionStarted {
                id,
                automatic,
                instructions,
            } => {
                self.transcript.apply_compaction(CompactionRecord::Started {
                    id,
                    automatic,
                    instructions,
                });
                self.running = true;
                self.compacting = true;
                self.notice = None;
            }
            EventKind::CompactionEnded { id, outcome } => {
                if let CompactionOutcome::Completed {
                    covered_messages,
                    estimated_tokens,
                    ..
                } = &outcome
                {
                    self.transcript
                        .compacted(*covered_messages, Some(*estimated_tokens));
                    self.compacting = false;
                }
                self.transcript
                    .apply_compaction(CompactionRecord::Ended { id, outcome });
            }
            EventKind::TurnStarted { .. } => {
                self.running = true;
                self.compacting = false;
                self.retryable = false;
                self.transcript.clear_stream();
            }
            EventKind::SubagentActivity {
                running,
                waiting,
                mut instances,
            } => {
                instances.sort_by_key(|instance| !instance.running);
                self.instances = instances;
                self.running_subagents = running;
                self.waiting_for_subagents = waiting;
                self.worker_selected = self
                    .worker_selected
                    .min(self.instances.len().saturating_sub(1));
            }
            EventKind::TurnFinished { outcome, .. } => {
                self.running = false;
                self.running_subagents = 0;
                self.waiting_for_subagents = false;
                self.retryable = outcome != TurnOutcome::Completed;
                let label = match outcome {
                    TurnOutcome::Completed => None,
                    TurnOutcome::Cancelled => Some("Turn cancelled"),
                    TurnOutcome::Failed => Some("Turn failed"),
                    TurnOutcome::Interrupted => Some("Turn interrupted"),
                };
                if let Some(label) = label {
                    self.note(format!("{label} · Retry"));
                }
            }
            EventKind::QueueUpdated { pending } => {
                let empty = pending.is_empty();
                self.pending = pending;
                if empty
                    && matches!(
                        &self.notice,
                        Some(Notice::Note(message)) if message.starts_with("Message queued")
                    )
                {
                    self.notice = None;
                }
            }
            EventKind::QueueDropRejected { reason, .. } => {
                self.note(format!("Could not clear message: {reason}"));
            }
            EventKind::SteerRejected { reason } => self.error(reason),
            EventKind::RetryRejected { reason } => {
                if reason == "nothing to retry" {
                    self.retryable = false;
                }
                self.error(reason);
            }
            EventKind::ReasoningRequested => self.transcript.begin_reasoning(),
            EventKind::Delta { delta } => match delta {
                Delta::Text { text } => self.transcript.streaming.push_str(&text),
                Delta::Reasoning { text } => self.transcript.push_reasoning(&text),
                Delta::ToolCallStarted { .. } | Delta::ToolCallArguments { .. } => (),
            },
            EventKind::Committed { content } => {
                self.transcript.commit(content);
            }
            EventKind::ToolFinished(result) => self.transcript.finish_tool(result),
            EventKind::Configured {
                model,
                provider,
                context_window,
                reasoning,
            } => {
                let previous_model = (self.options.provider.clone(), self.options.model.clone());
                let previous_reasoning = self.options.reasoning;
                self.options.model = model.clone();
                self.options.context_window = context_window;
                self.options.provider = provider.clone();
                self.options.reasoning = reasoning;
                let mut changes = Vec::new();
                if previous_model != (provider.clone(), model.clone()) {
                    changes.push(format!("Model: {provider}:{model}"));
                }
                if previous_reasoning != reasoning {
                    changes.push(match reasoning {
                        Some(level) => format!("Reasoning: {level}"),
                        None => "Reasoning: provider default".into(),
                    });
                }
                let waiting = matches!(
                    &self.notice,
                    Some(Notice::Note(message)) if message == SETTINGS_PENDING
                );
                if self.pending_settings > 0 {
                    self.pending_settings -= 1;
                }
                if waiting && self.pending_settings == 0 {
                    self.notice = None;
                } else if !waiting && !changes.is_empty() {
                    self.note(changes.join(" · "));
                }
            }
            EventKind::ConfigureFailed { reason } => {
                if self.pending_settings > 0 {
                    self.pending_settings -= 1;
                }
                self.error(format!("Settings unchanged: {reason}"));
            }
            EventKind::Failed { error } => {
                if std::mem::take(&mut self.compacting) {
                    self.error(format!("Context unchanged: {error}"));
                } else {
                    self.error(error);
                }
            }
            EventKind::Idle { .. } => {
                if std::mem::take(&mut self.compacting) {
                    self.note("Compaction cancelled");
                } else if matches!(
                    &self.notice,
                    Some(Notice::Note(message)) if message.starts_with("Cancelling")
                ) {
                    self.notice = None;
                }
                self.running = false;
                self.transcript.clear_stream();
            }
            EventKind::ChildStopped {
                error: Some(error), ..
            } => self.error(error),
            _ => (),
        }
    }
}

/// Shown while a model switch is waiting for the running round to finish.
pub const SETTINGS_PENDING: &str = "Settings will change after this round";

/// What a chat panel's drawing and actions ask for, done in the update system.
pub enum ChatIntent {
    NewChat,
    NewThread,
    Fork,
    RenameThread(String),
    DeleteThread,
    PromoteThread,
    Reconnect,
    RefreshThreads,
    OpenThread(ThreadId),
    OpenSessions,
    Submit {
        steer: bool,
    },
    Stop,
    Retry,
    DropQueued(celeste_client::QueueId),
    Decide {
        id: u64,
        allow: bool,
    },
    SetAutoApprove(bool),
    ApplyModel(celeste_client::ModelConfig),
    SetWorker(Option<celeste_client::ModelConfig>),
    SetFavourite {
        config: celeste_client::ModelConfig,
        favourite: bool,
    },
    OpenModelPicker,
    OpenWorkerPicker,
    RetryServer,
    Compact(String),
    RequestStatus,
    StopWorker(String),
    OpenLink(String),
    OpenFile {
        path: std::path::PathBuf,
        line: Option<u32>,
    },
    PasteClipboardImage,
    AttachPaths(Vec<std::path::PathBuf>),
    CopyText(String),
}

fn attachment_label(file: &Attachment) -> String {
    format!(
        "{} · {}",
        file.name.as_deref().unwrap_or("Attachment"),
        file.media_type
    )
}

fn report_parts(text: &str) -> (String, &str) {
    if let Some((heading, body)) = text.split_once('\n') {
        if let Some(label) = heading.strip_prefix("Subagent ") {
            return (label.to_owned(), body);
        }
        if heading.starts_with("<subagent ")
            && let Some(body) = body.strip_suffix("\n</subagent>")
        {
            let attr = |name: &str| heading.split_once(name)?.1.split_once('"').map(|(v, _)| v);
            let role = attr("name=\"").unwrap_or("Subagent");
            let id = attr("id=\"").unwrap_or("?");
            return (format!("{role} #{id}"), body);
        }
    }
    ("Subagent".into(), text)
}

fn agent_id(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .and_then(one_line)
        .or_else(|| value.as_u64().map(|id| format!("#{id}")))
}

/// A short label for what a tool call is about, from its arguments.
pub fn argument_preview(name: &str, arguments: &serde_json::Value) -> Option<String> {
    // Providers may hand arguments over as raw JSON text, possibly cut short.
    let parsed;
    let arguments = match arguments {
        serde_json::Value::String(raw) => match serde_json::from_str::<serde_json::Value>(raw) {
            Ok(value) => {
                parsed = value;
                &parsed
            }
            Err(_) => return one_line(raw),
        },
        arguments => arguments,
    };
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| arguments.get(*key).and_then(serde_json::Value::as_str))
            .and_then(one_line)
    };
    match name {
        "spawn_agent" => Some(format!("{} — {}", field(&["agent"])?, field(&["task"])?)),
        "spawn_worker" => field(&["task"]),
        "send_worker" | "send_agent" => Some(format!(
            "{} — {}",
            agent_id(&arguments["id"])?,
            field(&["message"])?
        )),
        "wait_worker" | "wait_agent" => Some(
            arguments["ids"]
                .as_array()?
                .iter()
                .filter_map(agent_id)
                .collect::<Vec<_>>()
                .join(", "),
        ),
        "inspect_worker" | "close_worker" | "inspect_agent" | "close_agent" => {
            agent_id(&arguments["id"])
        }
        "web_fetch" => field(&["url"]),
        "web_search" => field(&["query"]),
        "read" | "write" | "edit" | "view_image" => field(&["path", "file_path"]),
        "bash" => field(&["command"]),
        _ => field(&[
            "path",
            "file_path",
            "file",
            "command",
            "cmd",
            "dir",
            "directory",
            "pattern",
            "query",
            "url",
            "name",
        ])
        .or_else(|| match arguments {
            serde_json::Value::Null => None,
            serde_json::Value::Object(map) if map.is_empty() => None,
            serde_json::Value::Array(items) if items.is_empty() => None,
            _ => serde_json::to_string(arguments)
                .ok()
                .and_then(|text| one_line(&text)),
        }),
    }
}

/// Collapse whitespace to a single line, or `None` when there's nothing left.
pub fn one_line(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// The display name for a tool call, folding worker coordination into verbs.
pub fn tool_action(name: &str) -> &str {
    match name {
        "spawn_agent" | "spawn_worker" => "delegate",
        "send_agent" | "send_worker" => "follow_up",
        "wait_agent" | "wait_worker" => "wait_for",
        "close_agent" | "close_worker" => "close",
        "list_agents" | "list_workers" => "workers",
        "inspect_agent" | "inspect_worker" => "inspect",
        other => other,
    }
}

/// Coordination calls are hidden when they succeeded; a failure stays visible.
pub fn hidden_tool(name: &str, failed: bool) -> bool {
    !failed
        && matches!(
            name,
            "list_agents"
                | "list_workers"
                | "inspect_agent"
                | "inspect_worker"
                | "wait_agent"
                | "wait_worker"
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use celeste_client::{
        CompactionId, HistoryItem, ServerExtension, ServerItem, StatusId, StatusRecord, ThreadId,
        TurnStatus,
    };
    use celeste_core::{Message, Part, Reasoning, Role, ToolCall, ToolOutput, ToolResult};

    fn history(items: Vec<ServerItem>) -> ServerHistory {
        ServerHistory::from_items(items)
    }

    #[test]
    fn a_user_message_is_one_card_with_its_attachments() {
        let mut transcript = Transcript::default();
        transcript.commit(Message::new(
            Role::User,
            vec![
                Part::text("look"),
                Part::Attachment(Attachment {
                    name: Some("shot.png".into()),
                    pages: None,
                    media_type: "image/png".into(),
                    data: vec![1],
                }),
            ],
        ));
        assert_eq!(transcript.entries.len(), 1);
        match &transcript.entries[0] {
            Entry::User { text, attachments } => {
                assert_eq!(text, "look");
                let labels: Vec<&str> = attachments.iter().map(|a| a.label.as_str()).collect();
                assert_eq!(labels, &["shot.png · image/png"]);
            }
            _ => panic!("expected a user entry"),
        }
        assert_eq!(transcript.messages, 1);
    }

    #[test]
    fn tool_calls_pair_with_results_and_keep_their_state() {
        let mut transcript = Transcript::default();
        let call = ToolCall::new("c1", "read", serde_json::json!({"path": "src/lib.rs"}));
        transcript.commit(Message::tool_use(vec![call.clone()]));
        assert_eq!(transcript.entries.len(), 1);
        transcript.review_started("c1");
        match &transcript.entries[0] {
            Entry::Tool(tool) => {
                assert!(tool.reviewing);
                assert!(!tool.done());
                assert_eq!(tool.preview().as_deref(), Some("src/lib.rs"));
                assert_eq!(tool.target_path().as_deref(), Some("src/lib.rs"));
            }
            _ => panic!("expected a tool entry"),
        }
        transcript.finish_tool(ToolResult::ok("c1", "read", ToolOutput::text("contents")));
        match &transcript.entries[0] {
            Entry::Tool(tool) => {
                assert!(tool.done());
                assert!(!tool.failed());
                assert!(!tool.reviewing);
                assert_eq!(tool.result.as_ref().unwrap().text(), "contents");
            }
            _ => panic!("expected a tool entry"),
        }
        // A result without its call (replayed history) still becomes a row.
        transcript.commit(Message::answers(vec![ToolResult::denied(
            "other",
            "bash",
            celeste_core::DeniedBy::User,
            "no",
        )]));
        assert_eq!(transcript.entries.len(), 2);
        match &transcript.entries[1] {
            Entry::Tool(tool) => {
                assert!(tool.failed());
                assert!(tool.target_path().is_none());
            }
            _ => panic!("expected a tool entry"),
        }
    }

    #[test]
    fn reasoning_streams_into_one_row_and_is_committed_once() {
        let mut transcript = Transcript::default();
        transcript.begin_reasoning();
        assert!(transcript.pending_reasoning);
        transcript.push_reasoning("thinking");
        assert!(!transcript.pending_reasoning);
        transcript.streaming.push_str("hello");
        transcript.commit(Message::assistant("hello"));
        // The reasoning row is kept, marked done, and the streamed text cleared.
        assert!(transcript.streaming.is_empty());
        let mut reasoning = 0;
        for entry in &transcript.entries {
            if let Entry::Reasoning(row) = entry {
                reasoning += 1;
                assert!(row.done);
                assert_eq!(row.text, "thinking");
            }
        }
        assert_eq!(reasoning, 1);
        assert!(matches!(
            transcript.entries.last(),
            Some(Entry::Assistant { text, .. }) if text == "hello"
        ));
    }

    #[test]
    fn compaction_and_status_pairs_fold_into_one_row() {
        let mut transcript = Transcript::default();
        transcript.apply_item(ServerItem::Compaction(CompactionRecord::Started {
            id: CompactionId(1),
            automatic: false,
            instructions: Some("keep dates".into()),
        }));
        assert!(!transcript.can_compact());
        transcript.commit(Message::user("hi"));
        transcript.commit(Message::assistant("hello"));
        assert!(transcript.can_compact());
        transcript.apply_item(ServerItem::Compaction(CompactionRecord::Ended {
            id: CompactionId(1),
            outcome: CompactionOutcome::Completed {
                summary: "done".into(),
                covered_messages: 2,
                estimated_tokens: 900,
            },
        }));
        transcript.compacted(2, Some(900));
        assert!(!transcript.can_compact());
        assert_eq!(transcript.context, Context::Compacted(Some(900)));
        assert_eq!(
            transcript
                .entries
                .iter()
                .filter(|entry| matches!(entry, Entry::Compaction(_)))
                .count(),
            1
        );

        transcript.apply_item(ServerItem::Custom(ServerExtension::Status(
            StatusRecord::Requested { id: StatusId(1) },
        )));
        transcript.apply_item(ServerItem::Custom(ServerExtension::Status(
            StatusRecord::Received {
                id: StatusId(1),
                report: StatusReport {
                    summary: "on track".into(),
                    completed: vec!["built".into()],
                    in_progress: vec![],
                    blockers: vec![],
                    next_steps: vec![],
                },
            },
        )));
        assert_eq!(
            transcript
                .entries
                .iter()
                .filter(|entry| matches!(entry, Entry::Status(_)))
                .count(),
            1
        );
        match transcript.entries.last().unwrap() {
            Entry::Status(StatusRow {
                state: StatusState::Report(report),
                ..
            }) => assert_eq!(report.summary, "on track"),
            _ => panic!("expected a status report"),
        }
    }

    #[test]
    fn a_snapshot_restores_history_and_retry_state() {
        let mut state = ChatState::new(ThreadId(7), Some(3), "Chat".into());
        let snapshot = celeste_client::SessionSnapshot {
            id: ThreadId(7),
            options: SessionOptions::new("deepseek", "deepseek-flash"),
            history: history(vec![
                HistoryItem::Message(Message::user("hi")),
                HistoryItem::Message(Message::assistant("hello")),
            ]),
            turn: TurnStatus {
                active: None,
                last_outcome: Some(TurnOutcome::Cancelled),
            },
            pending: vec![],
        };
        state.attach_snapshot(AttachedInfo {
            snapshot,
            active: false,
            session: None,
            thread: None,
            threads: vec![],
        });
        assert!(state.attached);
        assert!(state.retryable);
        assert_eq!(state.transcript.entries.len(), 2);
        assert!(matches!(
            state.notice,
            Some(Notice::Note(ref text)) if text == "Turn cancelled · Retry"
        ));
    }

    #[test]
    fn live_events_update_turn_and_settings_state() {
        let mut state = ChatState::new(ThreadId(1), Some(2), "Chat".into());
        state.apply_server_event(ServerEvent::Agent(celeste_client::Event::new(
            ThreadId(1),
            EventKind::TurnStarted {
                turn: celeste_client::TurnId(1),
            },
        )));
        assert!(state.running);
        state.apply_server_event(ServerEvent::Agent(celeste_client::Event::new(
            ThreadId(1),
            EventKind::Delta {
                delta: Delta::Text { text: "hi".into() },
            },
        )));
        assert_eq!(state.transcript.streaming, "hi");
        state.apply_server_event(ServerEvent::Agent(celeste_client::Event::new(
            ThreadId(1),
            EventKind::TurnFinished {
                turn: celeste_client::TurnId(1),
                outcome: TurnOutcome::Failed,
            },
        )));
        assert!(!state.running);
        assert!(state.retryable);

        // Configured updates options and clears the pending settings note.
        state.options = SessionOptions::new("deepseek", "old");
        state.pending_settings = 1;
        state.note(SETTINGS_PENDING);
        state.apply_server_event(ServerEvent::Agent(celeste_client::Event::new(
            ThreadId(1),
            EventKind::Configured {
                model: "new".into(),
                provider: "deepseek".into(),
                context_window: Some(1000),
                reasoning: Some(Reasoning::High),
            },
        )));
        assert_eq!(state.options.model, "new");
        assert_eq!(state.options.reasoning, Some(Reasoning::High));
        assert_eq!(state.options.context_window, Some(1000));
        assert_eq!(state.pending_settings, 0);
        assert!(state.notice.is_none());
    }

    #[test]
    fn approvals_are_queued_once_and_settled() {
        let mut state = ChatState::new(ThreadId(1), Some(2), "Chat".into());
        let approval = Approval {
            id: 9,
            subagent: None,
            call: ToolCall::new("c1", "bash", serde_json::json!({"command": "ls"})),
            reason: Some("asks first".into()),
        };
        state.apply_server_event(ServerEvent::Approval(approval.clone()));
        state.apply_server_event(ServerEvent::Approval(approval.clone()));
        assert_eq!(state.approvals.len(), 1);
        state.apply_server_event(ServerEvent::Settled(9));
        assert!(state.approvals.is_empty());
    }

    #[test]
    fn default_state_waits_for_restored_panel_fields() {
        let mut state = ChatState::default();
        assert!(!state.initialized);
        state.sync_from_panel(ThreadId(7), Some(3), "Restored".into());
        assert!(state.initialized);
        assert_eq!(state.thread_id, ThreadId(7));
        assert_eq!(state.session_id, Some(3));
        assert_eq!(state.title, "Restored");
        assert!(ChatState::new(ThreadId(1), None, "New".into()).initialized);
    }

    #[test]
    fn previews_name_what_a_call_targets() {
        assert_eq!(
            argument_preview("bash", &serde_json::json!({"command": "cargo test"})).as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            argument_preview(
                "web_fetch",
                &serde_json::json!({"url": "https://example.com"})
            )
            .as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            argument_preview("read", &serde_json::json!("{\"path\":\"a.rs\"}")).as_deref(),
            Some("a.rs")
        );
        assert!(argument_preview("custom", &serde_json::json!({})).is_none());
        assert_eq!(
            report_parts("Subagent Reviewer #3\nLooks good").0,
            "Reviewer #3"
        );
        assert!(!hidden_tool("list_workers", true));
        assert!(hidden_tool("list_workers", false));
        assert!(!hidden_tool("read", false));
    }
}
