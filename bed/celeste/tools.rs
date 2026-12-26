//! Structured details for tool calls in the chat transcript: diff cards for
//! edits and writes, ANSI-coloured bash output, file excerpts for reads,
//! inline images, file lists, and coloured JSON.
use std::path::{Path, PathBuf};
use std::time::Duration;

use bedtime::ui::{
    BuiltinIcon, Control, Text, Tip as _, UiContext, egui, markdown::MarkdownView, theme,
};
use celeste_core::{Attachment, Diff};

use super::chat::{
    TranscriptColors, detail_text, relative_display, show_markdown, transcript_markdown,
};
use super::state::{ChatIntent, ToolRow, one_line, tool_action};

const MAX_CODE_LINES: usize = 200;
const MAX_DIFF_LINES: usize = 240;
const MAX_JSON_LINES: usize = 160;
const MAX_TERMINAL_LINES: usize = 400;
const MAX_FILE_HITS: usize = 200;
const MAX_IMAGE_HEIGHT: f32 = 320.0;
const MAX_EXPANDED_HEIGHT: f32 = 320.0;
const MAX_COMMAND_HEIGHT: f32 = 120.0;

/// Draw the expanded body of a tool row, choosing a renderer from the call's
/// name, arguments and result.
pub(super) fn draw_details(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    tool: &mut ToolRow,
    cwd: &Path,
    intents: &mut Vec<ChatIntent>,
) {
    let colors = TranscriptColors::new(context);
    if tool.failed() {
        draw_failed(ui, context, tool, &colors);
        return;
    }
    match tool.name.as_str() {
        "edit" | "write" => draw_change(ui, context, index, tool, cwd, intents, &colors),
        "bash" | "shell" => draw_bash(ui, context, tool, &colors),
        "host_info" => draw_host(ui, context, tool, &colors),
        "read" | "view_image" => draw_read(ui, context, index, tool, cwd, intents, &colors),
        "web_fetch" => draw_web_fetch(ui, context, index, tool, intents, &colors),
        "web_search" => draw_web_search(ui, context, tool, intents, &colors),
        "skill" => draw_skill(ui, context, index, tool, &colors),
        name if is_file_list_tool(name) => {
            let hits = tool
                .result
                .as_ref()
                .and_then(|result| parse_file_hits(name, &result.output.text));
            if let Some(hits) = hits {
                draw_file_hits(ui, context, index, &hits, cwd, intents, &colors);
            } else {
                draw_generic(ui, context, tool, cwd, intents, &colors);
            }
        }
        _ => draw_generic(ui, context, tool, cwd, intents, &colors),
    }
}

// ---------------------------------------------------------------------------
// Shared bits

fn mono_font(ui: &egui::Ui) -> egui::FontId {
    let mut font = egui::TextStyle::Monospace.resolve(ui.style());
    font.size = Control::font(ui);
    font
}

fn mono_bold(ui: &egui::Ui) -> egui::FontId {
    bedtime::ui::fonts::monospace_bold(Control::font(ui))
}

#[derive(Clone, Copy, Debug)]
enum CodeScroll {
    Both,
    Vertical,
}

/// Show a scroll area in a bounded slice of `ui`, so nested scroll areas inside
/// the transcript's own vertical scroll area keep their full `max_height`
/// instead of being clamped to the remaining viewport space.
fn bounded_scroll_area<R>(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    scroll: CodeScroll,
    max_height: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(ui.available_width(), max_height),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        let area = match scroll {
            CodeScroll::Both => egui::ScrollArea::both(),
            CodeScroll::Vertical => egui::ScrollArea::vertical(),
        };
        area.id_salt(ui.id().with(salt))
            .max_height(max_height)
            .auto_shrink([false, true])
            .show(ui, add)
            .inner
    })
    .inner
}

fn code_frame(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    salt: impl std::hash::Hash + std::fmt::Debug,
    scroll: CodeScroll,
    max_height: f32,
    add: impl FnOnce(&mut egui::Ui),
) {
    let palette = &context.theme.palette;
    egui::Frame::NONE
        .fill(theme::color(palette.surface))
        .stroke(egui::Stroke::new(1.0, theme::color(palette.border)))
        .corner_radius(context.metrics.rounding)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            bounded_scroll_area(ui, ("celeste-code-frame", salt), scroll, max_height, add);
        });
}

fn scroll_markdown(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    view: &mut MarkdownView,
) -> Option<String> {
    bounded_scroll_area(
        ui,
        ("celeste-tool-markdown-scroll", index),
        CodeScroll::Vertical,
        MAX_EXPANDED_HEIGHT,
        |ui| show_markdown(ui, context, view, context.theme),
    )
}

fn selectable_job(ui: &mut egui::Ui, job: egui::text::LayoutJob) {
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    ui.add(egui::Label::new(galley).selectable(true));
}

fn translucent(color: egui::Color32, alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

fn clickable_row(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let id = ui.id().with(salt);
    let response = ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.horizontal(|ui| add(ui));
    });
    ui.interact(response.response.rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn show_path(cwd: &Path, path: &Path) -> String {
    if path.is_absolute() {
        relative_display(cwd, path)
    } else {
        path.display().to_string()
    }
}

// ---------------------------------------------------------------------------
// Arguments and JSON

fn argument_object(tool: &ToolRow) -> Option<serde_json::Value> {
    let arguments = tool.arguments.as_ref()?;
    match arguments {
        serde_json::Value::String(raw) => serde_json::from_str(raw).ok(),
        other => Some(other.clone()),
    }
}

fn argument_string(tool: &ToolRow, keys: &[&str]) -> Option<String> {
    let arguments = argument_object(tool)?;
    keys.iter().find_map(|key| {
        arguments
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    })
}

fn draw_arguments(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    tool: &ToolRow,
    colors: &TranscriptColors,
) {
    let Some(arguments) = &tool.arguments else {
        return;
    };
    let parsed;
    let value = match arguments {
        serde_json::Value::String(raw) => match serde_json::from_str::<serde_json::Value>(raw) {
            Ok(value) => {
                parsed = value;
                &parsed
            }
            Err(_) => {
                if !raw.trim().is_empty() {
                    detail_text(ui, raw, colors.dim);
                }
                return;
            }
        },
        other => other,
    };
    match value {
        serde_json::Value::Null => {}
        serde_json::Value::Object(map) if map.is_empty() => {}
        serde_json::Value::Array(items) if items.is_empty() => {}
        other => draw_json(ui, context, "arguments", other, colors),
    }
}

fn draw_json(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    salt: &'static str,
    value: &serde_json::Value,
    colors: &TranscriptColors,
) {
    let Ok(pretty) = serde_json::to_string_pretty(value) else {
        return;
    };
    let lines: Vec<&str> = pretty.lines().collect();
    let shown = lines.len().min(MAX_JSON_LINES);
    let palette = &context.theme.palette;
    let more = lines.len().saturating_sub(shown);
    code_frame(
        ui,
        context,
        ("json", salt),
        CodeScroll::Both,
        MAX_EXPANDED_HEIGHT,
        |ui| {
            let mono = mono_font(ui);
            let mut job = egui::text::LayoutJob::default();
            for (index, line) in lines[..shown].iter().enumerate() {
                for (text, kind) in json_tokens(line) {
                    let color = match kind {
                        JsonKind::Key => theme::color(palette.syntax.property),
                        JsonKind::String => theme::color(palette.syntax.string),
                        JsonKind::Number => theme::color(palette.syntax.number),
                        JsonKind::Keyword => theme::color(palette.syntax.keyword),
                        JsonKind::Punct | JsonKind::Plain => colors.dim,
                    };
                    job.append(
                        &text,
                        0.0,
                        egui::TextFormat {
                            font_id: mono.clone(),
                            color,
                            ..Default::default()
                        },
                    );
                }
                if index + 1 < shown || lines.len() > shown {
                    job.append(
                        "\n",
                        0.0,
                        egui::TextFormat {
                            font_id: mono.clone(),
                            color: colors.dim,
                            ..Default::default()
                        },
                    );
                }
            }
            job.wrap.max_width = ui.available_width();
            job.wrap.break_anywhere = true;
            selectable_job(ui, job);
            if more > 0 {
                ui.add(Text::caption(format!("… {more} more lines")).color(colors.dim));
            }
        },
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JsonKind {
    Key,
    String,
    Number,
    Keyword,
    Punct,
    Plain,
}

fn push_json(out: &mut Vec<(String, JsonKind)>, text: &str, kind: JsonKind) {
    if text.is_empty() {
        return;
    }
    if let Some((last, last_kind)) = out.last_mut()
        && *last_kind == kind
    {
        last.push_str(text);
        return;
    }
    out.push((text.to_owned(), kind));
}

fn json_tokens(line: &str) -> Vec<(String, JsonKind)> {
    let mut out: Vec<(String, JsonKind)> = Vec::new();
    let mut index = 0;
    let at = |index: usize| line[index..].chars().next();
    while let Some(ch) = at(index) {
        let len = ch.len_utf8();
        if ch == '"' {
            let start = index;
            index += len;
            let mut escaped = false;
            while let Some(next) = at(index) {
                index += next.len_utf8();
                if escaped {
                    escaped = false;
                } else if next == '\\' {
                    escaped = true;
                } else if next == '"' {
                    break;
                }
            }
            let kind = if line[index..].trim_start().starts_with(':') {
                JsonKind::Key
            } else {
                JsonKind::String
            };
            push_json(&mut out, &line[start..index], kind);
        } else if ch == '-' || ch.is_ascii_digit() {
            let start = index;
            index += len;
            while let Some(next) = at(index) {
                if next.is_ascii_digit() || matches!(next, '.' | 'e' | 'E' | '+' | '-') {
                    index += next.len_utf8();
                } else {
                    break;
                }
            }
            push_json(&mut out, &line[start..index], JsonKind::Number);
        } else if ch.is_ascii_alphabetic() {
            let start = index;
            while let Some(next) = at(index) {
                if next.is_ascii_alphabetic() {
                    index += next.len_utf8();
                } else {
                    break;
                }
            }
            let word = &line[start..index];
            let kind = if matches!(word, "true" | "false" | "null") {
                JsonKind::Keyword
            } else {
                JsonKind::Plain
            };
            push_json(&mut out, word, kind);
        } else if matches!(ch, '{' | '}' | '[' | ']' | ',' | ':') {
            push_json(&mut out, &line[index..index + len], JsonKind::Punct);
            index += len;
        } else {
            let start = index;
            index += len;
            while let Some(next) = at(index) {
                if next == '"'
                    || next == '-'
                    || next.is_ascii_digit()
                    || next.is_ascii_alphabetic()
                    || matches!(next, '{' | '}' | '[' | ']' | ',' | ':')
                {
                    break;
                }
                index += next.len_utf8();
            }
            push_json(&mut out, &line[start..index], JsonKind::Plain);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Failures

fn draw_failed(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    tool: &ToolRow,
    colors: &TranscriptColors,
) {
    match tool.name.as_str() {
        "bash" | "shell" => {
            if let Some(command) = argument_string(tool, &["command"]) {
                command_line(ui, context, &command, colors);
            }
        }
        "read" | "view_image" => {
            if let Some(path) = tool.target_path() {
                ui.add(Text::new(path).color(colors.dim).wrap());
            }
        }
        _ => draw_arguments(ui, context, tool, colors),
    }
    if let Some(result) = &tool.result {
        let text = result.output.text.trim();
        if !text.is_empty() {
            detail_text(ui, text, colors.rose);
        }
    }
}

// ---------------------------------------------------------------------------
// bash

fn command_line(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    command: &str,
    colors: &TranscriptColors,
) {
    code_frame(
        ui,
        context,
        "command",
        CodeScroll::Vertical,
        MAX_COMMAND_HEIGHT,
        |ui| {
            let mut job = egui::text::LayoutJob::default();
            job.append(
                "$ ",
                0.0,
                egui::TextFormat {
                    font_id: mono_bold(ui),
                    color: colors.dim,
                    ..Default::default()
                },
            );
            job.append(
                command,
                0.0,
                egui::TextFormat {
                    font_id: mono_font(ui),
                    color: colors.ink,
                    ..Default::default()
                },
            );
            job.wrap.max_width = ui.available_width();
            job.wrap.break_anywhere = true;
            selectable_job(ui, job);
        },
    );
}

fn draw_bash(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    tool: &ToolRow,
    colors: &TranscriptColors,
) {
    if let Some(command) = argument_string(tool, &["command"]) {
        command_line(ui, context, &command, colors);
    }
    let mut meta: Vec<(String, egui::Color32)> = Vec::new();
    if let Some(dir) = argument_string(tool, &["workdir"])
        && dir != "."
    {
        meta.push((format!("in {dir}"), colors.dim));
    }
    if let Some(result) = &tool.result {
        if !result.output.duration.is_zero() {
            meta.push((format_duration(result.output.duration), colors.dim));
        }
        if let Some(code) = result.output.exit_code
            && code != 0
        {
            meta.push((format!("exit {code}"), colors.rose));
        }
    }
    if !meta.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (text, color) in meta {
                ui.add(Text::caption(text).color(color));
            }
        });
    }
    if let Some(result) = &tool.result {
        let text = result.output.text.trim_end_matches('\n');
        if !text.is_empty() {
            terminal_block(ui, context, text, tool.failed(), colors);
        }
    }
}

fn draw_host(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    tool: &ToolRow,
    colors: &TranscriptColors,
) {
    if let Some(command) = argument_string(tool, &["command"]) {
        command_line(ui, context, &command, colors);
    }
    if let Some(result) = &tool.result {
        let text = result.output.text.trim_end_matches('\n');
        if !text.is_empty() {
            terminal_block(ui, context, text, tool.failed(), colors);
        }
    }
}

fn terminal_block(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    text: &str,
    failed: bool,
    colors: &TranscriptColors,
) {
    let lines = parse_ansi(text);
    if lines.is_empty() {
        return;
    }
    let shown = lines.len().min(MAX_TERMINAL_LINES);
    let default_fg = if failed { colors.rose } else { colors.ink };
    let more = lines.len().saturating_sub(shown);
    code_frame(
        ui,
        context,
        "terminal",
        CodeScroll::Both,
        MAX_EXPANDED_HEIGHT,
        |ui| {
            let job = ansi_job(ui, &lines[..shown], &context.theme.palette, default_fg);
            selectable_job(ui, job);
            if more > 0 {
                ui.add(Text::caption(format!("… {more} more lines")).color(colors.dim));
            }
        },
    );
}

// ---------------------------------------------------------------------------
// ANSI

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnsiColor {
    Index(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AnsiStyle {
    fg: Option<AnsiColor>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AnsiSpan {
    text: String,
    style: AnsiStyle,
}

fn push_span(line: &mut Vec<AnsiSpan>, text: &str, style: AnsiStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.last_mut()
        && last.style == style
    {
        last.text.push_str(text);
        return;
    }
    line.push(AnsiSpan {
        text: text.to_owned(),
        style,
    });
}

fn apply_sgr(style: &mut AnsiStyle, params: &str) {
    let params: Vec<u16> = if params.is_empty() {
        vec![0]
    } else {
        params
            .split(';')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    let mut index = 0;
    while index < params.len() {
        match params[index] {
            0 => *style = AnsiStyle::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            3 => style.italic = true,
            4 => style.underline = true,
            22 => {
                style.bold = false;
                style.dim = false;
            }
            23 => style.italic = false,
            24 => style.underline = false,
            30..=37 => style.fg = Some(AnsiColor::Index((params[index] - 30) as u8)),
            39 => style.fg = None,
            90..=97 => style.fg = Some(AnsiColor::Index((params[index] - 90 + 8) as u8)),
            38 => {
                if index + 1 < params.len() {
                    match params[index + 1] {
                        5 if index + 2 < params.len() => {
                            style.fg = Some(AnsiColor::Index(params[index + 2].min(255) as u8));
                            index += 2;
                        }
                        2 if index + 4 < params.len() => {
                            style.fg = Some(AnsiColor::Rgb(
                                params[index + 2] as u8,
                                params[index + 3] as u8,
                                params[index + 4] as u8,
                            ));
                            index += 4;
                        }
                        _ => {}
                    }
                }
            }
            // Background colours: skip their extended parameters too.
            48 => {
                if index + 1 < params.len() {
                    match params[index + 1] {
                        5 => index += 2,
                        2 => index += 4,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
}

fn parse_ansi(text: &str) -> Vec<Vec<AnsiSpan>> {
    let mut lines: Vec<Vec<AnsiSpan>> = Vec::new();
    let mut line: Vec<AnsiSpan> = Vec::new();
    let mut style = AnsiStyle::default();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\x1b' => match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    let mut final_byte = None;
                    while let Some(next) = chars.next() {
                        if ('@'..='~').contains(&next) {
                            final_byte = Some(next);
                            break;
                        }
                        params.push(next);
                    }
                    if final_byte == Some('m') {
                        apply_sgr(&mut style, &params);
                    }
                }
                Some(']') => {
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' => lines.push(std::mem::take(&mut line)),
            '\r' => line.clear(),
            '\t' => push_span(&mut line, "    ", style),
            c if c.is_control() => {}
            c => push_span(&mut line, c.encode_utf8(&mut [0; 4]), style),
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    while lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    lines
}

fn ansi_256(index: u8) -> (u8, u8, u8) {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    if index < 16 {
        (0, 0, 0)
    } else if index < 232 {
        let index = index - 16;
        (
            LEVELS[(index / 36) as usize],
            LEVELS[((index / 6) % 6) as usize],
            LEVELS[(index % 6) as usize],
        )
    } else {
        let value = 8 + 10 * (index - 232);
        (value, value, value)
    }
}

fn ansi_color(color: AnsiColor, palette: &bedtime::ui::theme::Palette) -> egui::Color32 {
    match color {
        AnsiColor::Index(index) if index < 16 => theme::color(palette.terminal[index as usize]),
        AnsiColor::Index(index) => {
            let (r, g, b) = ansi_256(index);
            egui::Color32::from_rgb(r, g, b)
        }
        AnsiColor::Rgb(r, g, b) => egui::Color32::from_rgb(r, g, b),
    }
}

fn ansi_job(
    ui: &egui::Ui,
    lines: &[Vec<AnsiSpan>],
    palette: &bedtime::ui::theme::Palette,
    default_fg: egui::Color32,
) -> egui::text::LayoutJob {
    let mono = mono_font(ui);
    let bold = mono_bold(ui);
    let mut job = egui::text::LayoutJob::default();
    for (line_index, line) in lines.iter().enumerate() {
        if line_index > 0 {
            job.append(
                "\n",
                0.0,
                egui::TextFormat {
                    font_id: mono.clone(),
                    color: default_fg,
                    ..Default::default()
                },
            );
        }
        let plain = line.iter().all(|span| span.style.fg.is_none());
        let line_text: String = line.iter().map(|span| span.text.as_str()).collect();
        let special = if plain
            && (line_text.starts_with("[exit code") || line_text.starts_with("[terminated"))
        {
            Some(theme::color(palette.error))
        } else if plain && line_text == "[output truncated]" {
            Some(theme::color(palette.muted))
        } else {
            None
        };
        for span in line {
            let color = match special {
                Some(color) => color,
                None => span
                    .style
                    .fg
                    .map(|fg| ansi_color(fg, palette))
                    .unwrap_or(default_fg),
            };
            let color = if span.style.dim {
                color.gamma_multiply(0.6)
            } else {
                color
            };
            let font = if span.style.bold {
                bold.clone()
            } else {
                mono.clone()
            };
            let underline = if span.style.underline {
                egui::Stroke::new(1.0, color)
            } else {
                egui::Stroke::NONE
            };
            job.append(
                &span.text,
                0.0,
                egui::TextFormat {
                    font_id: font,
                    color,
                    italics: span.style.italic,
                    underline,
                    ..Default::default()
                },
            );
        }
    }
    job.wrap.max_width = ui.available_width();
    job.wrap.break_anywhere = true;
    job
}

fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs_f32();
    if seconds < 1.0 {
        format!("{}ms", duration.as_millis().max(1))
    } else if seconds < 60.0 {
        format!("{seconds:.1}s")
    } else {
        format!("{}m {:.0}s", duration.as_secs() / 60, seconds % 60.0)
    }
}

// ---------------------------------------------------------------------------
// read / images

fn draw_read(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    tool: &mut ToolRow,
    cwd: &Path,
    intents: &mut Vec<ChatIntent>,
    colors: &TranscriptColors,
) {
    let Some(result) = tool.result.as_ref() else {
        draw_arguments(ui, context, tool, colors);
        return;
    };
    let path = tool
        .target_path()
        .map(PathBuf::from)
        .or_else(|| result.output.written.first().cloned());
    let annotation = result.output.annotation.clone().unwrap_or_default();
    if !result.output.attachments.is_empty() {
        draw_file_header(
            ui,
            context,
            cwd,
            path.as_deref(),
            &annotation,
            None,
            intents,
            colors,
        );
        draw_attachments(ui, context, index, &result.output.attachments, colors);
        let caption = result.output.text.trim();
        if !caption.is_empty() {
            ui.add(Text::caption(caption).color(colors.dim).wrap());
        }
        return;
    }
    let text = result.output.text.trim_end_matches('\n').to_owned();
    if let Some(excerpt) = parse_read(&text) {
        let start = excerpt.lines.first().map(|(line, _)| *line);
        draw_file_header(
            ui,
            context,
            cwd,
            path.as_deref(),
            &annotation,
            start,
            intents,
            colors,
        );
        let language = path.as_deref().map(language_for).unwrap_or("");
        let source = fenced(language, &excerpt.code());
        let view = tool
            .view
            .get_or_insert_with(|| transcript_markdown(&source));
        ui.push_id(("celeste-tool-md", index), |ui| {
            let _ = scroll_markdown(ui, context, index, view);
        });
        if let Some(note) = excerpt.note {
            ui.add(Text::caption(note).color(colors.dim).wrap());
        }
    } else {
        if let Some(path) = path.as_deref() {
            draw_file_header(
                ui,
                context,
                cwd,
                Some(path),
                &annotation,
                None,
                intents,
                colors,
            );
        }
        detail_text(ui, text.trim(), colors.ink);
    }
}

fn draw_file_header(
    ui: &mut egui::Ui,
    _context: &UiContext<'_>,
    cwd: &Path,
    path: Option<&Path>,
    note: &str,
    line: Option<u32>,
    intents: &mut Vec<ChatIntent>,
    colors: &TranscriptColors,
) {
    if path.is_none() && note.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !note.is_empty() {
                ui.add(Text::caption(note).color(colors.dim));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if let Some(path) = path {
                    let name = show_path(cwd, path);
                    let link = ui.add(
                        Text::new(name)
                            .color(colors.secondary)
                            .truncate()
                            .clickable(),
                    );
                    (&link).tip("Open file");
                    if link.clicked() {
                        intents.push(ChatIntent::OpenFile {
                            path: path.to_path_buf(),
                            line,
                        });
                    }
                }
            });
        });
    });
}

#[derive(Clone)]
enum CachedImage {
    Ready(egui::TextureHandle),
    Failed(String),
}

pub(super) fn image_texture(
    ctx: &egui::Context,
    id: egui::Id,
    attachment: &Attachment,
) -> Result<egui::TextureHandle, String> {
    if let Some(cached) = ctx.data(|data| data.get_temp::<CachedImage>(id)) {
        return match cached {
            CachedImage::Ready(handle) => Ok(handle),
            CachedImage::Failed(error) => Err(error),
        };
    }
    let outcome = match bedtime::ui::image::decode(&attachment.data) {
        Ok(decoded) => match decoded.frames.first() {
            Some(frame) => {
                let [width, height] = frame.size;
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [width as usize, height as usize],
                    &frame.rgba,
                );
                Ok(ctx.load_texture(
                    format!("celeste-attachment-{id:?}"),
                    image,
                    egui::TextureOptions::LINEAR,
                ))
            }
            None => Err("It has no frames to show".to_owned()),
        },
        Err(error) => Err(error),
    };
    let cached = match &outcome {
        Ok(handle) => CachedImage::Ready(handle.clone()),
        Err(error) => CachedImage::Failed(error.clone()),
    };
    ctx.data_mut(|data| data.insert_temp(id, cached));
    outcome
}

fn draw_attachments(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    attachments: &[Attachment],
    colors: &TranscriptColors,
) {
    for (attachment_index, attachment) in attachments.iter().enumerate() {
        if attachment.media_type.starts_with("image/") {
            let id = egui::Id::new((
                "celeste-attachment",
                index,
                attachment_index,
                attachment.data.len(),
            ));
            match image_texture(ui.ctx(), id, attachment) {
                Ok(handle) => {
                    let [width, height] = handle.size();
                    let (width, height) = (width as f32, height as f32);
                    let max_width = ui.available_width().max(80.0);
                    let scale = (max_width / width)
                        .min(MAX_IMAGE_HEIGHT / height)
                        .min(1.0)
                        .max(0.01);
                    let size = egui::vec2((width * scale).max(1.0), (height * scale).max(1.0));
                    ui.add(
                        egui::Image::from_texture(egui::load::SizedTexture::new(handle.id(), size))
                            .corner_radius(context.metrics.rounding),
                    );
                    let name = attachment
                        .name
                        .clone()
                        .unwrap_or_else(|| "image".to_owned());
                    ui.add(
                        Text::caption(format!("{name} · {width:.0}×{height:.0}")).color(colors.dim),
                    );
                }
                Err(error) => {
                    ui.add(
                        Text::caption(format!("Couldn't show image: {error}"))
                            .color(colors.dim)
                            .wrap(),
                    );
                }
            }
        } else if attachment.is_pdf() {
            let name = attachment
                .name
                .clone()
                .unwrap_or_else(|| "document.pdf".to_owned());
            let pages = attachment
                .pages
                .map(|pages| format!(" · {pages} pages"))
                .unwrap_or_default();
            ui.horizontal(|ui| {
                let icon_side = Control::icon(ui);
                {
                    let mut frame = context.frame(ui);
                    frame.icon(BuiltinIcon::Text, icon_side, colors.dim);
                }
                ui.add(Text::new(name).color(colors.ink));
                ui.add(Text::caption(format!("PDF{pages}")).color(colors.dim));
            });
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadExcerpt {
    lines: Vec<(u32, String)>,
    note: Option<String>,
}

impl ReadExcerpt {
    fn code(&self) -> String {
        self.lines
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn parse_numbered_line(raw: &str) -> Option<(u32, &str)> {
    let (number, text) = raw.split_once('→')?;
    let number = number.trim().parse::<u32>().ok()?;
    Some((number, text))
}

fn parse_read(text: &str) -> Option<ReadExcerpt> {
    let mut lines = Vec::new();
    let mut notes = Vec::new();
    for raw in text.lines() {
        if let Some((number, rest)) = parse_numbered_line(raw) {
            lines.push((number, rest.to_owned()));
        } else if raw.trim().is_empty() {
            continue;
        } else if let Some(note) = raw
            .trim()
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
        {
            notes.push(note.to_owned());
        } else {
            return None;
        }
    }
    if lines.is_empty() {
        return None;
    }
    let note = (!notes.is_empty()).then(|| notes.join(" · "));
    Some(ReadExcerpt { lines, note })
}

// ---------------------------------------------------------------------------
// edit / write

fn draw_change(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    tool: &mut ToolRow,
    cwd: &Path,
    intents: &mut Vec<ChatIntent>,
    colors: &TranscriptColors,
) {
    let Some(result) = tool.result.as_ref() else {
        draw_arguments(ui, context, tool, colors);
        return;
    };
    if let Some(diff) = &result.output.diff {
        let annotation = result.output.annotation.as_deref().unwrap_or("");
        draw_diff_card(ui, context, diff, annotation, cwd, intents, colors);
        return;
    }
    let path = tool
        .target_path()
        .map(PathBuf::from)
        .or_else(|| result.output.written.first().cloned());
    let annotation = result.output.annotation.clone().unwrap_or_default();
    let text = result.output.text.clone();
    let is_write = tool.name == "write";
    if is_write {
        let note = if text.starts_with("Wrote ") {
            "new file".to_owned()
        } else {
            annotation
        };
        draw_file_header(
            ui,
            context,
            cwd,
            path.as_deref(),
            &note,
            None,
            intents,
            colors,
        );
        match argument_string(tool, &["content"]) {
            Some(content) => {
                draw_code_content(ui, context, index, tool, path.as_deref(), &content, colors)
            }
            None => detail_text(ui, text.trim(), colors.ink),
        }
    } else {
        draw_hunks(ui, context, text.trim(), colors);
    }
}

fn draw_code_content(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    tool: &mut ToolRow,
    path: Option<&Path>,
    content: &str,
    colors: &TranscriptColors,
) {
    if content.is_empty() {
        ui.add(Text::caption("(empty file)").color(colors.dim));
        return;
    }
    let lines: Vec<&str> = content.lines().collect();
    let shown = lines.len().min(MAX_CODE_LINES);
    let language = path.map(language_for).unwrap_or("");
    let source = fenced(language, &lines[..shown].join("\n"));
    let view = tool
        .view
        .get_or_insert_with(|| transcript_markdown(&source));
    ui.push_id(("celeste-tool-md", index), |ui| {
        let _ = scroll_markdown(ui, context, index, view);
    });
    if lines.len() > shown {
        ui.add(Text::caption(format!("… {} more lines", lines.len() - shown)).color(colors.dim));
    }
}

fn draw_hunks(ui: &mut egui::Ui, context: &UiContext<'_>, text: &str, colors: &TranscriptColors) {
    if text.is_empty() {
        return;
    }
    let lines: Vec<&str> = text.lines().collect();
    code_frame(
        ui,
        context,
        "hunks",
        CodeScroll::Both,
        MAX_EXPANDED_HEIGHT,
        |ui| {
            let mono = mono_font(ui);
            let bold = mono_bold(ui);
            let mut job = egui::text::LayoutJob::default();
            for (index, line) in lines.iter().enumerate() {
                let (font, color) = if line.starts_with("@@") {
                    (mono.clone(), colors.dim)
                } else if line.starts_with('-') {
                    (bold.clone(), colors.rose)
                } else if line.starts_with('+') {
                    (bold.clone(), colors.mint)
                } else {
                    (mono.clone(), colors.ink)
                };
                job.append(
                    line,
                    0.0,
                    egui::TextFormat {
                        font_id: font,
                        color,
                        ..Default::default()
                    },
                );
                if index + 1 < lines.len() {
                    job.append(
                        "\n",
                        0.0,
                        egui::TextFormat {
                            font_id: mono.clone(),
                            color: colors.dim,
                            ..Default::default()
                        },
                    );
                }
            }
            job.wrap.max_width = ui.available_width();
            job.wrap.break_anywhere = true;
            selectable_job(ui, job);
        },
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DiffLine {
    Context { old: u32, new: u32, text: String },
    Removed { old: u32, text: String },
    Added { new: u32, text: String },
}

fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

fn diff_lines(before: &str, after: &str) -> Vec<DiffLine> {
    let old = split_lines(before);
    let new = split_lines(after);
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];
    let mut out = Vec::new();
    for index in 0..prefix {
        out.push(DiffLine::Context {
            old: index as u32 + 1,
            new: index as u32 + 1,
            text: old[index].to_owned(),
        });
    }
    if old_mid.len().saturating_mul(new_mid.len()) <= 1_000_000 {
        out.extend(lcs_diff(old_mid, new_mid, prefix as u32));
    } else {
        for (index, line) in old_mid.iter().enumerate() {
            out.push(DiffLine::Removed {
                old: prefix as u32 + index as u32 + 1,
                text: (*line).to_owned(),
            });
        }
        for (index, line) in new_mid.iter().enumerate() {
            out.push(DiffLine::Added {
                new: prefix as u32 + index as u32 + 1,
                text: (*line).to_owned(),
            });
        }
    }
    for index in 0..suffix {
        let old_index = old.len() - suffix + index;
        let new_index = new.len() - suffix + index;
        out.push(DiffLine::Context {
            old: old_index as u32 + 1,
            new: new_index as u32 + 1,
            text: old[old_index].to_owned(),
        });
    }
    out
}

fn lcs_diff(old: &[&str], new: &[&str], offset: u32) -> Vec<DiffLine> {
    let rows = old.len();
    let columns = new.len();
    let width = columns + 1;
    let mut table = vec![0u32; (rows + 1) * width];
    for row in (0..rows).rev() {
        for column in (0..columns).rev() {
            table[row * width + column] = if old[row] == new[column] {
                table[(row + 1) * width + column + 1] + 1
            } else {
                table[(row + 1) * width + column].max(table[row * width + column + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut row, mut column) = (0, 0);
    while row < rows && column < columns {
        if old[row] == new[column] {
            out.push(DiffLine::Context {
                old: offset + row as u32 + 1,
                new: offset + column as u32 + 1,
                text: old[row].to_owned(),
            });
            row += 1;
            column += 1;
        } else if table[(row + 1) * width + column] >= table[row * width + column + 1] {
            out.push(DiffLine::Removed {
                old: offset + row as u32 + 1,
                text: old[row].to_owned(),
            });
            row += 1;
        } else {
            out.push(DiffLine::Added {
                new: offset + column as u32 + 1,
                text: new[column].to_owned(),
            });
            column += 1;
        }
    }
    while row < rows {
        out.push(DiffLine::Removed {
            old: offset + row as u32 + 1,
            text: old[row].to_owned(),
        });
        row += 1;
    }
    while column < columns {
        out.push(DiffLine::Added {
            new: offset + column as u32 + 1,
            text: new[column].to_owned(),
        });
        column += 1;
    }
    out
}

fn draw_diff_card(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    diff: &Diff,
    annotation: &str,
    cwd: &Path,
    intents: &mut Vec<ChatIntent>,
    colors: &TranscriptColors,
) {
    let lines = diff_lines(&diff.before, &diff.after);
    let added = lines
        .iter()
        .filter(|line| matches!(line, DiffLine::Added { .. }))
        .count();
    let removed = lines
        .iter()
        .filter(|line| matches!(line, DiffLine::Removed { .. }))
        .count();
    let first = lines.iter().find_map(|line| match line {
        DiffLine::Added { new, .. } => Some(*new),
        DiffLine::Removed { old, .. } => Some(*old),
        DiffLine::Context { .. } => None,
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !annotation.is_empty() {
                ui.add(Text::caption(annotation).color(colors.dim));
            }
            ui.add(Text::new(format!("−{removed}")).color(colors.rose));
            ui.add(Text::new(format!("+{added}")).color(colors.mint));
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let name = relative_display(cwd, &diff.path);
                let link = ui.add(
                    Text::new(name)
                        .color(colors.secondary)
                        .truncate()
                        .clickable(),
                );
                (&link).tip("Open file");
                if link.clicked() {
                    intents.push(ChatIntent::OpenFile {
                        path: diff.path.clone(),
                        line: first,
                    });
                }
            });
        });
    });
    let shown = lines.len().min(MAX_DIFF_LINES);
    let more = lines.len().saturating_sub(shown);
    code_frame(
        ui,
        context,
        "diff",
        CodeScroll::Both,
        MAX_EXPANDED_HEIGHT,
        |ui| {
            let job = diff_job(ui, &lines[..shown], colors);
            selectable_job(ui, job);
            if more > 0 {
                ui.add(Text::caption(format!("… {more} more lines")).color(colors.dim));
            }
        },
    );
}

fn diff_job(ui: &egui::Ui, lines: &[DiffLine], colors: &TranscriptColors) -> egui::text::LayoutJob {
    let mono = mono_font(ui);
    let bold = mono_bold(ui);
    let widest = lines
        .iter()
        .map(|line| match line {
            DiffLine::Context { new, .. } => *new,
            DiffLine::Removed { old, .. } => *old,
            DiffLine::Added { new, .. } => *new,
        })
        .max()
        .unwrap_or(1);
    let width = widest.to_string().len();
    let mut job = egui::text::LayoutJob::default();
    for (index, line) in lines.iter().enumerate() {
        let (number, sign, sign_color, text_color, background) = match line {
            DiffLine::Context { new, .. } => (
                *new,
                " ",
                colors.dim,
                colors.dim,
                egui::Color32::TRANSPARENT,
            ),
            DiffLine::Removed { old, .. } => (
                *old,
                "-",
                colors.rose,
                colors.ink,
                translucent(colors.rose, 28),
            ),
            DiffLine::Added { new, .. } => (
                *new,
                "+",
                colors.mint,
                colors.ink,
                translucent(colors.mint, 28),
            ),
        };
        job.append(
            &format!("{number:>width$} "),
            0.0,
            egui::TextFormat {
                font_id: mono.clone(),
                color: colors.dim,
                ..Default::default()
            },
        );
        job.append(
            &format!("{sign} "),
            0.0,
            egui::TextFormat {
                font_id: bold.clone(),
                color: sign_color,
                background,
                ..Default::default()
            },
        );
        let text = match line {
            DiffLine::Context { text, .. }
            | DiffLine::Removed { text, .. }
            | DiffLine::Added { text, .. } => text,
        };
        job.append(
            text,
            0.0,
            egui::TextFormat {
                font_id: mono.clone(),
                color: text_color,
                background,
                ..Default::default()
            },
        );
        if index + 1 < lines.len() {
            job.append(
                "\n",
                0.0,
                egui::TextFormat {
                    font_id: mono.clone(),
                    color: colors.dim,
                    ..Default::default()
                },
            );
        }
    }
    job.wrap.max_width = ui.available_width();
    job.wrap.break_anywhere = true;
    job
}

// ---------------------------------------------------------------------------
// File lists (grep / glob / list style tools)

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileHit {
    path: String,
    line: Option<u32>,
    text: Option<String>,
}

fn is_file_list_tool(name: &str) -> bool {
    matches!(
        name,
        "grep"
            | "rg"
            | "ripgrep"
            | "glob"
            | "list"
            | "ls"
            | "find"
            | "list_files"
            | "list_dir"
            | "files"
            | "search_files"
            | "search"
    )
}

fn is_list_summary(line: &str) -> bool {
    line == "--"
        || line.starts_with('[')
        || line.starts_with('(')
        || line.starts_with("Found ")
        || line.starts_with("No ")
        || line.starts_with("Total ")
        || line.starts_with("Showing ")
}

fn parse_grep_line(line: &str) -> Option<FileHit> {
    let mut search = 0;
    while let Some(offset) = line[search..].find(':') {
        let colon = search + offset;
        let rest = &line[colon + 1..];
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits > 0 && rest[digits..].starts_with(':') {
            let number = rest[..digits].parse::<u32>().ok()?;
            if number == 0 {
                return None;
            }
            let path = line[..colon].trim();
            if path.is_empty() {
                return None;
            }
            let mut tail = &rest[digits + 1..];
            // Optional column: `path:line:column: text`.
            if let Some(column_end) = tail.find(':') {
                let column = &tail[..column_end];
                if !column.is_empty() && column.chars().all(|c| c.is_ascii_digit()) {
                    tail = &tail[column_end + 1..];
                }
            }
            let text = tail.trim();
            return Some(FileHit {
                path: path.to_owned(),
                line: Some(number),
                text: (!text.is_empty()).then(|| text.to_owned()),
            });
        }
        search = colon + 1;
    }
    None
}

fn parse_file_hits(name: &str, text: &str) -> Option<Vec<FileHit>> {
    if !is_file_list_tool(name) {
        return None;
    }
    let grep_like = matches!(name, "grep" | "rg" | "ripgrep" | "search_files" | "search");
    let mut hits = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || is_list_summary(line) {
            continue;
        }
        if let Some(hit) = parse_grep_line(line) {
            hits.push(hit);
        } else if !grep_like {
            hits.push(FileHit {
                path: line.to_owned(),
                line: None,
                text: None,
            });
        }
    }
    (!hits.is_empty()).then_some(hits)
}

fn draw_file_hits(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    hits: &[FileHit],
    cwd: &Path,
    intents: &mut Vec<ChatIntent>,
    colors: &TranscriptColors,
) {
    let count = hits.len();
    ui.add(
        Text::caption(format!(
            "{count} {}",
            if count == 1 { "result" } else { "results" }
        ))
        .color(colors.dim),
    );
    let shown = count.min(MAX_FILE_HITS);
    let icon_side = Control::icon(ui);
    bounded_scroll_area(
        ui,
        ("celeste-tool-file-hits", index),
        CodeScroll::Vertical,
        MAX_EXPANDED_HEIGHT,
        |ui| {
            for (hit_index, hit) in hits[..shown].iter().enumerate() {
                let path = Path::new(&hit.path);
                let label = match hit.line {
                    Some(line) => format!("{}:{line}", show_path(cwd, path)),
                    None => show_path(cwd, path),
                };
                let response = clickable_row(ui, (index, "hit", hit_index), |ui| {
                    {
                        let mut frame = context.frame(ui);
                        frame.icon(
                            bedtime::file_explorer::file_icon(path),
                            icon_side,
                            colors.dim,
                        );
                    }
                    ui.add(Text::new(label).color(colors.secondary).truncate());
                });
                if let Some(text) = &hit.text {
                    (&response).tip(one_line(text).unwrap_or_default());
                }
                if response.clicked() {
                    intents.push(ChatIntent::OpenFile {
                        path: PathBuf::from(&hit.path),
                        line: hit.line,
                    });
                }
            }
        },
    );
    if count > shown {
        ui.add(Text::caption(format!("… {} more", count - shown)).color(colors.dim));
    }
}

// ---------------------------------------------------------------------------
// Web and skills

struct WebHit {
    title: String,
    url: String,
    summary: String,
}

fn parse_web_fetch(text: &str) -> (Option<String>, Option<String>, String) {
    let lines: Vec<&str> = text.lines().collect();
    let mut title = None;
    let mut url = None;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if let Some(rest) = line.strip_prefix("Title: ") {
            title = Some(rest.to_owned());
        } else if let Some(rest) = line.strip_prefix("URL: ") {
            url = Some(rest.trim().to_owned());
        } else {
            break;
        }
        index += 1;
    }
    if title.is_none() && url.is_none() {
        return (None, None, text.to_owned());
    }
    while index < lines.len() && lines[index].trim().is_empty() {
        index += 1;
    }
    (title, url, lines[index..].join("\n"))
}

fn parse_web_search(text: &str) -> Vec<WebHit> {
    let mut hits = Vec::new();
    for block in text.split("\n\n") {
        let mut lines = block.lines();
        let Some(first) = lines.next() else {
            continue;
        };
        let Some((number, rest)) = first.split_once(". ") else {
            continue;
        };
        if number.trim().parse::<usize>().is_err() {
            continue;
        }
        let Some(url_line) = lines.next() else {
            continue;
        };
        let url = url_line.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let summary = lines.collect::<Vec<_>>().join("\n").trim().to_owned();
        hits.push(WebHit {
            title: rest.trim().to_owned(),
            url: url.to_owned(),
            summary,
        });
    }
    hits
}

fn draw_web_fetch(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    tool: &mut ToolRow,
    intents: &mut Vec<ChatIntent>,
    colors: &TranscriptColors,
) {
    let Some(result) = tool.result.as_ref() else {
        draw_arguments(ui, context, tool, colors);
        return;
    };
    let text = result.output.text.clone();
    let (title, url, body) = parse_web_fetch(&text);
    if let Some(url) = &url {
        let link = ui.add(
            Text::new(url.as_str())
                .color(colors.secondary)
                .truncate()
                .clickable(),
        );
        (&link).tip("Open link");
        if link.clicked() {
            intents.push(ChatIntent::OpenLink(url.clone()));
        }
    }
    if let Some(title) = &title {
        ui.add(Text::new(title.as_str()).color(colors.ink).strong().wrap());
    }
    if !body.trim().is_empty() {
        let view = tool.view.get_or_insert_with(|| transcript_markdown(&body));
        ui.push_id(("celeste-tool-md", index), |ui| {
            if let Some(link) = scroll_markdown(ui, context, index, view) {
                intents.push(ChatIntent::OpenLink(link));
            }
        });
    }
}

fn draw_web_search(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    tool: &ToolRow,
    intents: &mut Vec<ChatIntent>,
    colors: &TranscriptColors,
) {
    let Some(result) = tool.result.as_ref() else {
        draw_arguments(ui, context, tool, colors);
        return;
    };
    let text = result.output.text.trim();
    if text.is_empty() || text == "No results found." {
        ui.add(
            Text::caption(if text.is_empty() {
                "(no results)"
            } else {
                text
            })
            .color(colors.dim),
        );
        return;
    }
    let hits = parse_web_search(text);
    if hits.is_empty() {
        detail_text(ui, text, colors.ink);
        return;
    }
    for (index, hit) in hits.iter().enumerate() {
        if index > 0 {
            ui.add_space(4.0);
        }
        let title = ui.add(
            Text::new(hit.title.as_str())
                .color(colors.accent)
                .strong()
                .wrap()
                .clickable(),
        );
        (&title).tip("Open link");
        if title.clicked() {
            intents.push(ChatIntent::OpenLink(hit.url.clone()));
        }
        if !hit.url.is_empty() {
            let url = ui.add(
                Text::new(hit.url.as_str())
                    .color(colors.secondary)
                    .truncate()
                    .clickable(),
            );
            if url.clicked() {
                intents.push(ChatIntent::OpenLink(hit.url.clone()));
            }
        }
        if !hit.summary.is_empty() {
            ui.add(Text::new(hit.summary.as_str()).color(colors.dim).wrap());
        }
    }
}

fn draw_skill(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    tool: &mut ToolRow,
    colors: &TranscriptColors,
) {
    let Some(result) = tool.result.as_ref() else {
        draw_arguments(ui, context, tool, colors);
        return;
    };
    let text = result.output.text.clone();
    let mut header = Vec::new();
    let mut body = String::new();
    let mut in_body = false;
    for line in text.lines() {
        if in_body {
            body.push_str(line);
            body.push('\n');
        } else if line.trim().is_empty() {
            in_body = true;
        } else {
            header.push(line.to_owned());
        }
    }
    if !body.trim().is_empty() {
        for line in header {
            ui.add(Text::caption(line).color(colors.dim).truncate());
        }
        let view = tool.view.get_or_insert_with(|| transcript_markdown(&body));
        ui.push_id(("celeste-tool-md", index), |ui| {
            let _ = scroll_markdown(ui, context, index, view);
        });
    } else {
        detail_text(ui, text.trim(), colors.ink);
    }
}

// ---------------------------------------------------------------------------
// Generic fallback

fn draw_generic(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    tool: &ToolRow,
    cwd: &Path,
    intents: &mut Vec<ChatIntent>,
    colors: &TranscriptColors,
) {
    if tool_action(&tool.name) != tool.name {
        if let Some(preview) = tool.preview() {
            detail_text(ui, &preview, colors.dim);
        }
        if let Some(result) = &tool.result {
            let text = result.output.text.trim_matches(['\r', '\n']);
            if !text.is_empty() {
                detail_text(ui, text, colors.ink);
            }
        }
        return;
    }
    if let Some(target) = tool.target_path() {
        let path = PathBuf::from(&target);
        draw_file_header(ui, context, cwd, Some(&path), "", None, intents, colors);
    }
    if let Some(result) = &tool.result {
        for path in &result.output.written {
            draw_file_header(
                ui,
                context,
                cwd,
                Some(path),
                "written",
                None,
                intents,
                colors,
            );
        }
    }
    draw_arguments(ui, context, tool, colors);
    let Some(result) = &tool.result else {
        return;
    };
    let text = result.output.text.trim();
    if text.is_empty() {
        return;
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
        && (value.is_object() || value.is_array())
    {
        draw_json(ui, context, "result", &value, colors);
        return;
    }
    detail_text(ui, text, colors.ink);
}

// ---------------------------------------------------------------------------
// Language names and fences

fn language_for(path: &Path) -> &'static str {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    match name {
        "Dockerfile" | "Containerfile" => return "dockerfile",
        "Makefile" | "GNUmakefile" => return "make",
        "CMakeLists.txt" => return "cmake",
        _ => {}
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "rs" => "rust",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "cs" => "c-sharp",
        "java" => "java",
        "go" => "go",
        "swift" => "swift",
        "kt" | "kts" => "kotlin",
        "dart" => "dart",
        "py" | "pyi" => "python",
        "rb" => "ruby",
        "php" => "php",
        "lua" => "lua",
        "sh" | "bash" | "zsh" | "fish" => "bash",
        "ps1" => "powershell",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "html" | "htm" => "html",
        "css" | "scss" | "less" => "css",
        "json" | "jsonc" => "json",
        "yaml" | "yml" => "yaml",
        "toml" | "ini" | "ron" => "toml",
        "xml" | "svg" => "xml",
        "md" | "markdown" => "markdown",
        "sql" => "sql",
        "dockerfile" => "dockerfile",
        "cmake" => "cmake",
        "mk" => "make",
        "tf" | "hcl" => "hcl",
        _ => "",
    }
}

fn fenced(language: &str, body: &str) -> String {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{body}\n{fence}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_colours_bold_and_reset_are_parsed() {
        let lines = parse_ansi("\x1b[31mred\x1b[0m plain \x1b[1;32mbold green\x1b[0m");
        assert_eq!(lines.len(), 1);
        let spans = &lines[0];
        assert_eq!(spans[0].text, "red");
        assert_eq!(spans[0].style.fg, Some(AnsiColor::Index(1)));
        assert_eq!(spans[1].text, " plain ");
        assert_eq!(spans[1].style, AnsiStyle::default());
        assert_eq!(spans[2].text, "bold green");
        assert_eq!(spans[2].style.fg, Some(AnsiColor::Index(2)));
        assert!(spans[2].style.bold);
    }

    #[test]
    fn ansi_256_truecolour_and_osc_links_are_handled() {
        let lines = parse_ansi(
            "\x1b[38;5;196mred\x1b[0m \x1b[38;2;1;2;3mtrue\x1b[0m \x1b]8;;https://example.com\x07link\x1b]8;;\x07",
        );
        let spans = &lines[0];
        assert_eq!(spans[0].style.fg, Some(AnsiColor::Index(196)));
        let truecolor = spans.iter().find(|span| span.text == "true").unwrap();
        assert_eq!(truecolor.style.fg, Some(AnsiColor::Rgb(1, 2, 3)));
        let link = spans
            .iter()
            .find(|span| span.text.contains("link"))
            .unwrap();
        assert_eq!(link.style.fg, None);
        assert!(!link.text.contains('\x1b'));
        assert!(!spans.iter().any(|span| span.text.contains('\x1b')));
    }

    #[test]
    fn carriage_return_rewrites_the_line_and_tabs_expand() {
        let lines = parse_ansi("old\rnew\tend\nnext");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0][0].text, "new    end");
        assert_eq!(lines[1][0].text, "next");
    }

    #[test]
    fn diff_lines_mark_context_removed_and_added_with_numbers() {
        let lines = diff_lines("a\nb\nc\n", "a\nB\nc\nd\n");
        assert_eq!(
            lines,
            vec![
                DiffLine::Context {
                    old: 1,
                    new: 1,
                    text: "a".into()
                },
                DiffLine::Removed {
                    old: 2,
                    text: "b".into()
                },
                DiffLine::Added {
                    new: 2,
                    text: "B".into()
                },
                DiffLine::Context {
                    old: 3,
                    new: 3,
                    text: "c".into()
                },
                DiffLine::Added {
                    new: 4,
                    text: "d".into()
                },
            ]
        );
    }

    #[test]
    fn diff_lines_keep_crlf_content_readable() {
        let lines = diff_lines("one\r\ntwo\r\n", "one\r\nthree\r\n");
        assert_eq!(
            lines,
            vec![
                DiffLine::Context {
                    old: 1,
                    new: 1,
                    text: "one".into()
                },
                DiffLine::Removed {
                    old: 2,
                    text: "two".into()
                },
                DiffLine::Added {
                    new: 2,
                    text: "three".into()
                },
            ]
        );
    }

    #[test]
    fn read_output_is_split_into_numbered_lines_and_a_note() {
        let excerpt = parse_read(" 4→four\n 5→five\n[lines 4-5 of 10 · next: offset=6]").unwrap();
        assert_eq!(
            excerpt.lines,
            vec![(4, "four".to_owned()), (5, "five".to_owned())]
        );
        assert_eq!(
            excerpt.note.as_deref(),
            Some("lines 4-5 of 10 · next: offset=6")
        );
        assert_eq!(excerpt.code(), "four\nfive");
        assert!(parse_read("a.txt is empty").is_none());
        assert!(parse_read("not numbered at all").is_none());
    }

    #[test]
    fn json_tokens_find_keys_strings_numbers_and_keywords() {
        let tokens = json_tokens(r#"  "path": "a.rs", "n": 12, "ok": true"#);
        let find = |text: &str| {
            tokens
                .iter()
                .find(|(value, _)| value == text)
                .map(|(_, kind)| *kind)
        };
        assert_eq!(find("\"path\""), Some(JsonKind::Key));
        assert_eq!(find("\"a.rs\""), Some(JsonKind::String));
        assert_eq!(find("12"), Some(JsonKind::Number));
        assert_eq!(find("true"), Some(JsonKind::Keyword));
    }

    #[test]
    fn file_hits_parse_grep_and_plain_paths() {
        let hits = parse_file_hits(
            "grep",
            "src/lib.rs:12:fn main() {\nsrc/a.rs:3:4:let x = 1;\n--\nFound 2 matches",
        )
        .unwrap();
        assert_eq!(
            hits,
            vec![
                FileHit {
                    path: "src/lib.rs".into(),
                    line: Some(12),
                    text: Some("fn main() {".into())
                },
                FileHit {
                    path: "src/a.rs".into(),
                    line: Some(3),
                    text: Some("let x = 1;".into())
                },
            ]
        );
        let glob = parse_file_hits("glob", "src/lib.rs\nREADME.md\n").unwrap();
        assert_eq!(glob.len(), 2);
        assert_eq!(glob[0].path, "src/lib.rs");
        assert_eq!(glob[0].line, None);
        assert!(parse_file_hits("bash", "anything").is_none());
        assert!(parse_file_hits("grep", "No matches found").is_none());
    }

    #[test]
    fn language_for_names_common_files() {
        assert_eq!(language_for(Path::new("src/lib.rs")), "rust");
        assert_eq!(language_for(Path::new("app.tsx")), "tsx");
        assert_eq!(language_for(Path::new("Dockerfile")), "dockerfile");
        assert_eq!(language_for(Path::new("notes.unknown")), "");
    }

    #[test]
    fn durations_are_formatted_readably() {
        assert_eq!(format_duration(Duration::from_millis(250)), "250ms");
        assert_eq!(format_duration(Duration::from_millis(1250)), "1.2s");
        assert_eq!(format_duration(Duration::from_secs(61)), "1m 1s");
    }

    #[test]
    fn web_fetch_and_search_output_are_parsed() {
        let (title, url, body) =
            parse_web_fetch("Title: Docs\nURL: https://example.com\n\n# Hi\n\ntext");
        assert_eq!(title.as_deref(), Some("Docs"));
        assert_eq!(url.as_deref(), Some("https://example.com"));
        assert_eq!(body, "# Hi\n\ntext");
        let hits = parse_web_search(
            "1. Rust (2024)\nhttps://rust-lang.org\nLanguage\n\n2. News\nhttps://example.org\nItem",
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Rust (2024)");
        assert_eq!(hits[0].url, "https://rust-lang.org");
        assert_eq!(hits[0].summary, "Language");
    }
}
