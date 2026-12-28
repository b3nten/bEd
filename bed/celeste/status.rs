//! Celeste in the global status bar: the angel and a busy chat count,
//! shown while any are working or while approvals are waiting, with each
//! chat's state on hover.
use crate::titlebar::TitlebarIcons;
use bedtime::ui::{BuiltinIcon, IconSource};
use bedtime::workbench::status::{GlobalStatus, Tone};
use bevy::prelude::*;

use crate::celeste::state::ChatState;

/// A global status item (`app.add_global_status`): how many Celeste chats
/// are busy, hidden while idle unless a chat needs approval, with the active
/// chats and their state on hover.
pub fn global_item(world: &World, status: &mut GlobalStatus) {
    let Some(mut query) = world.try_query::<&ChatState>() else {
        return;
    };
    let mut busy = 0usize;
    let mut approvals = 0usize;
    let mut chats: Vec<(String, String, bool)> = Vec::new();
    for state in query.iter(world) {
        let waiting = state.approvals.len();
        let working = state.busy();
        if !working && waiting == 0 {
            continue;
        }
        if working {
            busy += 1;
        }
        approvals += waiting;
        let title = match state.title.trim() {
            "" => "Chat".to_owned(),
            title => title.to_owned(),
        };
        chats.push((title, detail(state, waiting), waiting > 0));
    }
    if busy == 0 && approvals == 0 {
        return;
    }
    chats.sort_by(|a, b| a.0.cmp(&b.0));
    let icon = world
        .get_resource::<TitlebarIcons>()
        .map(|icons| IconSource::Asset(icons.celeste.clone()))
        .unwrap_or(IconSource::Builtin(BuiltinIcon::Bot));
    let item = status.item(icon);
    if busy > 0 {
        item.count(busy);
    }
    item.heading("Celeste");
    for (title, detail, needs_approval) in chats {
        let row = item.row(title, detail);
        if needs_approval {
            row.tone(Tone::Warning);
        }
    }
}

/// What a chat is doing, for its row: its approval or progress, and any
/// workers running for it.
fn detail(state: &ChatState, approvals: usize) -> String {
    let mut parts = Vec::new();
    if approvals > 0 {
        parts.push(if approvals == 1 {
            "1 approval needed".to_owned()
        } else {
            format!("{approvals} approvals needed")
        });
    } else if state.compacting {
        parts.push("compacting…".to_owned());
    } else if state.running {
        parts.push("working…".to_owned());
    }
    if state.running_subagents > 0 {
        let count = state.running_subagents;
        parts.push(if state.waiting_for_subagents {
            format!("waiting for {count} workers")
        } else {
            format!("{count} workers running")
        });
    }
    if parts.is_empty() {
        "idle".to_owned()
    } else {
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use celeste_client::{Approval, ThreadId};
    use celeste_core::ToolCall;

    fn chat(title: &str) -> ChatState {
        ChatState::new(ThreadId::FIRST, None, title.to_owned())
    }

    fn approval() -> Approval {
        Approval {
            id: 1,
            subagent: None,
            call: ToolCall::new("call-1", "read", serde_json::json!({})),
            reason: None,
        }
    }

    #[test]
    fn idle_chats_leave_the_indicator_hidden() {
        let mut world = World::new();
        world.spawn(chat("Idle"));
        let mut status = GlobalStatus::default();
        global_item(&world, &mut status);
        assert!(status.items().is_empty());
    }

    #[test]
    fn busy_chats_are_counted_with_details_on_hover() {
        let mut world = World::new();
        let mut first = chat("First");
        first.running = true;
        let mut second = chat("Second");
        second.running = true;
        second.compacting = true;
        world.spawn(first);
        world.spawn(second);
        let mut status = GlobalStatus::default();
        global_item(&world, &mut status);
        let described = status.items()[0].described();
        assert_eq!(described.lines().next(), Some("2"));
        assert!(described.contains("Celeste"));
        assert!(described.contains("First: working…"));
        assert!(described.contains("Second: compacting…"));
    }

    #[test]
    fn approvals_show_the_indicator_even_when_no_chat_is_busy() {
        let mut world = World::new();
        let mut state = chat("Waiting");
        state.approvals.push_back(approval());
        world.spawn(state);
        let mut status = GlobalStatus::default();
        global_item(&world, &mut status);
        let item = &status.items()[0];
        assert!(item.described().contains("Waiting: 1 approval needed"));
        assert_eq!(item.rows().next().map(|row| row.tone), Some(Tone::Warning));
    }
}
