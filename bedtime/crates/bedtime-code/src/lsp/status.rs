//! Language servers in the status bar: each server in the global status
//! (whether it's running, and the errors and warnings it reports for open
//! files), the focused editor's file's errors and warnings among its
//! status, and what servers are working on, reported as status activity.
use super::{DocumentServer, LanguageServer, ServerStatus};
use crate::editor::EditorPanel;
use bedtime_ui::BuiltinIcon;
use bedtime_workbench::status::{GlobalStatus, PanelStatus, StatusActivity, Tone};
use bevy::prelude::*;
use std::time::Duration;

/// A global status item (`app.add_global_status`): an icon, coloured by the
/// worst a server reports, with each server on hover: whether it's running,
/// and the errors and warnings it reports for the files open.
pub fn global_item(world: &World, status: &mut GlobalStatus) {
    let mut servers: Vec<(Entity, &LanguageServer)> = world
        .try_query::<(Entity, &LanguageServer)>()
        .map(|mut query| query.iter(world).collect())
        .unwrap_or_default();
    if servers.is_empty() {
        return;
    }
    servers.sort_by(|a, b| a.1.name().cmp(b.1.name()));
    // Errors and warnings per server, over its open documents.
    let mut counts = std::collections::HashMap::<Entity, [usize; 2]>::new();
    if let Some(mut documents) = world.try_query::<&DocumentServer>() {
        for connection in documents.iter(world) {
            if let Some(report) = &connection.diagnostics {
                let [errors, warnings, ..] = report.counts();
                let count = counts.entry(connection.server).or_default();
                count[0] += errors;
                count[1] += warnings;
            }
        }
    }
    let item = status.item(BuiltinIcon::Diagnostics);
    item.heading("Language servers");
    for (entity, server) in servers {
        let [errors, warnings] = counts.get(&entity).copied().unwrap_or_default();
        let problems = problems(errors, warnings);
        let name = server.name();
        match server.status() {
            ServerStatus::Starting => {
                item.row(name, "starting").tone(Tone::Weak);
                item.refresh_after(Duration::from_millis(250));
            }
            ServerStatus::Ready => {
                let (value, tone) = match problems {
                    Some((text, tone)) => (format!("ready, {text} in open files"), tone),
                    None => ("ready".to_owned(), Tone::Normal),
                };
                item.row(name, value).tone(tone);
            }
            ServerStatus::Failed(error) => {
                item.row(name, format!("failed: {error}")).tone(Tone::Error);
            }
            ServerStatus::Stopped => {
                item.row(name, "stopped").tone(Tone::Weak);
            }
        }
    }
}

/// A panel status item for editors (`add_panel_status::<EditorPanel>`): the
/// errors and warnings its server reports for the file, and a problem with
/// the file's connection.
pub fn file_item(world: &World, panel: Entity, status: &mut PanelStatus) {
    if world.get::<EditorPanel>(panel).is_none() {
        return;
    }
    let Some(connection) = world
        .get::<bedtime_workbench::DocumentReference>(panel)
        .and_then(|reference| world.get::<DocumentServer>(reference.document().entity()))
    else {
        return;
    };
    if let Some(report) = &connection.diagnostics {
        let [errors, warnings, ..] = report.counts();
        if errors > 0 {
            let item = status.item(BuiltinIcon::CircleAlert);
            item.count(errors);
            item.tone(Tone::Error);
            item.tooltip(count_text(errors, "error"));
        }
        if warnings > 0 {
            let item = status.item(BuiltinIcon::Diagnostics);
            item.count(warnings);
            item.tone(Tone::Warning);
            item.tooltip(count_text(warnings, "warning"));
        }
    }
    if let Some(error) = &connection.error {
        let server = world
            .get::<LanguageServer>(connection.server)
            .map_or("language server", |server| server.name());
        let item = status.item(BuiltinIcon::CircleAlert);
        item.text(format!("{server} error"));
        item.tone(Tone::Error);
        item.tooltip(error.clone());
    }
}

/// "1 error", "2 errors".
fn count_text(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

/// "2 errors, 1 warning", in the error colour if there are errors; nothing
/// for none.
fn problems(errors: usize, warnings: usize) -> Option<(String, Tone)> {
    let mut counts = Vec::new();
    if errors > 0 {
        counts.push(count_text(errors, "error"));
    }
    if warnings > 0 {
        counts.push(count_text(warnings, "warning"));
    }
    if counts.is_empty() {
        return None;
    }
    let tone = if errors > 0 {
        Tone::Error
    } else {
        Tone::Warning
    };
    Some((counts.join(", "), tone))
}

/// What each server is working on, as status activity: "starting" while it
/// starts, its first progress report, or "loading" while it loads the
/// project (it answers nothing then). Nothing for a server that's idle.
pub(super) fn report_activity(
    servers: Query<&LanguageServer>,
    activity: Option<ResMut<StatusActivity>>,
    mut reported: Local<Vec<String>>,
) {
    let Some(mut activity) = activity else {
        return;
    };
    let mut now = Vec::new();
    for server in &servers {
        let doing = match server.status() {
            ServerStatus::Starting => Some("starting".to_owned()),
            ServerStatus::Ready => {
                let state = server.activity();
                match state.progress.first() {
                    Some(work) => Some(work.label()),
                    None if state
                        .project_status
                        .as_ref()
                        .is_some_and(|status| !status.quiescent) =>
                    {
                        Some("loading".to_owned())
                    }
                    None => None,
                }
            }
            _ => None,
        };
        if let Some(doing) = doing {
            now.push(server.name().to_owned());
            activity.set(server.name(), Some(doing));
        }
    }
    for gone in reported.iter().filter(|name| !now.contains(name)) {
        activity.set(gone.clone(), None);
    }
    *reported = now;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problems_count_errors_and_warnings() {
        assert_eq!(problems(0, 0), None);
        assert_eq!(problems(0, 1), Some(("1 warning".into(), Tone::Warning)));
        assert_eq!(
            problems(2, 3),
            Some(("2 errors, 3 warnings".into(), Tone::Error))
        );
    }
}
