//! Ambient telemetry, live phase labels, and custom-painted angelcore
//! indicators for Celeste chat panels.
//!
//! The heavy GPU effect lives in `shader.rs` (`halo.wgsl`); this module owns
//! the pure mood/phase/context logic and the crisp vector indicators drawn
//! directly with `egui::Painter` (celestial spinner, thinking motes, review
//! pulse, and the floating-bar context halo ring).
use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use bedtime::ui::{MotionPolicy, UiContext, egui, theme};

use crate::celeste::state::{ChatState, Context, Entry, Notice, tool_action};

/// Ambient state for a single chat panel, ordered by visual priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbientMood {
    Idle,
    Thinking,
    ToolRunning,
    Streaming,
    Compacting,
    AwaitingApproval,
    Error,
}

/// Specific, human-readable description of what Celeste is doing right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePhase {
    pub label: String,
    pub mood: AmbientMood,
}

/// Derive the panel's ambient mood from its live state.
pub fn mood_for(state: &ChatState) -> AmbientMood {
    if !state.approvals.is_empty() {
        return AmbientMood::AwaitingApproval;
    }
    if state.attach_error.is_some() || matches!(state.notice, Some(Notice::Error(_))) {
        return AmbientMood::Error;
    }
    if state.compacting {
        return AmbientMood::Compacting;
    }
    let live_reasoning = state.transcript.pending_reasoning
        || matches!(
            state.transcript.entries.last(),
            Some(Entry::Reasoning(row)) if !row.done
        );
    if live_reasoning {
        return AmbientMood::Thinking;
    }
    if !state.transcript.streaming.trim().is_empty() {
        return AmbientMood::Streaming;
    }
    if state.running
        && state
            .transcript
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::Tool(tool) if !tool.done()))
    {
        return AmbientMood::ToolRunning;
    }
    if state.running {
        return AmbientMood::Thinking;
    }
    AmbientMood::Idle
}

/// Describe the active phase for the composer status and active burst headers.
pub fn live_phase(state: &ChatState) -> Option<LivePhase> {
    if state.compacting {
        return Some(LivePhase {
            label: "Compacting context…".into(),
            mood: AmbientMood::Compacting,
        });
    }
    if !state.running {
        return None;
    }
    if state.waiting_for_subagents && state.running_subagents > 0 {
        let count = state.running_subagents;
        let noun = if count == 1 { "worker" } else { "workers" };
        return Some(LivePhase {
            label: format!("Waiting on {count} {noun}…"),
            mood: AmbientMood::Thinking,
        });
    }
    if let Some(Entry::Tool(tool)) = state
        .transcript
        .entries
        .iter()
        .rev()
        .find(|entry| matches!(entry, Entry::Tool(tool) if !tool.done()))
    {
        let label = match tool.name.as_str() {
            "bash" | "shell" => "Running bash…".into(),
            "edit" | "write" => "Editing file…".into(),
            "read" | "view_image" => "Reading file…".into(),
            "web_search" | "web_fetch" => "Searching web…".into(),
            "spawn_worker" | "spawn_agent" => "Spawning worker…".into(),
            "wait_worker" | "wait_agent" => "Waiting on worker…".into(),
            other => format!("Running {}…", tool_action(other)),
        };
        return Some(LivePhase {
            label,
            mood: AmbientMood::ToolRunning,
        });
    }
    if !state.transcript.streaming.trim().is_empty() {
        return Some(LivePhase {
            label: "Responding…".into(),
            mood: AmbientMood::Streaming,
        });
    }
    Some(LivePhase {
        label: "Computing…".into(),
        mood: AmbientMood::Thinking,
    })
}

/// Fraction of the model's context window currently used, clamped to `0..=1`.
pub fn context_ratio(context: &Context, window: Option<u32>) -> Option<f32> {
    let window = window.filter(|&w| w > 0)?;
    let tokens = match context {
        Context::Reported(usage) => usage.input_tokens + usage.output_tokens,
        Context::Compacted(Some(tokens)) => *tokens,
        Context::Compacted(None) | Context::Unknown => return None,
    };
    Some((tokens as f32 / window as f32).clamp(0.0, 1.0))
}

/// Accent color matching an `AmbientMood` for vector glyphs.
pub fn mood_glyph_color(mood: AmbientMood, context: &UiContext<'_>) -> egui::Color32 {
    let palette = &context.theme.palette;
    match mood {
        AmbientMood::AwaitingApproval => theme::color(palette.warning),
        AmbientMood::Error => theme::color(palette.error),
        AmbientMood::ToolRunning => theme::color(palette.terminal[6]),
        AmbientMood::Streaming => egui::Color32::from_rgb(240, 204, 228),
        AmbientMood::Thinking | AmbientMood::Compacting | AmbientMood::Idle => {
            theme::color(palette.terminal[5])
        }
    }
}

/// Custom-painted animated angelcore spinner: a crisp rotating halo arc with
/// a bright leading starlight tip.
pub fn paint_celestial_spinner(ui: &mut egui::Ui, size: f32, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let animate = MotionPolicy::of(ui).enabled;
    let t = if animate {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
        ui.input(|i| i.time) as f32
    } else {
        0.0
    };

    let painter = ui.painter();
    let center = rect.center();
    let radius = size * 0.38;
    let stroke_w = (size * 0.11).max(1.25);

    // Faint full halo track.
    painter.circle_stroke(
        center,
        radius,
        egui::Stroke::new(stroke_w, color.gamma_multiply(0.18)),
    );

    // Rotating luminous arc (~210 degrees).
    let start = t * 3.2;
    let span = TAU * 0.58;
    let steps = 16;
    let pts: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let a = start + span * (i as f32 / steps as f32);
            egui::pos2(center.x + a.cos() * radius, center.y + a.sin() * radius)
        })
        .collect();
    painter.add(egui::Shape::line(
        pts,
        egui::Stroke::new(stroke_w, color.gamma_multiply(0.85)),
    ));

    // Bright leading tip dot.
    let tip_angle = start + span;
    let tip = egui::pos2(
        center.x + tip_angle.cos() * radius,
        center.y + tip_angle.sin() * radius,
    );
    painter.circle_filled(tip, stroke_w * 0.9, color);
}

/// Custom-painted animated computing glyph: a clean, breathing 4-point
/// celestial star (crisp even at 12-13px).
pub fn paint_thinking_glyph(ui: &mut egui::Ui, size: f32, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let animate = MotionPolicy::of(ui).enabled;
    let t = if animate {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
        ui.input(|i| i.time) as f32
    } else {
        0.0
    };

    let painter = ui.painter();
    let center = rect.center();
    let breath = 0.5 + 0.5 * (t * 2.8).sin();
    let outer = size * (0.34 + 0.12 * breath);
    let inner = outer * 0.28;

    // Soft halo glow behind the star.
    painter.circle_filled(
        center,
        outer * 0.95,
        color.gamma_multiply(0.10 + 0.12 * breath),
    );

    // Crisp 4-point star (two thin intersecting diamonds).
    let vert = vec![
        egui::pos2(center.x, center.y - outer),
        egui::pos2(center.x + inner, center.y),
        egui::pos2(center.x, center.y + outer),
        egui::pos2(center.x - inner, center.y),
    ];
    let horiz = vec![
        egui::pos2(center.x - outer, center.y),
        egui::pos2(center.x, center.y - inner),
        egui::pos2(center.x + outer, center.y),
        egui::pos2(center.x, center.y + inner),
    ];
    let star_color = color.gamma_multiply(0.70 + 0.30 * breath);
    painter.add(egui::Shape::convex_polygon(
        vert,
        star_color,
        egui::Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        horiz,
        star_color,
        egui::Stroke::NONE,
    ));
}

/// Custom-painted warm pulsing halo dot for tools awaiting approval review.
pub fn paint_review_pulse(ui: &mut egui::Ui, size: f32, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let animate = MotionPolicy::of(ui).enabled;
    let t = if animate {
        ui.ctx().request_repaint_after(Duration::from_millis(24));
        ui.input(|i| i.time) as f32
    } else {
        0.0
    };

    let painter = ui.painter();
    let center = rect.center();
    let phase = (t * 1.4).fract();
    let ring_r = size * (0.22 + 0.24 * phase);
    let ring_alpha = (1.0 - phase) * 0.65;
    painter.circle_stroke(
        center,
        ring_r,
        egui::Stroke::new(1.2, color.gamma_multiply(ring_alpha)),
    );
    painter.circle_filled(center, size * 0.20, color);
}

/// Paint a tiny 14x14 circular halo gauge representing context window fill.
/// Uses icy-cerulean below 72%, warm warning 72-90%, and rose above 90%.
pub fn paint_context_ring(
    ui: &mut egui::Ui,
    size: f32,
    ratio: Option<f32>,
    context: &UiContext<'_>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let palette = &context.theme.palette;
    let painter = ui.painter();
    let center = rect.center();
    let radius = (size * 0.42).max(3.0);
    let stroke_w = (size * 0.14).max(1.5);

    // Subtle track ring.
    painter.circle_stroke(
        center,
        radius,
        egui::Stroke::new(stroke_w, theme::color(palette.border).gamma_multiply(0.9)),
    );

    if let Some(fill) = ratio {
        let clamped = fill.clamp(0.0, 1.0);
        if clamped > 0.01 {
            let color = if clamped >= 0.90 {
                theme::color(palette.error)
            } else if clamped >= 0.72 {
                theme::color(palette.warning)
            } else {
                theme::color(palette.terminal[6])
            };
            let steps = ((clamped * 24.0).ceil() as usize).max(3);
            let pts: Vec<egui::Pos2> = (0..=steps)
                .map(|i| {
                    let a = -FRAC_PI_2 + TAU * clamped * (i as f32 / steps as f32);
                    egui::pos2(center.x + a.cos() * radius, center.y + a.sin() * radius)
                })
                .collect();
            painter.add(egui::Shape::line(pts, egui::Stroke::new(stroke_w, color)));
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use celeste_client::Approval;
    use celeste_core::{ToolCall, ToolOutput, ToolResult, Usage};

    use crate::celeste::state::{ReasoningRow, ToolRow};

    fn chat_state() -> ChatState {
        ChatState::default()
    }

    fn approval() -> Approval {
        Approval {
            id: 1,
            subagent: None,
            call: ToolCall::new("call-1", "read", serde_json::json!({})),
            reason: None,
        }
    }

    fn pending_tool(name: &str) -> Entry {
        Entry::Tool(ToolRow {
            name: name.into(),
            arguments: None,
            result: None,
            expanded: false,
            reviewing: false,
            view: None,
        })
    }

    fn finished_tool() -> Entry {
        Entry::Tool(ToolRow {
            name: "read".into(),
            arguments: None,
            result: Some(ToolResult::ok("call-1", "read", ToolOutput::text("ok"))),
            expanded: false,
            reviewing: false,
            view: None,
        })
    }

    fn reasoning(done: bool) -> Entry {
        Entry::Reasoning(ReasoningRow {
            text: "thinking".into(),
            expanded: false,
            done,
        })
    }

    #[test]
    fn approval_outranks_everything() {
        let mut state = chat_state();
        state.approvals.push_back(approval());
        state.attach_error = Some("offline".into());
        state.notice = Some(Notice::Error("boom".into()));
        state.compacting = true;
        state.transcript.pending_reasoning = true;
        state.transcript.streaming = "hi".into();
        state.running = true;
        state.transcript.entries.push(pending_tool("read"));
        assert_eq!(mood_for(&state), AmbientMood::AwaitingApproval);
    }

    #[test]
    fn error_outranks_compacting_and_thinking() {
        let mut state = chat_state();
        state.notice = Some(Notice::Error("boom".into()));
        state.compacting = true;
        state.transcript.pending_reasoning = true;
        assert_eq!(mood_for(&state), AmbientMood::Error);

        let mut state = chat_state();
        state.attach_error = Some("offline".into());
        state.compacting = true;
        assert_eq!(mood_for(&state), AmbientMood::Error);

        let mut state = chat_state();
        state.notice = Some(Notice::Note("queued".into()));
        assert_eq!(mood_for(&state), AmbientMood::Idle);
    }

    #[test]
    fn compacting_outranks_thinking_and_streaming() {
        let mut state = chat_state();
        state.compacting = true;
        state.transcript.pending_reasoning = true;
        state.transcript.streaming = "hi".into();
        state.running = true;
        assert_eq!(mood_for(&state), AmbientMood::Compacting);
    }

    #[test]
    fn thinking_outranks_streaming_and_tool_running() {
        let mut state = chat_state();
        state.running = true;
        state.transcript.streaming = "hello".into();
        state.transcript.entries.push(pending_tool("read"));
        state.transcript.pending_reasoning = true;
        assert_eq!(mood_for(&state), AmbientMood::Thinking);

        let mut state = chat_state();
        state.running = true;
        state.transcript.streaming = "hello".into();
        state.transcript.entries.push(pending_tool("read"));
        state.transcript.entries.push(reasoning(false));
        assert_eq!(mood_for(&state), AmbientMood::Thinking);
    }

    #[test]
    fn streaming_outranks_tool_running() {
        let mut state = chat_state();
        state.running = true;
        state.transcript.streaming = "partial".into();
        state.transcript.entries.push(pending_tool("read"));
        assert_eq!(mood_for(&state), AmbientMood::Streaming);

        state.transcript.streaming = "  \n ".into();
        assert_eq!(mood_for(&state), AmbientMood::ToolRunning);
    }

    #[test]
    fn tool_running_outranks_plain_thinking() {
        let mut state = chat_state();
        state.running = true;
        state.transcript.entries.push(pending_tool("read"));
        assert_eq!(mood_for(&state), AmbientMood::ToolRunning);

        let mut state = chat_state();
        state.running = true;
        state.transcript.entries.push(finished_tool());
        assert_eq!(mood_for(&state), AmbientMood::Thinking);

        let mut state = chat_state();
        state.transcript.entries.push(pending_tool("read"));
        assert_eq!(mood_for(&state), AmbientMood::Idle);
    }

    #[test]
    fn idle_and_finished_reasoning() {
        let mut state = chat_state();
        assert_eq!(mood_for(&state), AmbientMood::Idle);

        state.transcript.entries.push(reasoning(true));
        assert_eq!(mood_for(&state), AmbientMood::Idle);

        state.transcript.streaming = "answer".into();
        assert_eq!(mood_for(&state), AmbientMood::Streaming);
    }

    #[test]
    fn live_phase_names_the_active_step() {
        let mut state = chat_state();
        assert_eq!(live_phase(&state), None);

        state.running = true;
        assert_eq!(live_phase(&state).unwrap().label, "Computing…");

        state.transcript.entries.push(pending_tool("bash"));
        assert_eq!(live_phase(&state).unwrap().label, "Running bash…");

        state.waiting_for_subagents = true;
        state.running_subagents = 2;
        assert_eq!(live_phase(&state).unwrap().label, "Waiting on 2 workers…");

        state.compacting = true;
        assert_eq!(live_phase(&state).unwrap().label, "Compacting context…");
    }

    #[test]
    fn context_ratio_uses_reported_and_compacted_tokens() {
        let reported = Context::Reported(Usage {
            input_tokens: 40,
            output_tokens: 10,
            ..Usage::default()
        });
        assert_eq!(context_ratio(&reported, Some(100)), Some(0.5));
        assert_eq!(context_ratio(&reported, Some(25)), Some(1.0));
        assert_eq!(context_ratio(&reported, Some(0)), None);
        assert_eq!(context_ratio(&reported, None), None);

        assert_eq!(
            context_ratio(&Context::Compacted(Some(25)), Some(100)),
            Some(0.25)
        );
        assert_eq!(context_ratio(&Context::Compacted(None), Some(100)), None);
        assert_eq!(context_ratio(&Context::Unknown, Some(100)), None);
    }
}
