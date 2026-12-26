//! Status bar items for the Celeste panels: the chat's connection, model,
//! worker, approvals and progress; the list's server and session count.
use bedtime::workbench::status::{PanelStatus, Tone};
use bevy::prelude::*;

use crate::celeste::chat::CelesteChatPanel;
use crate::celeste::list::{CelesteListState, CelestePanel};
use crate::celeste::models::{label, short_name};
use crate::celeste::state::ChatState;
use crate::celeste::worker::{CelesteConnection, ServerStatus};

/// The status bar item for a focused chat panel.
pub fn item(world: &World, panel: Entity, status: &mut PanelStatus) {
    if world.get::<CelesteChatPanel>(panel).is_none() {
        return;
    }
    let Some(state) = world.get::<ChatState>(panel) else {
        return;
    };

    if let Some(error) = &state.attach_error {
        status.add(Tone::Error, "offline").tooltip(error.clone());
    } else if !state.attached {
        status.add(Tone::Weak, "connecting…");
    }

    if !state.options.provider.is_empty() && !state.options.model.is_empty() {
        status.add(
            Tone::Weak,
            format!(
                "{} {}",
                state.options.provider,
                short_name(&state.options.model)
            ),
        );
    }

    if let Some(worker) = &state.options.worker {
        status
            .add(Tone::Weak, format!("worker: {}", short_name(&worker.model)))
            .tooltip(format!("Worker model: {}", label(worker)));
    }

    if state.auto_approve() {
        status
            .add(Tone::Warning, "auto-approve")
            .tooltip("Tool calls are automatically reviewed and approved in this session");
    }

    let usage = state.context_label();
    if !usage.is_empty() {
        status.add(Tone::Weak, usage);
    }

    if !state.approvals.is_empty() {
        let count = state.approvals.len();
        let text = if count == 1 {
            "approval needed".to_owned()
        } else {
            format!("{count} approvals needed")
        };
        status.add(Tone::Warning, text);
    } else if state.compacting {
        status.add(Tone::Normal, "compacting…");
    } else if state.running {
        status.add(Tone::Normal, "working…");
    }

    if state.running_subagents > 0 {
        let count = state.running_subagents;
        let text = if state.waiting_for_subagents {
            format!("waiting for {count} workers")
        } else {
            format!("{count} workers running")
        };
        status.add(Tone::Normal, text);
    }
}

/// The status bar item for the Celeste session list.
pub fn list_item(world: &World, panel: Entity, status: &mut PanelStatus) {
    if world.get::<CelestePanel>(panel).is_none() {
        return;
    }
    let Some(state) = world.get::<CelesteListState>(panel) else {
        return;
    };
    let server = world
        .get_resource::<CelesteConnection>()
        .map_or(ServerStatus::Starting, |connection| {
            connection.server.clone()
        });
    match server {
        ServerStatus::Starting => {
            status.add(Tone::Weak, "starting server…");
        }
        ServerStatus::Error(error) => {
            status.add(Tone::Error, "server unavailable").tooltip(error);
        }
        ServerStatus::Ready => {
            if state.loading && !state.loaded {
                status.add(Tone::Weak, "loading sessions…");
            } else {
                let count = state.sessions.len();
                let text = if count == 1 {
                    "1 session".to_owned()
                } else {
                    format!("{count} sessions")
                };
                status.add(Tone::Weak, text);
            }
        }
    }
}

/// What the global status bar shows while Celeste chats are working.
pub fn activity(world: &mut World) {
    let mut working = 0;
    for state in world.query::<&ChatState>().iter(world) {
        if state.busy() {
            working += 1;
        }
    }
    let text = match working {
        0 => None,
        1 => Some("Celeste…".to_owned()),
        count => Some(format!("Celeste ({count} chats)…")),
    };
    if let Some(mut activity) =
        world.get_resource_mut::<bedtime::workbench::status::StatusActivity>()
    {
        activity.set("Celeste", text);
    }
}
