//! Transcript timeline: grouping runs of tool and reasoning work into
//! [`WorkBurst`]s, and painting the transcript's interactive minimap rail.
//!
//! Both halves are independent of the Bevy world: grouping and summaries are
//! pure data over [`Entry`] slices, and the minimap rail paints into an egui
//! [`egui::Ui`] from a [`MinimapState`] snapshot. The chat panel builds that
//! snapshot from its layout and applies [`MinimapState::pending_scroll_y`].
use bedtime::ui::{Tip as _, UiContext, egui, theme};

use crate::celeste::state::{Entry, hidden_tool, one_line};

/// One unit of the transcript: a standalone entry, or a grouped run of work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranscriptSegment {
    /// The entry at this index in the transcript, drawn on its own.
    Single(usize),
    /// A contiguous run of reasoning and tool entries with at least two
    /// visible work items, drawn inside one collapsed wrapper.
    Burst(WorkBurst),
}

/// A contiguous run of reasoning and tool entries that the transcript folds
/// into a single work summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkBurst {
    /// Index of the first entry in `entries` covered by this burst.
    pub start: usize,
    /// Exclusive end index in `entries`.
    pub end: usize,
    /// Whether this burst is still running: it reaches the end of `entries`
    /// while the turn is running or reasoning is pending, or it contains a
    /// visible unfinished tool or reasoning row.
    pub active: bool,
    /// `edit` and `write` calls.
    pub edits: usize,
    /// `read` and `view_image` calls.
    pub reads: usize,
    /// `bash`, `shell`, and `host_info` calls.
    pub commands: usize,
    /// Search, grep, find, glob, `web_search`, and `web_fetch` calls.
    pub searches: usize,
    /// Any other visible tool calls.
    pub other_tools: usize,
    /// Visible tools that failed.
    pub failed: usize,
    /// Reasoning rows with non-empty text, or that are not done yet.
    pub thoughts: usize,
    /// Visible tools that have not finished yet.
    pub running: usize,
    /// Deduped target paths from `edit` and `write` calls, in first-seen
    /// order, capped at eight.
    pub touched_paths: Vec<String>,
}

/// The visual tone of one part of a work burst summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryTone {
    Normal,
    Success,
    Error,
    Muted,
    Running,
}

/// One piece of a [`WorkBurst`] summary, such as `"3 edits"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryPart {
    pub text: String,
    pub tone: SummaryTone,
}

impl WorkBurst {
    fn collect(
        entries: &[Entry],
        start: usize,
        end: usize,
        turn_running: bool,
        pending_reasoning: bool,
    ) -> Self {
        let mut edits = 0;
        let mut reads = 0;
        let mut commands = 0;
        let mut searches = 0;
        let mut other_tools = 0;
        let mut failed = 0;
        let mut thoughts = 0;
        let mut running = 0;
        let mut touched_paths = Vec::new();
        let mut reasoning_active = false;

        for entry in &entries[start..end] {
            match entry {
                Entry::Tool(tool) => {
                    let tool_failed = tool.failed();
                    if hidden_tool(&tool.name, tool_failed) {
                        continue;
                    }
                    if tool_failed {
                        failed += 1;
                    }
                    if !tool.done() {
                        running += 1;
                    }
                    match tool.name.as_str() {
                        "edit" | "write" => {
                            edits += 1;
                            if touched_paths.len() < 8
                                && let Some(path) = tool.target_path()
                                && let Some(path) = one_line(&path)
                                && !touched_paths.iter().any(|seen| seen == &path)
                            {
                                touched_paths.push(path);
                            }
                        }
                        "read" | "view_image" => reads += 1,
                        "bash" | "shell" | "host_info" => commands += 1,
                        name if is_search_tool(name) => searches += 1,
                        _ => other_tools += 1,
                    }
                }
                Entry::Reasoning(row) => {
                    if !(row.text.trim().is_empty() && row.done) {
                        thoughts += 1;
                    }
                    if !row.done {
                        reasoning_active = true;
                    }
                }
                _ => {}
            }
        }

        let at_end = end == entries.len();
        let active =
            (at_end && (turn_running || pending_reasoning)) || running > 0 || reasoning_active;
        Self {
            start,
            end,
            active,
            edits,
            reads,
            commands,
            searches,
            other_tools,
            failed,
            thoughts,
            running,
            touched_paths,
        }
    }

    /// The summary pieces for this burst, omitting counts that are zero.
    pub fn summary_parts(&self) -> Vec<SummaryPart> {
        let mut parts = Vec::new();
        if self.edits > 0 {
            parts.push(SummaryPart {
                text: count_label(self.edits, "edit", "edits"),
                tone: SummaryTone::Success,
            });
        }
        if self.reads > 0 {
            parts.push(SummaryPart {
                text: count_label(self.reads, "read", "reads"),
                tone: SummaryTone::Normal,
            });
        }
        if self.commands > 0 {
            parts.push(SummaryPart {
                text: count_label(self.commands, "bash", "bash"),
                tone: SummaryTone::Normal,
            });
        }
        if self.searches > 0 {
            parts.push(SummaryPart {
                text: count_label(self.searches, "search", "searches"),
                tone: SummaryTone::Normal,
            });
        }
        if self.other_tools > 0 {
            parts.push(SummaryPart {
                text: count_label(self.other_tools, "tool", "tools"),
                tone: SummaryTone::Normal,
            });
        }
        if self.failed > 0 {
            parts.push(SummaryPart {
                text: count_label(self.failed, "failed", "failed"),
                tone: SummaryTone::Error,
            });
        }
        if self.thoughts > 0 {
            parts.push(SummaryPart {
                text: format!("{} computing", self.thoughts),
                tone: SummaryTone::Muted,
            });
        }
        if self.running > 0 {
            parts.push(SummaryPart {
                text: count_label(self.running, "running", "running"),
                tone: SummaryTone::Running,
            });
        }
        parts
    }

    /// The summary as one line, for minimap previews and accessibility.
    pub fn plain_summary(&self) -> String {
        self.summary_parts()
            .into_iter()
            .map(|part| part.text)
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

fn count_label(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

fn is_work_entry(entry: &Entry) -> bool {
    matches!(entry, Entry::Reasoning(_) | Entry::Tool(_))
}

fn is_search_tool(name: &str) -> bool {
    name == "rg"
        || name == "web_fetch"
        || name.contains("search")
        || name.contains("grep")
        || name.contains("find")
        || name.contains("glob")
}

/// Group a transcript's entries into standalone rows and contiguous work
/// bursts.
///
/// Contiguous runs of [`Entry::Reasoning`] and [`Entry::Tool`] entries form a
/// candidate burst. Hidden coordination tools and empty, finished reasoning
/// rows stay inside the run's range but do not count as visible work. A run
/// becomes a [`TranscriptSegment::Burst`] when it has at least two visible
/// work items; otherwise each index in the run is emitted as a
/// [`TranscriptSegment::Single`] so a lone tool call or thought renders
/// without wrapper chrome. Every other entry is always a single.
pub fn group_entries(
    entries: &[Entry],
    turn_running: bool,
    pending_reasoning: bool,
) -> Vec<TranscriptSegment> {
    let mut segments = Vec::new();
    let mut index = 0;
    while index < entries.len() {
        if !is_work_entry(&entries[index]) {
            segments.push(TranscriptSegment::Single(index));
            index += 1;
            continue;
        }
        let start = index;
        while index < entries.len() && is_work_entry(&entries[index]) {
            index += 1;
        }
        let end = index;
        let burst = WorkBurst::collect(entries, start, end, turn_running, pending_reasoning);
        let visible = burst.edits
            + burst.reads
            + burst.commands
            + burst.searches
            + burst.other_tools
            + burst.thoughts;
        if visible >= 2 {
            segments.push(TranscriptSegment::Burst(burst));
        } else {
            segments.extend((start..end).map(TranscriptSegment::Single));
        }
    }
    segments
}

/// The kind of transcript entry a minimap marker represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerKind {
    User,
    Assistant,
    Edit,
    Failure,
    Worker,
    Compaction,
}

/// One colored tick on the transcript minimap.
///
/// `y_min` and `y_max` are vertical positions in transcript content space
/// (the same space as [`MinimapState::content_height`] and
/// [`MinimapState::scroll_offset`]), not rail pixels.
#[derive(Clone, Debug)]
pub struct MinimapMarker {
    pub y_min: f32,
    pub y_max: f32,
    pub kind: MarkerKind,
    pub preview: String,
}

/// What the minimap needs to know about the transcript and its scroll view
/// for one frame.
#[derive(Default, Debug)]
pub struct MinimapState {
    pub markers: Vec<MinimapMarker>,
    pub content_height: f32,
    pub viewport_height: f32,
    pub scroll_offset: f32,
    /// Set when the user clicks or drags the rail; the chat panel consumes it
    /// and scrolls the transcript to this content-space offset.
    pub pending_scroll_y: Option<f32>,
}

impl MinimapState {
    /// Drop the previous frame's markers and measurements.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The width of the transcript minimap rail, in egui points.
pub const MINIMAP_WIDTH: f32 = 12.0;

/// How close the pointer must be to a marker's vertical span, in rail pixels,
/// to show its preview.
const MARKER_HOVER_RADIUS: f32 = 10.0;

/// The most characters of a marker preview shown in its hover tooltip.
const TOOLTIP_MAX_CHARS: usize = 72;

/// Shorten `text` to at most `max_chars` characters, appending `…` when
/// truncated. Counts characters rather than bytes so multi-byte text is never
/// split.
fn truncate_preview(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        if max_chars == 0 {
            return String::new();
        }
        truncated.pop();
        truncated.push('…');
    }
    truncated
}

fn marker_color(kind: MarkerKind, palette: &theme::Palette) -> egui::Color32 {
    match kind {
        MarkerKind::User => theme::color(palette.accent),
        MarkerKind::Edit => theme::color(palette.success),
        MarkerKind::Failure => theme::color(palette.error),
        MarkerKind::Worker | MarkerKind::Compaction => theme::color(palette.terminal[5]),
        MarkerKind::Assistant => theme::color(palette.muted),
    }
}

/// Map a marker's content-space vertical span onto rail pixels, clamped to the
/// rail's bounds.
fn marker_rail_span(marker: &MinimapMarker, rect: egui::Rect, content_height: f32) -> (f32, f32) {
    if content_height <= 0.0 {
        return (rect.top(), rect.top());
    }
    let to_rail = |y: f32| rect.top() + (y / content_height).clamp(0.0, 1.0) * rect.height();
    let first = to_rail(marker.y_min);
    let second = to_rail(marker.y_max);
    if first <= second {
        (first, second)
    } else {
        (second, first)
    }
}

/// The content-space scroll offset for a pointer position on the rail.
fn scroll_target_y(
    pointer_y: f32,
    rect: egui::Rect,
    content_height: f32,
    viewport_height: f32,
) -> f32 {
    if rect.height() <= 0.0 {
        return 0.0;
    }
    let fraction = ((pointer_y - rect.top()) / rect.height()).clamp(0.0, 1.0);
    fraction * (content_height - viewport_height).max(0.0)
}

/// The marker nearest `pointer_y` within [`MARKER_HOVER_RADIUS`] rail pixels.
fn nearest_marker(
    markers: &[MinimapMarker],
    rect: egui::Rect,
    content_height: f32,
    pointer_y: f32,
) -> Option<usize> {
    let mut best: Option<(usize, f32, f32)> = None;
    for (index, marker) in markers.iter().enumerate() {
        let (top, bottom) = marker_rail_span(marker, rect, content_height);
        let distance = if pointer_y < top {
            top - pointer_y
        } else if pointer_y > bottom {
            pointer_y - bottom
        } else {
            0.0
        };
        if distance > MARKER_HOVER_RADIUS {
            continue;
        }
        let center = (top + bottom) * 0.5;
        let center_distance = (pointer_y - center).abs();
        let better = match best {
            None => true,
            Some((_, best_distance, best_center_distance)) => {
                if (distance - best_distance).abs() > 1e-4 {
                    distance < best_distance
                } else {
                    center_distance < best_center_distance
                }
            }
        };
        if better {
            best = Some((index, distance, center_distance));
        }
    }
    best.map(|(index, _, _)| index)
}

/// Paint the transcript minimap rail and handle its hover, click, and drag
/// interactions.
///
/// The rail is deliberately quiet until hovered or dragged: the track
/// background only appears while engaged, the viewport thumb is a soft pill,
/// and markers are crisp horizontal ticks color-coded by [`MarkerKind`].
/// Clicking or dragging writes a content-space scroll offset into
/// [`MinimapState::pending_scroll_y`].
pub fn draw_minimap_rail(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    context: &UiContext<'_>,
    minimap: &mut MinimapState,
) {
    let response = ui.interact(
        rect,
        ui.id().with("celeste-minimap"),
        egui::Sense::click_and_drag(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Transcript minimap")
    });

    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }

    let palette = &context.theme.palette;
    let painter = ui.painter_at(rect);
    let engaged = response.hovered() || response.dragged() || response.is_pointer_button_down_on();

    // The track background only shows while the pointer is on the rail, so
    // the minimap stays dead quiet at rest.
    if engaged {
        let radius = egui::CornerRadius::same((rect.width() * 0.5).round().clamp(0.0, 255.0) as u8);
        painter.rect_filled(
            rect,
            radius,
            theme::color(palette.border).gamma_multiply(0.16),
        );
    }

    let content_height = minimap.content_height;
    let rail_height = rect.height();

    // The viewport thumb, from scroll_offset / content_height to
    // (scroll_offset + viewport_height) / content_height.
    if content_height > 0.0 && minimap.viewport_height > 0.0 {
        let top_fraction = (minimap.scroll_offset / content_height).clamp(0.0, 1.0);
        let bottom_fraction =
            ((minimap.scroll_offset + minimap.viewport_height) / content_height).clamp(0.0, 1.0);
        let mut top = rect.top() + top_fraction * rail_height;
        let mut bottom = rect.top() + bottom_fraction * rail_height;
        // Keep a tiny viewport visible and grabbable.
        let min_thumb = 10.0_f32.min(rail_height);
        if bottom - top < min_thumb {
            let center = (top + bottom) * 0.5;
            top = center - min_thumb * 0.5;
            bottom = center + min_thumb * 0.5;
            if top < rect.top() {
                bottom += rect.top() - top;
                top = rect.top();
            }
            if bottom > rect.bottom() {
                top -= bottom - rect.bottom();
                bottom = rect.bottom();
            }
        }
        let inset = 2.0_f32.min(rect.width() * 0.25);
        let thumb_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + inset, top),
            egui::pos2(rect.right() - inset, bottom),
        );
        let thumb_radius =
            egui::CornerRadius::same((thumb_rect.width() * 0.5).round().clamp(0.0, 255.0) as u8);
        let thumb_color = if engaged {
            theme::color(palette.text).gamma_multiply(0.38)
        } else {
            theme::color(palette.text).gamma_multiply(0.20)
        };
        painter.rect_filled(thumb_rect, thumb_radius, thumb_color);
    }

    let pointer_y = response.hover_pos().map(|position| position.y);
    let hovered_marker = pointer_y.and_then(|y| {
        if content_height > 0.0 {
            nearest_marker(&minimap.markers, rect, content_height, y)
        } else {
            None
        }
    });

    if content_height > 0.0 {
        for (index, marker) in minimap.markers.iter().enumerate() {
            let (top, bottom) = marker_rail_span(marker, rect, content_height);
            let center_y = (top + bottom) * 0.5;
            let wide = matches!(marker.kind, MarkerKind::User | MarkerKind::Failure);
            let mut height = (bottom - top).clamp(2.5, 3.5);
            if wide {
                height = height.max(3.0);
            }
            let half = height * 0.5;
            let center_y = if rail_height > height {
                center_y.clamp(rect.top() + half, rect.bottom() - half)
            } else {
                rect.center().y
            };
            let inset = if wide { 1.0 } else { 2.5 };
            let width = (rect.width() - inset * 2.0).max(2.0);
            let tick_rect = egui::Rect::from_center_size(
                egui::pos2(rect.center().x, center_y),
                egui::vec2(width, height),
            );
            let radius = egui::CornerRadius::same((height * 0.5).round().clamp(1.0, 255.0) as u8);
            let color = marker_color(marker.kind, palette);
            let color = if hovered_marker == Some(index) {
                color
            } else {
                color.gamma_multiply(0.8)
            };
            painter.rect_filled(tick_rect, radius, color);
        }
    }

    if (response.clicked() || response.dragged() || response.is_pointer_button_down_on())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        minimap.pending_scroll_y = Some(scroll_target_y(
            pointer.y,
            rect,
            minimap.content_height,
            minimap.viewport_height,
        ));
    }

    if let Some(index) = hovered_marker
        && let Some(marker) = minimap.markers.get(index)
        && let Some(preview) = one_line(&marker.preview)
    {
        (&response).tip(truncate_preview(&preview, TOOLTIP_MAX_CHARS));
    }
}

#[cfg(test)]
mod tests {
    use celeste_client::{CompactionId, StatusId};
    use celeste_core::{ToolOutput, ToolResult};

    use super::*;
    use crate::celeste::state::{
        CompactionRow, ReasoningRow, StatusRow, StatusState, ToolRow, WorkerReport,
    };

    fn tool(name: &str, arguments: Option<serde_json::Value>, result: Option<ToolResult>) -> Entry {
        Entry::Tool(ToolRow {
            name: name.to_owned(),
            arguments,
            result,
            expanded: false,
            reviewing: false,
            view: None,
        })
    }

    fn done_tool(name: &str, arguments: serde_json::Value) -> Entry {
        tool(
            name,
            Some(arguments),
            Some(ToolResult::ok(
                format!("{name}-call"),
                name,
                ToolOutput::text("ok"),
            )),
        )
    }

    fn failed_tool(name: &str, arguments: serde_json::Value) -> Entry {
        tool(
            name,
            Some(arguments),
            Some(ToolResult::new(format!("{name}-call"), name, Err("failed"))),
        )
    }

    fn running_tool(name: &str, arguments: serde_json::Value) -> Entry {
        tool(name, Some(arguments), None)
    }

    fn reasoning(text: &str, done: bool) -> Entry {
        Entry::Reasoning(ReasoningRow {
            text: text.to_owned(),
            expanded: false,
            done,
        })
    }

    fn user() -> Entry {
        Entry::User {
            text: "hi".into(),
            attachments: Vec::new(),
        }
    }

    fn assistant() -> Entry {
        Entry::Assistant {
            text: "hello".into(),
            view: None,
        }
    }

    fn single(index: usize) -> TranscriptSegment {
        TranscriptSegment::Single(index)
    }

    fn burst(segment: &TranscriptSegment) -> &WorkBurst {
        match segment {
            TranscriptSegment::Burst(burst) => burst,
            TranscriptSegment::Single(index) => panic!("expected a burst, got Single({index})"),
        }
    }

    #[test]
    fn contiguous_work_becomes_one_burst_between_single_entries() {
        let entries = vec![
            user(),
            reasoning("thinking about it", true),
            done_tool("edit", serde_json::json!({"path": "src/lib.rs"})),
            done_tool("read", serde_json::json!({"path": "src/lib.rs"})),
            done_tool("bash", serde_json::json!({"command": "cargo test"})),
            assistant(),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0], single(0));
        let work = burst(&segments[1]);
        assert_eq!(work.start, 1);
        assert_eq!(work.end, 5);
        assert!(!work.active);
        assert_eq!(work.edits, 1);
        assert_eq!(work.reads, 1);
        assert_eq!(work.commands, 1);
        assert_eq!(work.searches, 0);
        assert_eq!(work.other_tools, 0);
        assert_eq!(work.failed, 0);
        assert_eq!(work.thoughts, 1);
        assert_eq!(work.running, 0);
        assert_eq!(work.touched_paths, vec!["src/lib.rs".to_owned()]);
        assert_eq!(segments[2], single(5));
    }

    #[test]
    fn lone_work_items_stay_single() {
        let entries = vec![
            done_tool("read", serde_json::json!({"path": "a.rs"})),
            assistant(),
            reasoning("one thought", true),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments, vec![single(0), single(1), single(2)]);
    }

    #[test]
    fn a_lone_tool_plus_hidden_tools_still_emits_singles_for_the_whole_run() {
        let entries = vec![
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            done_tool("list_workers", serde_json::json!({})),
            done_tool("wait_agent", serde_json::json!({})),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments, vec![single(0), single(1), single(2)]);

        // A run with no visible work at all is all singles too.
        let entries = vec![
            done_tool("list_workers", serde_json::json!({})),
            done_tool("inspect_agent", serde_json::json!({})),
        ];
        assert_eq!(
            group_entries(&entries, false, false),
            vec![single(0), single(1)]
        );
    }

    #[test]
    fn two_thoughts_alone_form_a_burst() {
        let entries = vec![reasoning("first", true), reasoning("second", true)];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 1);
        let work = burst(&segments[0]);
        assert_eq!(work.start, 0);
        assert_eq!(work.end, 2);
        assert_eq!(work.thoughts, 2);
        assert_eq!(work.edits, 0);
        assert!(!work.active);
    }

    #[test]
    fn common_search_tool_names_count_as_searches() {
        for name in [
            "rg",
            "ripgrep",
            "search_files",
            "find_files",
            "web_search",
            "web_fetch",
        ] {
            let entries = vec![
                done_tool(name, serde_json::json!({})),
                done_tool("read", serde_json::json!({"path": "a.rs"})),
            ];
            let segments = group_entries(&entries, false, false);
            let work = burst(&segments[0]);
            assert_eq!(work.searches, 1, "{name} should count as a search");
            assert_eq!(work.reads, 1);
            assert_eq!(work.other_tools, 0, "{name} should not be an other tool");
        }
    }

    #[test]
    fn hidden_tools_stay_in_range_but_do_not_count() {
        let entries = vec![
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            done_tool("list_workers", serde_json::json!({})),
            done_tool("write", serde_json::json!({"file_path": "b.rs"})),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 1);
        let work = burst(&segments[0]);
        assert_eq!(work.start, 0);
        assert_eq!(work.end, 3);
        assert_eq!(work.edits, 2);
        assert_eq!(work.other_tools, 0);
        assert_eq!(work.failed, 0);
        assert_eq!(work.running, 0);
        assert!(!work.active);
        assert_eq!(
            work.touched_paths,
            vec!["a.rs".to_owned(), "b.rs".to_owned()]
        );
    }

    #[test]
    fn a_failed_coordination_tool_is_visible() {
        let entries = vec![
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            failed_tool("list_workers", serde_json::json!({})),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 1);
        let work = burst(&segments[0]);
        assert_eq!(work.edits, 1);
        assert_eq!(work.other_tools, 1);
        assert_eq!(work.failed, 1);
        assert!(!work.active);
    }

    #[test]
    fn hidden_running_tools_do_not_make_a_burst_active() {
        let entries = vec![
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            done_tool("write", serde_json::json!({"path": "b.rs"})),
            running_tool("wait_worker", serde_json::json!({})),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 1);
        let work = burst(&segments[0]);
        assert_eq!(work.end, 3);
        assert_eq!(work.edits, 2);
        assert_eq!(work.other_tools, 0);
        assert_eq!(work.running, 0);
        assert!(!work.active);
    }

    #[test]
    fn empty_done_reasoning_is_ignored_but_live_reasoning_counts() {
        let entries = vec![
            reasoning("   ", true),
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            done_tool("read", serde_json::json!({"path": "a.rs"})),
            reasoning("", true),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 1);
        let work = burst(&segments[0]);
        assert_eq!(work.start, 0);
        assert_eq!(work.end, 4);
        assert_eq!(work.thoughts, 0);
        assert_eq!(work.edits, 1);
        assert_eq!(work.reads, 1);
        assert!(!work.active);

        // A live, still-empty thought is visible and keeps the burst active.
        let entries = vec![
            reasoning("", false),
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 1);
        let work = burst(&segments[0]);
        assert_eq!(work.thoughts, 1);
        assert_eq!(work.edits, 1);
        assert!(work.active);

        // An empty, finished thought on its own renders as a single (and is
        // skipped by the renderer).
        let entries = vec![reasoning("", true)];
        assert_eq!(group_entries(&entries, false, false), vec![single(0)]);
    }

    #[test]
    fn burst_is_active_at_the_live_tail_while_running_or_pending_reasoning() {
        let entries = vec![
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            done_tool("read", serde_json::json!({"path": "a.rs"})),
        ];
        assert!(!burst(&group_entries(&entries, false, false)[0]).active);
        assert!(burst(&group_entries(&entries, true, false)[0]).active);
        assert!(burst(&group_entries(&entries, false, true)[0]).active);
        assert!(burst(&group_entries(&entries, true, true)[0]).active);

        // A later message means the burst is no longer the live tail.
        let entries = vec![
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            done_tool("read", serde_json::json!({"path": "a.rs"})),
            assistant(),
        ];
        let segments = group_entries(&entries, true, true);
        assert!(!burst(&segments[0]).active);
        assert_eq!(segments[1], single(2));
    }

    #[test]
    fn unfinished_visible_tools_or_thoughts_keep_a_settled_tail_active() {
        let entries = vec![
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            running_tool("read", serde_json::json!({"path": "a.rs"})),
            assistant(),
        ];
        let segments = group_entries(&entries, false, false);
        let work = burst(&segments[0]);
        assert_eq!(work.running, 1);
        assert!(work.active);

        let entries = vec![
            reasoning("still thinking", false),
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            assistant(),
        ];
        let segments = group_entries(&entries, false, false);
        let work = burst(&segments[0]);
        assert_eq!(work.thoughts, 1);
        assert_eq!(work.edits, 1);
        assert!(work.active);
    }

    #[test]
    fn counts_every_tool_category_failure_running_and_thoughts() {
        let entries = vec![
            reasoning("first thought", true),
            reasoning("second thought", true),
            reasoning("", false),
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            done_tool("write", serde_json::json!({"file_path": "b.rs"})),
            running_tool("edit", serde_json::json!({"path": "c.rs"})),
            done_tool("read", serde_json::json!({"path": "a.rs"})),
            done_tool("view_image", serde_json::json!({"path": "shot.png"})),
            done_tool("bash", serde_json::json!({"command": "ls"})),
            done_tool("shell", serde_json::json!({"command": "pwd"})),
            done_tool("host_info", serde_json::json!({"command": "platform"})),
            done_tool("grep", serde_json::json!({"pattern": "fn main"})),
            done_tool("glob", serde_json::json!({"pattern": "*.rs"})),
            done_tool("find", serde_json::json!({"name": "*.rs"})),
            done_tool("search", serde_json::json!({"query": "timeline"})),
            done_tool("web_search", serde_json::json!({"query": "rust"})),
            done_tool(
                "web_fetch",
                serde_json::json!({"url": "https://example.com"}),
            ),
            done_tool(
                "spawn_agent",
                serde_json::json!({"agent": "Ada", "task": "help"}),
            ),
            failed_tool("read", serde_json::json!({"path": "missing.rs"})),
            failed_tool("bash", serde_json::json!({"command": "false"})),
            done_tool("custom_tool", serde_json::json!({})),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 1);
        let work = burst(&segments[0]);
        assert_eq!(work.start, 0);
        assert_eq!(work.end, entries.len());
        assert_eq!(work.edits, 3);
        assert_eq!(work.reads, 3);
        assert_eq!(work.commands, 4);
        assert_eq!(work.searches, 6);
        assert_eq!(work.other_tools, 2);
        assert_eq!(work.failed, 2);
        assert_eq!(work.thoughts, 3);
        assert_eq!(work.running, 1);
        assert!(work.active);
        assert_eq!(
            work.touched_paths,
            vec!["a.rs".to_owned(), "b.rs".to_owned(), "c.rs".to_owned()]
        );
    }

    #[test]
    fn touched_paths_are_deduped_and_capped_at_eight() {
        let mut entries = Vec::new();
        for index in 0..10 {
            entries.push(done_tool(
                "edit",
                serde_json::json!({"path": format!("src/file{index}.rs")}),
            ));
        }
        // A duplicate of an already-seen path does not consume a slot.
        entries.push(done_tool(
            "write",
            serde_json::json!({"path": "src/file0.rs"}),
        ));
        let segments = group_entries(&entries, false, false);
        let work = burst(&segments[0]);
        assert_eq!(work.edits, 11);
        assert_eq!(
            work.touched_paths,
            (0..8)
                .map(|index| format!("src/file{index}.rs"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn non_work_entries_break_runs_and_stay_single() {
        let entries = vec![
            user(),
            done_tool("read", serde_json::json!({"path": "a.rs"})),
            done_tool("read", serde_json::json!({"path": "b.rs"})),
            Entry::Subagent(WorkerReport::new("Subagent Reviewer #1\nLooks good")),
            done_tool("edit", serde_json::json!({"path": "a.rs"})),
            done_tool("edit", serde_json::json!({"path": "b.rs"})),
            Entry::Compaction(CompactionRow {
                id: CompactionId(1),
                automatic: false,
                instructions: None,
                outcome: None,
                expanded: false,
            }),
            Entry::Status(StatusRow {
                id: StatusId(1),
                state: StatusState::Pending,
            }),
            assistant(),
        ];
        let segments = group_entries(&entries, false, false);
        assert_eq!(segments.len(), 7);
        assert_eq!(segments[0], single(0));
        assert_eq!(burst(&segments[1]).start, 1);
        assert_eq!(burst(&segments[1]).end, 3);
        assert_eq!(segments[2], single(3));
        assert_eq!(burst(&segments[3]).start, 4);
        assert_eq!(burst(&segments[3]).end, 6);
        assert_eq!(segments[4], single(6));
        assert_eq!(segments[5], single(7));
        assert_eq!(segments[6], single(8));
    }

    #[test]
    fn summary_parts_and_plain_summary_cover_every_field() {
        let work = WorkBurst {
            start: 0,
            end: 10,
            active: false,
            edits: 3,
            reads: 2,
            commands: 5,
            searches: 2,
            other_tools: 1,
            failed: 1,
            thoughts: 2,
            running: 1,
            touched_paths: Vec::new(),
        };
        assert_eq!(
            work.summary_parts(),
            vec![
                SummaryPart {
                    text: "3 edits".into(),
                    tone: SummaryTone::Success,
                },
                SummaryPart {
                    text: "2 reads".into(),
                    tone: SummaryTone::Normal,
                },
                SummaryPart {
                    text: "5 bash".into(),
                    tone: SummaryTone::Normal,
                },
                SummaryPart {
                    text: "2 searches".into(),
                    tone: SummaryTone::Normal,
                },
                SummaryPart {
                    text: "1 tool".into(),
                    tone: SummaryTone::Normal,
                },
                SummaryPart {
                    text: "1 failed".into(),
                    tone: SummaryTone::Error,
                },
                SummaryPart {
                    text: "2 computing".into(),
                    tone: SummaryTone::Muted,
                },
                SummaryPart {
                    text: "1 running".into(),
                    tone: SummaryTone::Running,
                },
            ]
        );
        assert_eq!(
            work.plain_summary(),
            "3 edits · 2 reads · 5 bash · 2 searches · 1 tool · 1 failed · 2 computing · 1 running"
        );
    }

    #[test]
    fn summary_parts_pluralize_singulars_and_omit_zeroes() {
        let work = WorkBurst {
            start: 0,
            end: 8,
            active: false,
            edits: 1,
            reads: 1,
            commands: 1,
            searches: 1,
            other_tools: 1,
            failed: 1,
            thoughts: 1,
            running: 1,
            touched_paths: Vec::new(),
        };
        let texts = work
            .summary_parts()
            .into_iter()
            .map(|part| part.text)
            .collect::<Vec<_>>();
        assert_eq!(
            texts,
            vec![
                "1 edit",
                "1 read",
                "1 bash",
                "1 search",
                "1 tool",
                "1 failed",
                "1 computing",
                "1 running",
            ]
        );
        assert_eq!(
            work.plain_summary(),
            "1 edit · 1 read · 1 bash · 1 search · 1 tool · 1 failed · 1 computing · 1 running"
        );

        let empty = WorkBurst {
            start: 0,
            end: 0,
            active: false,
            edits: 0,
            reads: 0,
            commands: 0,
            searches: 0,
            other_tools: 0,
            failed: 0,
            thoughts: 0,
            running: 0,
            touched_paths: Vec::new(),
        };
        assert!(empty.summary_parts().is_empty());
        assert_eq!(empty.plain_summary(), "");
    }

    #[test]
    fn tooltip_preview_truncates_on_char_boundaries() {
        assert_eq!(truncate_preview("short", 72), "short");
        let exact = "a".repeat(72);
        assert_eq!(truncate_preview(&exact, 72), exact);

        let long = "a".repeat(100);
        let truncated = truncate_preview(&long, 72);
        assert_eq!(truncated.chars().count(), 72);
        assert_eq!(truncated, format!("{}…", "a".repeat(71)));

        // Multi-byte characters stay whole.
        let wide = "é😀".repeat(50);
        let truncated = truncate_preview(&wide, 10);
        assert_eq!(truncated.chars().count(), 10);
        assert!(truncated.ends_with('…'));
        assert!(truncated.chars().all(|c| c == 'é' || c == '😀' || c == '…'));

        assert_eq!(truncate_preview("", 72), "");
        assert_eq!(truncate_preview("abc", 0), "");
    }

    #[test]
    fn minimap_state_clear_resets_everything() {
        let mut minimap = MinimapState {
            markers: vec![MinimapMarker {
                y_min: 0.0,
                y_max: 20.0,
                kind: MarkerKind::User,
                preview: "hi".into(),
            }],
            content_height: 1000.0,
            viewport_height: 400.0,
            scroll_offset: 120.0,
            pending_scroll_y: Some(80.0),
        };
        minimap.clear();
        assert!(minimap.markers.is_empty());
        assert_eq!(minimap.content_height, 0.0);
        assert_eq!(minimap.viewport_height, 0.0);
        assert_eq!(minimap.scroll_offset, 0.0);
        assert_eq!(minimap.pending_scroll_y, None);
    }

    #[test]
    fn scroll_target_clamps_to_the_scrollable_range() {
        let rect =
            egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(MINIMAP_WIDTH, 200.0));
        assert_eq!(scroll_target_y(100.0, rect, 1000.0, 200.0), 0.0);
        assert_eq!(scroll_target_y(200.0, rect, 1000.0, 200.0), 400.0);
        assert_eq!(scroll_target_y(300.0, rect, 1000.0, 200.0), 800.0);
        // Pointer positions outside the rail clamp to its ends.
        assert_eq!(scroll_target_y(0.0, rect, 1000.0, 200.0), 0.0);
        assert_eq!(scroll_target_y(500.0, rect, 1000.0, 200.0), 800.0);
        // Nothing to scroll when the content fits the viewport.
        assert_eq!(scroll_target_y(200.0, rect, 100.0, 200.0), 0.0);
    }

    #[test]
    fn nearest_marker_finds_ticks_within_ten_pixels() {
        let rect =
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(MINIMAP_WIDTH, 100.0));
        let markers = vec![
            MinimapMarker {
                y_min: 0.0,
                y_max: 100.0,
                kind: MarkerKind::User,
                preview: "user".into(),
            },
            MinimapMarker {
                y_min: 500.0,
                y_max: 600.0,
                kind: MarkerKind::Edit,
                preview: "edit".into(),
            },
            MinimapMarker {
                y_min: 900.0,
                y_max: 1000.0,
                kind: MarkerKind::Failure,
                preview: "failure".into(),
            },
        ];
        assert_eq!(nearest_marker(&markers, rect, 1000.0, 5.0), Some(0));
        assert_eq!(nearest_marker(&markers, rect, 1000.0, 40.0), Some(1));
        assert_eq!(nearest_marker(&markers, rect, 1000.0, 55.0), Some(1));
        assert_eq!(nearest_marker(&markers, rect, 1000.0, 65.0), Some(1));
        assert_eq!(nearest_marker(&markers, rect, 1000.0, 38.0), None);
        assert_eq!(nearest_marker(&markers, rect, 1000.0, 95.0), Some(2));
    }
}
