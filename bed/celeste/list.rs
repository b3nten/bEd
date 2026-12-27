//! The Celeste panel: the sessions in bEd's current folder's workspace, newest
//! first. Choosing a session opens its main thread in a chat panel; right-click
//! renames or deletes one. There is no workspace switcher: the folder bEd has
//! open is the workspace.
use bedtime::ui::{
    BuiltinIcon, Button, Card, ContextMenuExt as _, Control, ListRow, MenuItem, MotionPolicy, Row,
    Space, Spinner, Text, TextField, Theme, Tip as _, Tone, UiContext, ViewUi, draw, egui, theme,
};
use bedtime::workbench::persistence::ReflectPersist;
use bedtime::workbench::{
    ActionHandler, ActionInvocation, ActionResult, BedtimeWorldExt as _, Handler, Panel,
    PanelFactory, PanelFactoryPayload, Placement, Root, ShowPanel,
};
use bevy::prelude::*;
use celeste_client::{SessionInfo, ThreadId};

use crate::celeste::chat::{CelesteChatPanel, open_chat};
use crate::celeste::state::{ChatState, Notice};
use crate::celeste::worker::{CelesteConnection, Request, ServerStatus};

/// The list of sessions in the open folder's Celeste workspace.
#[bedtime::ui::panel]
#[derive(Reflect, Default, Clone, PartialEq, Eq)]
#[reflect(Component, Default)]
#[reflect(Persist)]
#[require(
    CelesteListState,
    ActionHandler<bedtime::workbench::New> = ActionHandler::new(Handler::new(new_chat_action)),
)]
pub struct CelestePanel {
    /// The session chosen in the list, saved with the layout.
    pub selected: Option<u64>,
}

impl ShowPanel for CelestePanel {
    const SHOW: &'static str = "celeste.show";
}

impl Panel for CelestePanel {
    const LABEL: &'static str = "Celeste";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let Some(state) = world
            .get_mut::<CelesteListState>(panel)
            .map(|mut state| std::mem::take(&mut *state))
        else {
            return;
        };
        draw::with_lent(
            ui,
            world,
            context,
            panel,
            state,
            draw_list,
            |world, state| {
                if let Some(mut slot) = world.get_mut::<CelesteListState>(panel) {
                    *slot = state;
                }
            },
        );
    }
}

/// Runtime state of a [`CelestePanel`].
#[derive(Component, Default)]
pub struct CelesteListState {
    pub sessions: Vec<SessionInfo>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub notice: Option<Notice>,
    pub dialog: Option<ListDialog>,
    /// A new chat is being created; the list waits for its thread.
    pub new_chat_pending: bool,
    /// A session whose main thread is being created before it opens.
    pub opening: Option<u64>,
    pub intents: Vec<ListIntent>,
    /// The folder the sessions belong to, so a switch reloads them.
    pub directory: Option<std::path::PathBuf>,
    /// Whether the panel was visible last frame, to refresh when it's shown.
    pub was_visible: bool,
    /// Whether the window was focused last frame, to refresh on refocus.
    pub window_focused: bool,
    /// When sessions were last requested, for the quiet refresh while visible.
    pub last_refresh: Option<std::time::Instant>,
    /// Quick title filter for the session list, shown once there are several.
    pub filter: String,
}

/// A dialog the list panel is showing.
pub enum ListDialog {
    Rename { id: u64, text: String },
}

/// What the list panel asks for, done in the update system.
pub enum ListIntent {
    NewChat,
    Refresh,
    RetryServer,
    OpenSession(SessionInfo),
    Rename { id: u64, title: String },
    Delete { id: u64 },
    Select(Option<u64>),
}

/// `Cmd/Ctrl+N` in the list starts a new chat.
fn new_chat_action(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let panel = invocation.entity.ok_or("No focused Celeste panel")?;
    let mut state = world
        .get_mut::<CelesteListState>(panel)
        .ok_or("Target is not a Celeste panel")?;
    state.intents.push(ListIntent::NewChat);
    Ok(())
}

/// A drag source's constructor: opens `session`'s main thread in a chat panel
/// where it is dropped. Sessions without a main thread are not offered as drag
/// sources; they stay click-only until the server has created one.
pub(crate) fn session_factory(session: SessionInfo) -> PanelFactory {
    PanelFactory::new(CelesteChatPanel::LABEL, move |world, area| {
        let Some(thread) = session.main_thread_id else {
            return Entity::PLACEHOLDER;
        };
        // LiveSessions has one connection per thread. Move an existing tab
        // (including its draft) rather than detaching it by opening a duplicate.
        let existing = world
            .query::<(Entity, &CelesteChatPanel)>()
            .iter(world)
            .find_map(|(entity, chat)| (chat.thread_id == thread.get()).then_some(entity));
        if let Some(panel) = existing {
            return world
                .bedtime_mut()
                .layouts_mut()
                .move_tab(panel, area, usize::MAX)
                .map(|()| panel)
                .unwrap_or(Entity::PLACEHOLDER);
        }
        let session_id = Some(session.id);
        let title = session.title.clone();
        world
            .bedtime_mut()
            .open_panel_at(
                (
                    CelesteChatPanel {
                        thread_id: thread.get(),
                        session_id,
                        title: title.clone(),
                    },
                    ChatState::new(thread, session_id, title),
                ),
                Placement::In(area),
            )
            .unwrap_or(Entity::PLACEHOLDER)
    })
}

fn draw_list(
    ViewUi {
        ui,
        entity: panel,
        view: state,
        context: _,
    }: ViewUi<CelesteListState>,
    panels: Query<&CelestePanel>,
    chats: Query<(&CelesteChatPanel, &ChatState)>,
    connection: Option<Res<CelesteConnection>>,
) {
    let saved = panels.get(panel).cloned().unwrap_or_default();
    let status = connection
        .as_ref()
        .map_or(ServerStatus::Starting, |connection| {
            connection.server.clone()
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            egui::Panel::top(egui::Id::new((panel, "celeste-list-header")))
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 6)))
                .show(ui, |ui| {
                    Row::new().show(ui, |ui| {
                        ui.add(Text::new("Celeste").strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let ready = status == ServerStatus::Ready;
                            let new_chat = ui.add_enabled(
                                ready && !state.new_chat_pending,
                                Button::icon_only(BuiltinIcon::Plus, "New chat").primary(),
                            );
                            (&new_chat).tip("New chat");
                            if new_chat.clicked() {
                                state.intents.push(ListIntent::NewChat);
                            }
                            if state.new_chat_pending {
                                ui.add(Spinner::new());
                            }
                        });
                    });
                });

            if state.notice.is_some() {
                egui::Panel::bottom(egui::Id::new((panel, "celeste-list-footer")))
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 6)))
                    .show(ui, |ui| {
                        if let Some(notice) = &state.notice {
                            let mut dismiss = false;
                            Row::new().gap(Space::Xs).show(ui, |ui| {
                                let tone = match notice {
                                    Notice::Error(_) => Tone::Error,
                                    Notice::Note(_) => Tone::Accent,
                                };
                                ui.add(Text::caption(notice.text()).tone(tone).wrap());
                                let close = ui
                                    .add(Button::icon_only(BuiltinIcon::Close, "Dismiss").ghost());
                                if close.clicked() {
                                    dismiss = true;
                                }
                            });
                            if dismiss {
                                state.notice = None;
                            }
                        }
                    });
            }

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    draw_dialog(ui, panel, state);
                    match &status {
                        ServerStatus::Starting => {
                            ui.add_space(Space::Lg.px(ui));
                            Row::new().show(ui, |ui| {
                                ui.add(Spinner::new());
                                ui.add(Text::new("Starting the Celeste server…").muted());
                            });
                        }
                        ServerStatus::Error(error) => {
                            Card::new().tone(Tone::Warning).fill_width().show(ui, |ui| {
                                ui.add(Text::new("Couldn't reach the Celeste server.").strong());
                                ui.add(Text::caption(error).wrap());
                                ui.add_space(Space::Xs.px(ui));
                                if ui.add(Button::new("Retry")).clicked() {
                                    state.intents.push(ListIntent::RetryServer);
                                }
                            });
                        }
                        ServerStatus::Ready => {
                            if let Some(error) = &state.error {
                                Card::new().tone(Tone::Error).fill_width().show(ui, |ui| {
                                    ui.add(Text::new(error).wrap());
                                    ui.add_space(Space::Xs.px(ui));
                                    if ui.add(Button::new("Retry")).clicked() {
                                        state.intents.push(ListIntent::Refresh);
                                    }
                                });
                                ui.add_space(Space::Sm.px(ui));
                            }
                            if !state.loaded && state.loading {
                                Row::new().show(ui, |ui| {
                                    ui.add(Spinner::new());
                                    ui.add(Text::new("Loading sessions…").muted());
                                });
                            } else if state.sessions.is_empty() && state.filter.is_empty() {
                                ui.add_space(Space::Lg.px(ui));
                                ui.add(Text::new("No sessions yet in this folder.").muted().wrap());
                                ui.add(
                                    Text::caption("Choose New chat to start one.")
                                        .muted()
                                        .wrap(),
                                );
                            } else {
                                if state.sessions.len() >= 5 || !state.filter.is_empty() {
                                    ui.add(
                                        TextField::new(&mut state.filter)
                                            .id(egui::Id::new((panel, "celeste-list-filter")))
                                            .hint("Filter sessions…")
                                            .label("Filter sessions")
                                            .clearable()
                                            .fill_width(),
                                    );
                                    ui.add_space(Space::Sm.px(ui));
                                }
                                let query = state.filter.trim().to_lowercase();
                                let sessions: Vec<SessionInfo> = state
                                    .sessions
                                    .iter()
                                    .filter(|session| {
                                        query.is_empty()
                                            || session.title.to_lowercase().contains(&query)
                                    })
                                    .cloned()
                                    .collect();
                                if sessions.is_empty() {
                                    ui.add(Text::caption("No matching sessions.").muted());
                                } else {
                                    egui::ScrollArea::vertical()
                                        .id_salt((panel, "celeste-sessions"))
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.spacing_mut().item_spacing.y = 1.0;
                                            for session in sessions {
                                                let selected = saved.selected == Some(session.id);
                                                let mut needs_approval = false;
                                                let mut busy = false;
                                                let mut running_workers = 0usize;
                                                for (chat, chat_state) in chats.iter() {
                                                    if chat.session_id == Some(session.id) {
                                                        needs_approval |=
                                                            !chat_state.approvals.is_empty();
                                                        busy |= chat_state.busy();
                                                        running_workers +=
                                                            chat_state.running_subagents;
                                                    }
                                                }
                                                let mut row = ListRow::new(session.title.clone())
                                                    .selected(selected)
                                                    .busy(busy && !needs_approval);
                                                if needs_approval {
                                                    row = row.trailing("approval");
                                                } else if running_workers > 0 {
                                                    row =
                                                        row.trailing(format!("{running_workers}w"));
                                                }
                                                let response = ui
                                                    .add(row)
                                                    .interact(egui::Sense::click_and_drag());
                                                if response.drag_started()
                                                    && session.main_thread_id.is_some()
                                                {
                                                    response.dnd_set_drag_payload(
                                                        PanelFactoryPayload::new(session_factory(
                                                            session.clone(),
                                                        )),
                                                    );
                                                }
                                                if needs_approval {
                                                    paint_approval_dot(ui, response.rect);
                                                }
                                                if response.clicked() {
                                                    state
                                                        .intents
                                                        .push(ListIntent::Select(Some(session.id)));
                                                    state.intents.push(ListIntent::OpenSession(
                                                        session.clone(),
                                                    ));
                                                }
                                                response.context_menu_styled(|ui| {
                                                    if ui.add(MenuItem::new("Open")).clicked() {
                                                        state.intents.push(ListIntent::Select(
                                                            Some(session.id),
                                                        ));
                                                        state.intents.push(
                                                            ListIntent::OpenSession(
                                                                session.clone(),
                                                            ),
                                                        );
                                                    }
                                                    if ui.add(MenuItem::new("Rename…")).clicked()
                                                    {
                                                        state.dialog = Some(ListDialog::Rename {
                                                            id: session.id,
                                                            text: session.title.clone(),
                                                        });
                                                    }
                                                    if ui
                                                        .add(MenuItem::new("Delete").danger())
                                                        .clicked()
                                                    {
                                                        state.intents.push(ListIntent::Delete {
                                                            id: session.id,
                                                        });
                                                    }
                                                });
                                            }
                                        });
                                }
                            }
                        }
                    }
                });
        });
}

/// A small warm pulsing amber dot at a row's leading edge, for a session
/// waiting on approval. It asks for a repaint only while it's drawn, so the
/// pulse runs at about 30fps for as long as a session needs approval.
fn paint_approval_dot(ui: &egui::Ui, rect: egui::Rect) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let surface = Theme::of(ui);
    let palette = &surface.palette;
    let motion = MotionPolicy::of(ui);
    let (pulse, radius_scale) = if motion.enabled {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
        let time = ui.input(|input| input.time) as f32;
        let wave = (time * std::f32::consts::TAU / 1.4).sin() * 0.5 + 0.5;
        (wave, 0.85 + 0.25 * wave)
    } else {
        (1.0, 1.0)
    };
    let ink = if motion.enabled {
        theme::color(palette.warning).gamma_multiply(0.4 + 0.6 * pulse)
    } else {
        theme::color(palette.warning)
    };
    let padding = Control::padding(ui).x;
    let radius = (Control::font(ui) * 0.22).max(2.0) * radius_scale;
    let center = egui::pos2(rect.left() + padding * 0.5, rect.center().y);
    ui.painter().circle_filled(center, radius, ink);
}

/// Do what the list panels' drawing and actions asked for.
pub(crate) fn apply_intents(world: &mut World) {
    let panels: Vec<Entity> = world
        .query_filtered::<Entity, With<CelestePanel>>()
        .iter(world)
        .collect();
    for panel in panels {
        let intents = world
            .get_mut::<CelesteListState>(panel)
            .map(|mut state| std::mem::take(&mut state.intents))
            .unwrap_or_default();
        if intents.is_empty() {
            continue;
        }
        let cwd = world
            .get_resource::<Root>()
            .map(|root| root.0.clone())
            .unwrap_or_default();
        for intent in intents {
            apply_intent(world, panel, &cwd, intent);
        }
    }
}

fn apply_intent(world: &mut World, panel: Entity, cwd: &std::path::Path, intent: ListIntent) {
    match intent {
        ListIntent::Select(id) => {
            if let Some(mut saved) = world.get_mut::<CelestePanel>(panel) {
                saved.selected = id;
            }
        }
        ListIntent::NewChat => {
            let sent = world
                .resource::<CelesteConnection>()
                .send(Request::NewChat {
                    workspace_dir: cwd.to_path_buf(),
                });
            if let Some(mut state) = world.get_mut::<CelesteListState>(panel) {
                match sent {
                    Ok(()) => {
                        state.new_chat_pending = true;
                        state.notice = None;
                    }
                    Err(error) => state.notice = Some(Notice::Error(error)),
                }
            }
        }
        ListIntent::Refresh => {
            if world.resource::<CelesteConnection>().server != ServerStatus::Ready {
                return;
            }
            let sent = world
                .resource::<CelesteConnection>()
                .send(Request::ListSessions {
                    workspace_dir: cwd.to_path_buf(),
                });
            if let Some(mut state) = world.get_mut::<CelesteListState>(panel) {
                match sent {
                    Ok(()) => {
                        state.loading = true;
                        state.error = None;
                        state.directory = Some(cwd.to_path_buf());
                        state.last_refresh = Some(std::time::Instant::now());
                    }
                    Err(error) => state.error = Some(error),
                }
            }
        }
        ListIntent::RetryServer => {
            world.resource_mut::<CelesteConnection>().retry_server();
            if let Some(mut state) = world.get_mut::<CelesteListState>(panel) {
                state.loaded = false;
                state.loading = false;
                state.error = None;
                state.directory = None;
                state.last_refresh = None;
            }
        }
        ListIntent::OpenSession(session) => {
            if let Some(main) = session.main_thread_id {
                let result = open_chat(
                    world,
                    main,
                    Some(session.id),
                    session.title.clone(),
                    Placement::From(panel),
                );
                world
                    .bedtime_mut()
                    .notify_failure("Couldn't open the chat", result);
            } else {
                let sent = world
                    .resource::<CelesteConnection>()
                    .send(Request::StartThread {
                        session_id: session.id,
                        options: None,
                    });
                if let Some(mut state) = world.get_mut::<CelesteListState>(panel) {
                    match sent {
                        Ok(()) => {
                            state.opening = Some(session.id);
                            state.notice = None;
                        }
                        Err(error) => state.notice = Some(Notice::Error(error)),
                    }
                }
            }
        }
        ListIntent::Rename { id, title } => {
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::RenameSession {
                    session_id: id,
                    title,
                });
        }
        ListIntent::Delete { id } => {
            // Close our sockets first: the server refuses to delete a session
            // with a thread still open, and retries briefly while they detach.
            let chats: Vec<(Entity, ThreadId)> = world
                .query::<(Entity, &CelesteChatPanel, &ChatState)>()
                .iter(world)
                .filter(|(_, panel, _)| panel.session_id == Some(id))
                .map(|(entity, _, state)| (entity, state.thread_id))
                .collect();
            for (chat, thread) in chats {
                let _ = world
                    .resource::<CelesteConnection>()
                    .send(Request::Detach { thread_id: thread });
                if let Some(mut state) = world.get_mut::<ChatState>(chat) {
                    state.deleting = true;
                    state.attached = false;
                    state.attaching = false;
                    state.token = state.token.wrapping_add(1);
                }
            }
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::DeleteSession { session_id: id });
        }
    }
}

fn draw_dialog(ui: &mut egui::Ui, panel: Entity, state: &mut CelesteListState) {
    let Some(dialog) = state.dialog.as_mut() else {
        return;
    };
    let mut action: Option<ListIntent> = None;
    let mut close = ui.input(|input| input.key_pressed(egui::Key::Escape));
    match dialog {
        ListDialog::Rename { id, text } => {
            Card::new().fill_width().show(ui, |ui| {
                ui.add(Text::new("Rename session").strong());
                ui.add_space(Space::Xs.px(ui));
                let field = ui.add(
                    TextField::new(text)
                        .id(egui::Id::new((panel, "celeste-list-rename")))
                        .hint("Session title")
                        .label("Session title")
                        .fill_width(),
                );
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(Space::Sm.px(ui));
                let mut rename = enter;
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(Button::new("Rename").primary()).clicked() {
                            rename = true;
                        }
                        if ui.add(Button::new("Cancel").ghost()).clicked() {
                            close = true;
                        }
                    });
                });
                if rename {
                    let title = text.trim().to_owned();
                    if title.is_empty() || title.contains(char::is_control) {
                        state.notice =
                            Some(Notice::Error("Enter a non-empty, single-line title".into()));
                        close = false;
                    } else {
                        action = Some(ListIntent::Rename { id: *id, title });
                    }
                }
            });
        }
    }
    ui.add_space(Space::Sm.px(ui));
    if let Some(action) = action {
        state.intents.push(action);
        state.dialog = None;
    } else if close {
        state.dialog = None;
    }
}
