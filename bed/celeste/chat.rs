//! The chat panel: one Celeste thread, shown. Its saved fields name the
//! thread; everything live (transcript, composer, dialogs) is [`ChatState`].
//! Drawing lends that state to a read-only system and queues [`ChatIntent`]s,
//! applied in the update system.
use std::path::{Path, PathBuf};

use crate::celeste::attachments::{self, PendingAttachment};
use crate::celeste::list::CelestePanel;
use crate::celeste::models::{
    self, ModelPicker, PickerOutcome, PickerView, reasoning_label, short_name,
};
use crate::celeste::state::{
    ChatDialog, ChatIntent, ChatState, CompactionRow, Entry, Notice, ReasoningRow, StatusRow,
    StatusState, ToolRow, WorkerReport, hidden_tool, one_line, tool_action,
};
use crate::celeste::worker::{CelesteConnection, LiveCommand, Request, ServerStatus};
use bedtime::ui::{
    BuiltinIcon, Button, Card, Column, Control, Floating, ListRow, MenuItem, Row, Space, Spinner,
    Submenu, Text, TextArea, TextField, Tip as _, Tone, UiContext, UiFrame, ViewUi, draw, egui,
    markdown::{MarkdownStyle, MarkdownView},
    theme,
};
use bedtime::workbench::persistence::ReflectPersist;
use bedtime::workbench::{
    Action, ActionHandler, ActionInvocation, ActionResult, BedtimeWorldExt as _, Clipboard,
    Handler, Notification, Panel, PathOptions, Placement, Root,
};
use bevy::prelude::*;
use celeste_client::{Approval, CancelScope, ThreadId};
use celeste_core::Reasoning;

/// One chat thread, in a panel of its own.
///
/// Saved with the layout by the thread it shows; the thread and what's being
/// typed are runtime state, and a restored panel reattaches.
#[bedtime::ui::panel]
#[derive(Reflect, Default, Clone, PartialEq, Eq)]
#[reflect(Component, Default)]
#[reflect(Persist)]
#[require(
    ChatState,
    ActionHandler<bedtime::workbench::New> = ActionHandler::new(Handler::new(new_chat_action)),
    ActionHandler<StopTurn> = ActionHandler::new(Handler::new(stop_action)),
    ActionHandler<Reconnect> = ActionHandler::new(Handler::new(reconnect_action)),
    ActionHandler<ToggleAutoApprove> = ActionHandler::new(Handler::new(toggle_approval_action)),
)]
pub struct CelesteChatPanel {
    /// The Celeste thread (`ThreadId`) this panel shows.
    pub thread_id: u64,
    /// The session the thread belongs to, for the thread picker and deletion.
    pub session_id: Option<u64>,
    /// The thread's title, to show until the server gives it again.
    pub title: String,
}

/// Stop the focused chat's running turn (or compaction).
pub struct StopTurn;
impl Action for StopTurn {
    const KEY: &'static str = "celeste.stop";
    const LABEL: &'static str = "Stop Turn";
}

/// Reattach the focused chat to its thread.
pub struct Reconnect;
impl Action for Reconnect {
    const KEY: &'static str = "celeste.reconnect";
    const LABEL: &'static str = "Reconnect Chat";
}

/// Switch the focused chat's session between asking before tools run and
/// approving them automatically.
pub struct ToggleAutoApprove;
impl Action for ToggleAutoApprove {
    const KEY: &'static str = "celeste.toggle_auto_approve";
    const LABEL: &'static str = "Toggle Auto-approve Tools";
}

fn push_intent(
    world: &mut World,
    invocation: ActionInvocation,
    intent: ChatIntent,
) -> ActionResult {
    let panel = invocation.entity.ok_or("No focused chat panel")?;
    let mut state = world
        .get_mut::<ChatState>(panel)
        .ok_or("Target is not a Celeste chat panel")?;
    state.intents.push(intent);
    Ok(())
}

fn new_chat_action(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    push_intent(world, invocation, ChatIntent::NewChat)
}

fn stop_action(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    push_intent(world, invocation, ChatIntent::Stop)
}

fn reconnect_action(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    push_intent(world, invocation, ChatIntent::Reconnect)
}

fn toggle_approval_action(world: &mut World, invocation: ActionInvocation) -> ActionResult {
    let panel = invocation.entity.ok_or("No focused chat panel")?;
    let enabled = !world
        .get::<ChatState>(panel)
        .is_some_and(ChatState::auto_approve);
    push_intent(world, invocation, ChatIntent::SetAutoApprove(enabled))
}

impl Panel for CelesteChatPanel {
    const LABEL: &'static str = "Chat";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let Some(state) = world
            .get_mut::<ChatState>(panel)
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
            draw_chat,
            |world, state| {
                if let Some(mut slot) = world.get_mut::<ChatState>(panel) {
                    *slot = state;
                }
            },
        );
    }
}

/// The pure drawing system for [`CelesteChatPanel`].
fn draw_chat(
    ViewUi {
        ui,
        entity: panel,
        view: state,
        context,
    }: ViewUi<ChatState>,
    panels: Query<&CelesteChatPanel>,
    connection: Option<Res<CelesteConnection>>,
    root: Option<Res<Root>>,
) {
    let Ok(saved) = panels.get(panel) else {
        return;
    };
    let cwd = root.map(|root| root.0.clone()).unwrap_or_default();
    let server = connection
        .as_ref()
        .map_or(ServerStatus::Starting, |connection| {
            connection.server.clone()
        });
    let catalog = connection
        .as_ref()
        .and_then(|connection| connection.catalog.as_ref());
    let catalog_version = connection
        .as_ref()
        .map_or(0, |connection| connection.catalog_version);

    // Files dropped on the panel are attached (images).
    let panel_rect = ui.available_rect_before_wrap();
    let pointer_in_panel = ui.ctx().input(|input| {
        input
            .pointer
            .hover_pos()
            .is_some_and(|pos| panel_rect.contains(pos))
    });
    if pointer_in_panel {
        let dropped: Vec<PathBuf> = ui.ctx().input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter(|file| !file.path().as_os_str().is_empty())
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            state.intents.push(ChatIntent::AttachPaths(dropped));
        }
    }

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            egui::Panel::bottom(egui::Id::new((panel, "celeste-chat-composer")))
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    draw_composer(ui, panel, state, pointer_in_panel, &server);
                });

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    draw_transcript(ui, &context, panel, state, &server, &cwd);
                });
        });

    {
        let mut frame = context.frame(ui);
        draw_bar(&mut frame, panel, state, saved, catalog, panel_rect);
    }

    draw_approval(ui, panel, state);
    draw_workers(ui, panel, state);
    draw_compact(ui, panel, state);
    draw_dialog(ui, panel, state);
    draw_picker(ui, &context, panel, state, catalog, catalog_version);
}

/// The floating bar over the chat: the thread menu, model and worker icons,
/// the auto-approve toggle, worker activity, context usage and the chat menu.
fn draw_bar(
    frame: &mut UiFrame<'_>,
    panel: Entity,
    state: &mut ChatState,
    saved: &CelesteChatPanel,
    catalog: Option<&crate::celeste::worker::Catalog>,
    rect: egui::Rect,
) {
    let title = if state.title.trim().is_empty() {
        if saved.title.trim().is_empty() {
            "Chat".to_owned()
        } else {
            saved.title.clone()
        }
    } else {
        state.title.clone()
    };
    Floating::new(
        egui::Id::new((panel, "celeste-bar")),
        rect,
        egui::Align2::RIGHT_TOP,
    )
    .show(frame, |f| {
        f.ui.spacing_mut().item_spacing.x = 8.0;

        // Model: an icon opening the models, each opening its reasoning levels.
        let current_model =
            (!state.options.provider.is_empty()).then(|| state.options.main_model());
        let model_tip = match &current_model {
            Some(config) => format!(
                "Model: {} {} · {}",
                config.provider,
                short_name(&config.model),
                reasoning_label(config.reasoning)
            ),
            None => "Model: not set".to_owned(),
        };
        let model_button =
            f.ui.add(Button::icon_only(BuiltinIcon::Bot, "Model").ghost());
        (&model_button).tip(model_tip);
        egui::Popup::menu(&model_button)
            .style(theme::menu_style)
            .gap(Space::Xs.px(f.ui))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .show(|ui| {
                draw_model_menu(
                    ui,
                    false,
                    current_model.as_ref(),
                    catalog,
                    &mut state.intents,
                );
            });

        // Worker: the same, with None to turn delegation off.
        let current_worker = state.options.worker.clone();
        let worker_tip = match &current_worker {
            Some(config) => format!(
                "Worker: {} {} · {}",
                config.provider,
                short_name(&config.model),
                reasoning_label(config.reasoning)
            ),
            None => "Worker: off".to_owned(),
        };
        let worker_button = f.ui.add(
            Button::icon_only(BuiltinIcon::Wrench, "Worker")
                .ghost()
                .selected(current_worker.is_some()),
        );
        (&worker_button).tip(worker_tip);
        egui::Popup::menu(&worker_button)
            .style(theme::menu_style)
            .gap(Space::Xs.px(f.ui))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .show(|ui| {
                draw_model_menu(
                    ui,
                    true,
                    current_worker.as_ref(),
                    catalog,
                    &mut state.intents,
                );
            });

        // Workers, while there are any.
        if state.running_subagents > 0 || !state.instances.is_empty() {
            let text = if state.running_subagents > 0 {
                let count = state.running_subagents;
                if state.waiting_for_subagents {
                    format!("waiting {count}")
                } else {
                    format!("{count} workers")
                }
            } else {
                format!("{} idle", state.instances.len())
            };
            let workers = f.ui.add(Button::new(text).ghost());
            (&workers).tip("View workers");
            if workers.clicked() {
                state.workers_open = true;
            }
        }

        let usage = state.context_label();
        if !usage.is_empty() && rect.width() >= 200.0 {
            f.floating_label(usage);
        }

        // The chat menu: threads, auto-approve, compaction, status, workers,
        // reconnect and deletion.
        let more = f.floating_button(BuiltinIcon::Sliders, "More");
        egui::Popup::menu(&more)
            .style(theme::menu_style)
            .gap(Space::Xs.px(f.ui))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .show(|ui| {
                Submenu::new("Threads").show(ui, |ui| {
                    draw_thread_menu(ui, state, &title);
                });
                let auto = state.auto_approve();
                let auto_item = ui.add_enabled(
                    state.session.is_some(),
                    MenuItem::new("Auto-approve").checked(auto),
                );
                (&auto_item).tip(if auto {
                    "Auto-approve tools: on"
                } else {
                    "Auto-approve tools: off"
                });
                if auto_item.clicked() {
                    state.intents.push(ChatIntent::SetAutoApprove(!auto));
                }
                ui.separator();
                if ui.add(MenuItem::new("Compact…")).clicked() {
                    state.compact_text.clear();
                    state.compact_open = true;
                }
                if ui.add(MenuItem::new("Status")).clicked() {
                    state.intents.push(ChatIntent::RequestStatus);
                }
                if ui.add(MenuItem::new("Workers")).clicked() {
                    state.workers_open = true;
                }
                if ui.add(MenuItem::new("Reconnect")).clicked() {
                    state.intents.push(ChatIntent::Reconnect);
                }
                ui.separator();
                if ui.add(MenuItem::new("Delete thread…").danger()).clicked() {
                    state.dialog = Some(ChatDialog::DeleteThread);
                }
            });
    });
}

fn draw_thread_menu(ui: &mut egui::Ui, state: &mut ChatState, title: &str) {
    let current = state.thread_id;
    let main = state.main_thread();
    let threads = state.threads.clone();
    let mut close = false;
    for thread in &threads {
        let mut label = thread.title.clone();
        if Some(thread.id) == main {
            label.push_str(" · main");
        }
        if thread.parent_thread_id.is_some() {
            label.push_str(" · fork");
        }
        if ui
            .add(
                MenuItem::new(label)
                    .shortcut(format!("#{}", thread.id))
                    .checked(thread.id == current),
            )
            .clicked()
            && thread.id != current
        {
            state.intents.push(ChatIntent::OpenThread(thread.id));
            close = true;
        }
    }
    if !threads.is_empty() {
        ui.separator();
    }
    if ui.add(MenuItem::new("New thread")).clicked() {
        state.intents.push(ChatIntent::NewThread);
        close = true;
    }
    if ui.add(MenuItem::new("Fork thread")).clicked() {
        state.intents.push(ChatIntent::Fork);
        close = true;
    }
    if ui.add(MenuItem::new("Rename…")).clicked() {
        state.dialog = Some(ChatDialog::Rename {
            text: title.to_owned(),
        });
        close = true;
    }
    if Some(current) != main && ui.add(MenuItem::new("Make main thread")).clicked() {
        state.intents.push(ChatIntent::PromoteThread);
        close = true;
    }
    if ui.add(MenuItem::new("Refresh threads")).clicked() {
        state.intents.push(ChatIntent::RefreshThreads);
        close = true;
    }
    ui.separator();
    if ui.add(MenuItem::new("Sessions")).clicked() {
        state.intents.push(ChatIntent::OpenSessions);
        close = true;
    }
    if close {
        egui::Popup::close_all(ui.ctx());
    }
}

/// Models (or worker models) as submenus of their reasoning levels.
fn draw_model_menu(
    ui: &mut egui::Ui,
    worker: bool,
    current: Option<&celeste_client::ModelConfig>,
    catalog: Option<&crate::celeste::worker::Catalog>,
    intents: &mut Vec<ChatIntent>,
) {
    ui.set_min_width(240.0);
    if worker {
        if ui
            .add(MenuItem::new("None").checked(current.is_none()))
            .clicked()
        {
            intents.push(ChatIntent::SetWorker(None));
        }
        ui.separator();
    }
    let Some(catalog) = catalog else {
        ui.add(Text::caption("Loading models…").muted());
        return;
    };
    let entries = models::entries(
        worker,
        current,
        &catalog.providers,
        &catalog.preferences.favourites,
    );
    if entries.is_empty() {
        ui.add(Text::caption("No models configured.").muted());
        ui.add(
            Text::caption("Add a provider in a terminal with `celeste provider add <id>`.").muted(),
        );
    } else {
        egui::ScrollArea::vertical()
            .id_salt(if worker {
                "celeste-worker-models"
            } else {
                "celeste-model-menu"
            })
            .max_height(340.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for entry in entries {
                    let mut label = String::new();
                    if entry.favourite {
                        label.push_str("★ ");
                    }
                    label.push_str(short_name(&entry.config.model));
                    label.push_str(" · ");
                    label.push_str(&entry.config.provider);
                    if entry.current {
                        label.push_str(" · current");
                    }
                    let levels = entry.levels;
                    let config = entry.config;
                    let is_current = entry.current;
                    Submenu::new(label).show(ui, |ui| {
                        for level in levels {
                            let chosen = is_current && config.reasoning == level;
                            let text = match level {
                                None => "Default".to_owned(),
                                Some(Reasoning::Budget(tokens)) => format!("{tokens} tokens"),
                                Some(other) => other.to_string(),
                            };
                            if ui.add(MenuItem::new(text).checked(chosen)).clicked() {
                                let mut chosen = config.clone();
                                chosen.reasoning = level;
                                if worker {
                                    intents.push(ChatIntent::SetWorker(Some(chosen)));
                                } else {
                                    intents.push(ChatIntent::ApplyModel(chosen));
                                }
                                egui::Popup::close_all(ui.ctx());
                            }
                        }
                    });
                }
            });
    }
    ui.separator();
    if ui.add(MenuItem::new("Search models…")).clicked() {
        intents.push(if worker {
            ChatIntent::OpenWorkerPicker
        } else {
            ChatIntent::OpenModelPicker
        });
    }
}

fn draw_composer(
    ui: &mut egui::Ui,
    panel: Entity,
    state: &mut ChatState,
    pointer_in_panel: bool,
    _server: &ServerStatus,
) {
    if let Some(notice) = &state.notice {
        let mut dismiss = false;
        Row::new().gap(Space::Xs).show(ui, |ui| {
            let tone = match notice {
                Notice::Error(_) => Tone::Error,
                Notice::Note(_) => Tone::Accent,
            };
            ui.add(Text::caption(notice.text()).tone(tone).wrap());
            let close = ui.add(Button::icon_only(BuiltinIcon::Close, "Dismiss").ghost());
            if close.clicked() {
                dismiss = true;
            }
        });
        if dismiss {
            state.notice = None;
        }
        ui.add_space(Space::Xs.px(ui));
    }

    if !state.pending.is_empty() {
        let pending_items = state.pending.clone();
        Column::new().gap(Space::Xs).show(ui, |ui| {
            for pending in &pending_items {
                Card::new().small().fill_width().show(ui, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let remove = ui.add(
                            Button::icon_only(BuiltinIcon::Close, "Drop pending message").ghost(),
                        );
                        (&remove).tip("Drop this message");
                        if remove.clicked() {
                            state.intents.push(ChatIntent::DropQueued(pending.id));
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let kind = match pending.kind {
                                celeste_client::PendingKind::Say => "Queued",
                                celeste_client::PendingKind::Interject => "Steer",
                            };
                            ui.add(Text::caption(kind).tone(Tone::Accent));
                            ui.add(
                                Text::caption(one_line(&pending.text).unwrap_or_default())
                                    .muted()
                                    .truncate(),
                            );
                        });
                    });
                });
            }
        });
        ui.add_space(Space::Xs.px(ui));
    }

    if !state.attachments.is_empty() {
        let mut remove = None;
        Row::new().wrap().gap(Space::Sm).show(ui, |ui| {
            for (index, attachment) in state.attachments.iter().enumerate() {
                Card::new().small().show(ui, |ui| {
                    Row::new().gap(Space::Xs).show(ui, |ui| {
                        let label = attachment.label();
                        ui.add(Button::new(&label).icon(BuiltinIcon::ViewerImage).ghost());
                        let close = ui.add(
                            Button::icon_only(BuiltinIcon::Close, "Remove attachment").ghost(),
                        );
                        if close.clicked() {
                            remove = Some(index);
                        }
                    });
                });
            }
        });
        if let Some(index) = remove {
            state.attachments.remove(index);
        }
        ui.add_space(Space::Xs.px(ui));
    }

    if let Some(error) = &state.attachment_error {
        let mut dismiss = false;
        Row::new().gap(Space::Xs).show(ui, |ui| {
            ui.add(Text::caption(error).tone(Tone::Warning).wrap());
            let close = ui.add(Button::icon_only(BuiltinIcon::Close, "Dismiss").ghost());
            if close.clicked() {
                dismiss = true;
            }
        });
        if dismiss {
            state.attachment_error = None;
        }
        ui.add_space(Space::Xs.px(ui));
    }

    let modal_open = !state.approvals.is_empty()
        || state.picker.is_some()
        || state.workers_open
        || state.compact_open
        || state.dialog.is_some();
    let input_id = egui::Id::new((panel, "celeste-prompt-input"));
    let has_focus = ui.memory(|memory| memory.has_focus(input_id));
    let paste_image = ui.input(|input| {
        let has_text_paste = input
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::Paste(_)));
        let paste_key = input.modifiers.command && input.key_pressed(egui::Key::V);
        paste_key
            && !has_text_paste
            && (has_focus || (pointer_in_panel && !ui.ctx().egui_wants_keyboard_input()))
    });
    if paste_image && !modal_open {
        state.intents.push(ChatIntent::PasteClipboardImage);
    }

    let (enter, cmd_enter) = if has_focus && !modal_open {
        ui.input_mut(|input| {
            if input.modifiers.shift {
                return (false, false);
            }
            let cmd = input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter);
            let plain = cmd || input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            (plain, cmd)
        })
    } else {
        (false, false)
    };

    let hint = if state.compacting {
        "Queue a message for after compaction… (Enter to queue)"
    } else if state.running {
        "Steer the running turn… (Enter steers, Cmd/Ctrl+Enter queues, Shift+Enter for a newline)"
    } else {
        "Message Celeste… (Enter sends, Shift+Enter for a newline, Cmd/Ctrl+V pastes an image)"
    };

    let has_payload = !state.input.trim().is_empty() || !state.attachments.is_empty();
    let can_send = has_payload && state.attached;
    let (primary_label, primary_steer) = if state.compacting {
        ("Queue", false)
    } else if state.running {
        ("Steer", true)
    } else {
        ("Send", false)
    };
    if enter && has_payload {
        let steer = state.running && !state.compacting && !cmd_enter;
        state.intents.push(ChatIntent::Submit { steer });
    }

    // On wide panels the primary button sits beside the input, bottom-aligned;
    // on narrow ones it stays in the row below. Either way it is always there,
    // disabled when there is nothing to send, so typing never shifts the UI.
    let wide = ui.available_width() >= 440.0;
    let primary_button = Button::new(primary_label).primary();
    let button_size = egui::vec2(primary_button.width_in(ui), Control::height(ui));
    let gap = 8.0;
    let mut primary_clicked = false;
    if wide {
        let input_width = (ui.available_width() - button_size.x - gap).max(120.0);
        ui.horizontal_top(|ui| {
            let input = ui.add(
                TextArea::new(&mut state.input)
                    .id(input_id)
                    .hint(hint)
                    .label("Prompt")
                    .rows(3)
                    .width(input_width),
            );
            let rect = egui::Rect::from_min_size(
                egui::pos2(
                    input.rect.right() + gap,
                    input.rect.bottom() - button_size.y,
                ),
                button_size,
            );
            let _ = ui.allocate_rect(rect, egui::Sense::hover());
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("celeste-send", panel))
                    .max_rect(rect)
                    .layout(egui::Layout::centered_and_justified(
                        egui::Direction::LeftToRight,
                    )),
            );
            let button = child.add_enabled(
                can_send,
                Button::new(primary_label).primary().width(button_size.x),
            );
            if primary_steer {
                (&button).tip("Guide the running turn (or press Enter)");
            }
            if button.clicked() {
                primary_clicked = true;
            }
        });
    } else {
        ui.add(
            TextArea::new(&mut state.input)
                .id(input_id)
                .hint(hint)
                .label("Prompt")
                .rows(3)
                .fill_width(),
        );
    }

    let show_row = state.busy()
        || !wide
        || (state.retryable && state.pending.is_empty())
        || (!state.attached && state.attach_error.is_some());
    if show_row {
        ui.add_space(Space::Xs.px(ui));
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if state.busy() {
                    if ui.add(Button::new("Stop").danger()).clicked() {
                        state.intents.push(ChatIntent::Stop);
                    }
                    if state.running && !state.compacting {
                        let queue = ui.add_enabled(can_send, Button::new("Queue"));
                        (&queue).tip("Queue this message for the next turn");
                        if queue.clicked() {
                            state.intents.push(ChatIntent::Submit { steer: false });
                        }
                    }
                    if !wide {
                        let primary =
                            ui.add_enabled(can_send, Button::new(primary_label).primary());
                        if primary_steer {
                            (&primary).tip("Guide the running turn (or press Enter)");
                        }
                        if primary.clicked() {
                            primary_clicked = true;
                        }
                    }
                    ui.add(Spinner::new());
                } else if !wide {
                    let send = ui.add_enabled(can_send, Button::new(primary_label).primary());
                    if send.clicked() {
                        primary_clicked = true;
                    }
                }

                ui.with_layout(
                    egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        if state.retryable && !state.busy() && state.pending.is_empty() {
                            let retry = ui.add(Button::new("Retry"));
                            (&retry).tip("Resume the last interrupted turn");
                            if retry.clicked() {
                                state.intents.push(ChatIntent::Retry);
                            }
                        }
                        if !state.attached {
                            if let Some(error) = &state.attach_error {
                                ui.add(Text::caption(error).tone(Tone::Warning).truncate());
                            }
                        }
                    },
                );
            });
        });
    }
    if primary_clicked {
        state.intents.push(ChatIntent::Submit {
            steer: primary_steer,
        });
    }
}

fn draw_transcript(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    state: &mut ChatState,
    server: &ServerStatus,
    cwd: &Path,
) {
    if let ServerStatus::Error(error) = server {
        Card::new().tone(Tone::Warning).fill_width().show(ui, |ui| {
            ui.add(Text::new("Couldn't reach the Celeste server.").strong());
            ui.add(Text::caption(error).wrap());
            ui.add_space(Space::Xs.px(ui));
            if ui.add(Button::new("Retry")).clicked() {
                state.intents.push(ChatIntent::RetryServer);
            }
        });
        ui.add_space(Space::Sm.px(ui));
    }
    if let Some(error) = &state.attach_error {
        Card::new().tone(Tone::Warning).fill_width().show(ui, |ui| {
            ui.add(Text::new("This chat is offline.").strong());
            ui.add(Text::caption(error).wrap());
            ui.add_space(Space::Xs.px(ui));
            if ui.add(Button::new("Reconnect")).clicked() {
                state.intents.push(ChatIntent::Reconnect);
            }
        });
        ui.add_space(Space::Sm.px(ui));
    }
    if !state.attached && matches!(server, ServerStatus::Ready) && state.attach_error.is_none() {
        Row::new().show(ui, |ui| {
            ui.add(Spinner::new());
            ui.add(Text::new("Connecting to chat…").muted());
        });
        return;
    }
    if matches!(server, ServerStatus::Starting) && !state.attached {
        Row::new().show(ui, |ui| {
            ui.add(Spinner::new());
            ui.add(Text::new("Starting the Celeste server…").muted());
        });
        return;
    }

    let scroll_to_bottom = std::mem::take(&mut state.scroll_to_bottom);
    let mut intents = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt((panel, "celeste-transcript"))
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width().max(1.0));
            ui.spacing_mut().item_spacing.y = 2.0;
            // Clear the floating bar when the transcript is at the top.
            ui.add_space(36.0);
            if state.transcript.is_empty()
                && !state.running
                && state.attach_error.is_none()
                && matches!(server, ServerStatus::Ready)
            {
                ui.add_space(Space::Lg.px(ui));
                ui.add(
                    Text::new("Start a conversation with Celeste.")
                        .muted()
                        .wrap(),
                );
            }

            let count = state.transcript.entries.len();
            for index in 0..count {
                let entry = &mut state.transcript.entries[index];
                draw_entry(ui, context, index, entry, cwd, &mut intents);
                // Messages and status reports breathe a little; rows stay tight.
                match entry {
                    Entry::User { .. } | Entry::Assistant { .. } => ui.add_space(6.0),
                    Entry::Status(StatusRow {
                        state: StatusState::Report(_),
                        ..
                    }) => ui.add_space(6.0),
                    _ => {}
                }
            }

            let streaming = state
                .transcript
                .streaming
                .trim_matches(['\r', '\n'])
                .to_owned();
            if !streaming.is_empty() {
                let mut view = transcript_markdown(&streaming);
                ui.push_id((panel, "celeste-streaming"), |ui| {
                    if let Some(link) = show_markdown(ui, context, &mut view, context.theme) {
                        intents.push(ChatIntent::OpenLink(link));
                    }
                });
                ui.add_space(6.0);
            }
            if state.transcript.pending_reasoning {
                let colors = TranscriptColors::new(context);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add(Text::new("☾").color(colors.lavender));
                    ui.add(Text::new("computing").color(colors.lavender));
                });
            }

            if scroll_to_bottom {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
        });
    state.intents.extend(intents);
}

fn draw_entry(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    entry: &mut Entry,
    cwd: &Path,
    intents: &mut Vec<ChatIntent>,
) {
    match entry {
        Entry::User { text, attachments } => {
            Card::new().fill_width().show(ui, |ui| {
                if !attachments.is_empty() {
                    Row::new().wrap().gap(Space::Sm).show(ui, |ui| {
                        for label in attachments.iter() {
                            Card::new().small().show(ui, |ui| {
                                ui.add(Text::caption(label).muted());
                            });
                        }
                    });
                    if !text.is_empty() {
                        ui.add_space(Space::Xs.px(ui));
                    }
                }
                if !text.is_empty() {
                    ui.add(Text::new(text.as_str()).wrap().selectable());
                }
            });
        }
        Entry::Assistant { text, view } => {
            let view = view.get_or_insert_with(|| transcript_markdown(text));
            ui.push_id(("celeste-md", index), |ui| {
                if let Some(link) = show_markdown(ui, context, view, context.theme) {
                    intents.push(ChatIntent::OpenLink(link));
                }
            });
        }
        Entry::Subagent(report) => draw_worker_report(ui, context, index, report, intents),
        Entry::Reasoning(row) => draw_reasoning(ui, context, index, row),
        Entry::Tool(tool) => draw_tool(ui, context, index, tool, cwd, intents),
        Entry::Compaction(row) => draw_compaction(ui, context, index, row),
        Entry::Status(row) => draw_status(ui, context, row),
    }
}

/// Markdown in the transcript: compact, and wide blocks wrap instead of
/// scrolling sideways.
pub(super) fn transcript_markdown(text: &str) -> MarkdownView {
    MarkdownView::new(text)
        .style(MarkdownStyle::Compact)
        .wrap_blocks(true)
        .code_language("")
}

/// A fixed-width column for a row's status glyph (check, cross, spinner),
/// so chevrons and labels line up down the transcript.
/// The transcript's colours: the Celeste CLI's roles on top of the active bEd
/// theme — peach tool names, blue previews, mint successes, lavender running
/// state and rose failures.
pub(super) struct TranscriptColors {
    pub(super) ink: egui::Color32,
    pub(super) dim: egui::Color32,
    pub(super) accent: egui::Color32,
    pub(super) secondary: egui::Color32,
    pub(super) mint: egui::Color32,
    pub(super) lavender: egui::Color32,
    pub(super) rose: egui::Color32,
}

impl TranscriptColors {
    pub(super) fn new(context: &UiContext<'_>) -> Self {
        let palette = &context.theme.palette;
        Self {
            ink: theme::color(palette.text),
            dim: theme::color(palette.muted),
            accent: theme::color(palette.warning),
            secondary: theme::color(palette.terminal[4]),
            mint: theme::color(palette.success),
            lavender: theme::color(palette.terminal[5]),
            rose: theme::color(palette.error),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolState {
    Running,
    Reviewing,
    Done,
    Failed,
}

fn tool_state(tool: &ToolRow) -> ToolState {
    if tool.failed() {
        ToolState::Failed
    } else if tool.done() {
        ToolState::Done
    } else if tool.reviewing {
        ToolState::Reviewing
    } else {
        ToolState::Running
    }
}

fn tool_symbol(state: ToolState) -> &'static str {
    match state {
        ToolState::Running => "✧",
        ToolState::Reviewing => "◇",
        ToolState::Done => "✦",
        ToolState::Failed => "✕",
    }
}

/// A transcript row: tight, full-width, and clickable when it toggles.
fn transcript_row(
    ui: &mut egui::Ui,
    index: usize,
    toggles: bool,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    let id = ui.id().with(("celeste-row", index));
    let response = ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.horizontal(|ui| add(ui));
    });
    if !toggles {
        return false;
    }
    ui.interact(response.response.rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Indented detail lines under a row. egui's indent draws the rail.
fn detail_block(ui: &mut egui::Ui, index: usize, add: impl FnOnce(&mut egui::Ui)) {
    ui.indent(("celeste-detail", index), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        add(ui);
    });
}

/// Markdown in the transcript, at the same size as the transcript's text
/// (egui's Body style is the full editor size, larger than a control's text).
pub(super) fn show_markdown(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    view: &mut MarkdownView,
    theme: &bedtime::ui::Theme,
) -> Option<String> {
    let size = Control::font(ui);
    let mut body = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .cloned()
        .unwrap_or_else(|| egui::FontId::new(size, egui::FontFamily::Proportional));
    body.size = size;
    let mut mono = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Monospace)
        .cloned()
        .unwrap_or_else(|| egui::FontId::monospace(size));
    mono.size = size;
    ui.scope(|ui| {
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Body, body);
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Monospace, mono);
        view.show_themed(ui, theme, context.metrics.rounding)
    })
    .inner
}

pub(super) fn detail_text(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    ui.add(Text::new(text).color(color).wrap().selectable());
}

fn draw_worker_report(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    report: &mut WorkerReport,
    intents: &mut Vec<ChatIntent>,
) {
    let colors = TranscriptColors::new(context);
    let chevron = if report.expanded { "▾" } else { "▸" };
    let label = if !report.expanded
        && (report.label.contains(" · idle") || report.label.contains(" · running"))
    {
        report
            .label
            .split(" · ")
            .next()
            .unwrap_or(&report.label)
            .to_owned()
    } else {
        report.label.clone()
    };
    let preview = if report.expanded {
        None
    } else {
        one_line(report.body.lines().next().unwrap_or_default())
    };
    let clicked = transcript_row(ui, index, true, |ui| {
        ui.add(Text::new(format!("  {chevron}")).color(colors.accent));
        ui.add(Text::new(&label).color(colors.accent).strong());
        if let Some(preview) = &preview {
            ui.add(Text::new(" · ").color(colors.dim));
            ui.add(Text::new(preview).color(colors.dim).truncate());
        }
    });
    if clicked {
        report.expanded = !report.expanded;
    }
    if report.expanded && !report.body.trim().is_empty() {
        detail_block(ui, index, |ui| {
            let view = report
                .view
                .get_or_insert_with(|| transcript_markdown(&report.body));
            // Worker reports read as secondary text, like the CLI.
            let mut theme = context.theme.clone();
            theme.palette.text = theme.palette.terminal[4];
            theme.palette.syntax.text = theme.palette.terminal[4];
            ui.push_id(("celeste-worker-md", index), |ui| {
                if let Some(link) = show_markdown(ui, context, view, &theme) {
                    intents.push(ChatIntent::OpenLink(link));
                }
            });
        });
    }
}

fn draw_reasoning(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    row: &mut ReasoningRow,
) {
    let colors = TranscriptColors::new(context);
    if row.text.trim().is_empty() && row.done {
        return;
    }
    let (symbol, symbol_color) = if row.done {
        ("✦", colors.mint)
    } else {
        ("☾", colors.lavender)
    };
    let chevron = if row.expanded { "▾" } else { "▸" };
    let clicked = transcript_row(ui, index, true, |ui| {
        ui.add(Text::new(symbol).color(symbol_color));
        ui.add(Text::new("computing").color(colors.lavender));
        ui.add(Text::new(chevron).color(colors.dim));
    });
    if clicked {
        row.expanded = !row.expanded;
    }
    if row.expanded && !row.text.trim().is_empty() {
        detail_block(ui, index, |ui| {
            let long = row.text.lines().count() > 12;
            let body = |ui: &mut egui::Ui| {
                detail_text(ui, row.text.trim(), colors.dim);
            };
            if long {
                egui::ScrollArea::vertical()
                    .id_salt(("celeste-thought-scroll", index))
                    .max_height(220.0)
                    .show(ui, |ui| body(ui));
            } else {
                body(ui);
            }
        });
    }
}

fn draw_tool(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    tool: &mut ToolRow,
    cwd: &Path,
    intents: &mut Vec<ChatIntent>,
) {
    let colors = TranscriptColors::new(context);
    let failed = tool.failed();
    if hidden_tool(&tool.name, failed) {
        return;
    }
    let action = tool_action(&tool.name).to_owned();
    let state = tool_state(tool);
    let symbol = tool_symbol(state);
    let symbol_color = match state {
        ToolState::Running => colors.lavender,
        ToolState::Reviewing => colors.accent,
        ToolState::Done => colors.mint,
        ToolState::Failed => colors.rose,
    };
    let preview = if tool.expanded { None } else { tool.preview() };
    let clicked = transcript_row(ui, index, true, |ui| {
        let glyph = ui.add(Text::new(symbol).color(symbol_color));
        if state == ToolState::Reviewing {
            (&glyph).tip("Under approval review");
        }
        ui.add(Text::new(&action).color(colors.accent).strong());
        if let Some(preview) = &preview {
            ui.add(Text::new(preview).color(colors.secondary).truncate());
        }
    });
    if clicked {
        tool.expanded = !tool.expanded;
    }
    if !tool.expanded {
        return;
    }
    detail_block(ui, index, |ui| {
        super::tools::draw_details(ui, context, index, tool, cwd, intents);
    });
}

fn draw_compaction(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    row: &mut CompactionRow,
) {
    let colors = TranscriptColors::new(context);
    let (symbol, symbol_color) = match &row.outcome {
        None => ("✧", colors.lavender),
        Some(celeste_client::CompactionOutcome::Completed { .. }) => ("✦", colors.mint),
        Some(
            celeste_client::CompactionOutcome::Failed { .. }
            | celeste_client::CompactionOutcome::Cancelled,
        ) => ("✕", colors.rose),
    };
    let preview = match &row.outcome {
        Some(celeste_client::CompactionOutcome::Completed {
            covered_messages,
            estimated_tokens,
            ..
        }) => {
            let covered = match covered_messages {
                1 => "1 message".to_owned(),
                count => format!("{count} messages"),
            };
            let mut text = format!("{covered} · ~{estimated_tokens} tokens");
            if row.automatic {
                text.push_str(" · automatic");
            }
            Some(text)
        }
        Some(celeste_client::CompactionOutcome::Failed { error }) => one_line(error),
        Some(celeste_client::CompactionOutcome::Cancelled) => Some("cancelled".into()),
        None => row
            .instructions
            .as_deref()
            .and_then(one_line)
            .or_else(|| row.automatic.then(|| "automatic".into())),
    };
    let clicked = transcript_row(ui, index, true, |ui| {
        ui.add(Text::new(symbol).color(symbol_color));
        ui.add(Text::new("compact").color(colors.accent).strong());
        if let Some(preview) = &preview {
            ui.add(Text::new(preview).color(colors.secondary).truncate());
        }
    });
    if clicked {
        row.expanded = !row.expanded;
    }
    if !row.expanded {
        return;
    }
    detail_block(ui, index, |ui| {
        if let Some(instructions) = &row.instructions {
            detail_text(ui, instructions, colors.dim);
        }
        match &row.outcome {
            Some(celeste_client::CompactionOutcome::Failed { error }) => {
                detail_text(ui, error, colors.rose);
            }
            Some(celeste_client::CompactionOutcome::Cancelled) => {
                detail_text(ui, "cancelled", colors.rose);
            }
            _ => {}
        }
    });
}

fn draw_status(ui: &mut egui::Ui, context: &UiContext<'_>, row: &StatusRow) {
    let colors = TranscriptColors::new(context);
    match &row.state {
        StatusState::Pending => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add(Text::new("✧").color(colors.lavender));
                ui.add(Text::new("status").color(colors.accent).strong());
            });
        }
        StatusState::Failed(error) => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add(Text::new("✕").color(colors.rose));
                ui.add(Text::new("status").color(colors.accent).strong());
                if let Some(error) = one_line(error) {
                    ui.add(Text::new(error).color(colors.secondary).truncate());
                }
            });
        }
        StatusState::Report(report) => {
            Column::new().gap(Space::Xs).show(ui, |ui| {
                ui.add(Text::new("Status · Main").color(colors.accent).strong());
                if !report.summary.is_empty() {
                    detail_text(ui, &report.summary, colors.ink);
                }
                for (label, items) in [
                    ("Completed", &report.completed),
                    ("In progress", &report.in_progress),
                    ("Blockers", &report.blockers),
                    ("Next steps", &report.next_steps),
                ] {
                    ui.add(Text::new(label).color(colors.accent));
                    if items.is_empty() {
                        ui.add(Text::new("• None").color(colors.dim));
                    }
                    for item in items {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.add(Text::new("•").color(colors.accent));
                            ui.add(Text::new(item).color(colors.ink).wrap().selectable());
                        });
                    }
                }
            });
        }
    }
}

pub(super) fn relative_display(cwd: &Path, path: &Path) -> String {
    path.strip_prefix(cwd)
        .map(|relative| relative.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

struct ApprovalDetails {
    risk: &'static str,
    label: &'static str,
    field: &'static str,
    target: Option<String>,
}

fn approval_details(request: &Approval) -> ApprovalDetails {
    let args = &request.call.arguments;
    let path_field = match (args.get("path"), args.get("file_path")) {
        (Some(_), None) => "path",
        (None, Some(_)) => "file_path",
        _ => "",
    };
    let (risk, field, label) = match request.call.name.as_str() {
        "web_fetch" => (
            "Sends this URL over the network and returns untrusted page content.",
            "url",
            "URL",
        ),
        "web_search" => ("Sends this search query to DeepSeek.", "query", "Query"),
        "host_info" => (
            "Configured host probe runs outside the sandbox. It can reveal system information to the model.",
            "command",
            "Probe name",
        ),
        "read" => (
            "Reading outside the workspace can expose sensitive file contents to the model.",
            path_field,
            "Path",
        ),
        "write" => (
            "Creates or overwrites a file outside the workspace. Existing data can be lost and sensitive data exposed.",
            path_field,
            "Path",
        ),
        "edit" => (
            "Changes a file outside the workspace. Edits can destroy data and reveal sensitive contents to the model.",
            path_field,
            "Path",
        ),
        "view_image" => (
            "Viewing an image outside the workspace can expose its contents to the model.",
            path_field,
            "Path",
        ),
        "bash" | "shell"
            if args.get("unsandboxed").and_then(|value| value.as_bool()) == Some(true) =>
        {
            (
                "Unsandboxed command with your user privileges. It can delete files and send sensitive data over the network.",
                "command",
                "Command",
            )
        }
        "bash" | "shell" => (
            "Running this command can change or delete files and reveal sensitive data to the model.",
            "command",
            "Command",
        ),
        _ => ("Unknown tool. Cannot verify the target.", "", ""),
    };
    let target = args
        .get(field)
        .and_then(|value| value.as_str())
        .filter(|text| !field.is_empty() && !text.trim().is_empty() && !text.contains('\0'))
        .map(str::to_owned);
    ApprovalDetails {
        risk,
        label,
        field,
        target,
    }
}

fn draw_approval(ui: &mut egui::Ui, panel: Entity, state: &mut ChatState) {
    let Some(request) = state.approvals.front().cloned() else {
        return;
    };
    let count = state.approvals.len();
    let ctx = ui.ctx().clone();
    let frame = theme::dialog_frame(&ctx.global_style());
    let details = approval_details(&request);
    let args = &request.call.arguments;
    let mut decision: Option<bool> = None;
    let response = egui::Modal::new(egui::Id::new((panel, "celeste-approval")))
        .frame(frame)
        .show(&ctx, |ui| {
            ui.set_width(520.0);
            ui.add(Text::heading("Approval needed"));
            if count > 1 {
                ui.add(Text::caption(format!("1 of {count}")).muted());
            }
            ui.add_space(Space::Xs.px(ui));
            ui.add(Text::new(&request.call.name).strong());
            ui.add(Text::new(details.risk).tone(Tone::Warning).wrap());
            if let Some(child) = &request.subagent {
                ui.add(Text::caption(format!("Worker: {child}")).tone(Tone::Accent));
            }
            if let Some(reason) = &request.reason {
                let text = if matches!(request.call.name.as_str(), "web_fetch" | "web_search") {
                    reason.clone()
                } else {
                    format!("Reviewer: {reason}")
                };
                ui.add(Text::caption(text).tone(Tone::Accent).wrap());
            }
            ui.add_space(Space::Xs.px(ui));
            if let Some(target) = &details.target {
                ui.add(
                    Text::caption(format!("{}: {target}", details.label))
                        .wrap()
                        .selectable(),
                );
                if let Some(map) = args.as_object() {
                    for (key, value) in map {
                        if key == details.field {
                            continue;
                        }
                        let text = format!("{key}: {}", compact_json(value));
                        ui.add(Text::caption(text).muted().wrap().selectable());
                    }
                }
            } else {
                ui.add(
                    Text::new("Invalid target. Deny this request.")
                        .tone(Tone::Error)
                        .wrap(),
                );
                ui.add(
                    Text::caption(format!("{args:#}"))
                        .muted()
                        .wrap()
                        .selectable(),
                );
            }
            ui.add_space(Space::Sm.px(ui));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(Button::new("Allow").primary()).clicked() {
                    decision = Some(true);
                }
                if ui.add(Button::new("Deny").danger()).clicked() {
                    decision = Some(false);
                }
            });
        });
    if response.should_close() && decision.is_none() {
        decision = Some(false);
    }
    if let Some(allow) = decision {
        state.intents.push(ChatIntent::Decide {
            id: request.id,
            allow,
        });
        state.approvals.retain(|approval| approval.id != request.id);
    }
}

fn compact_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| format!("{other:#}")),
    }
}

fn draw_workers(ui: &mut egui::Ui, panel: Entity, state: &mut ChatState) {
    if !state.workers_open {
        return;
    }
    let ctx = ui.ctx().clone();
    let frame = theme::dialog_frame(&ctx.global_style());
    let instances = state.instances.clone();
    let running = state.running_subagents;
    let idle = instances.len().saturating_sub(running);
    let waiting = state.waiting_for_subagents;
    let mut stop: Option<String> = None;
    let mut close = false;
    let response = egui::Modal::new(egui::Id::new((panel, "celeste-workers")))
        .frame(frame)
        .show(&ctx, |ui| {
            ui.set_width(480.0);
            ui.add(Text::heading("Workers"));
            ui.add(Text::caption(format!("{running} running · {idle} idle")).tone(Tone::Accent));
            if waiting {
                ui.add(Text::caption("Waiting for workers before continuing").muted());
            }
            ui.add_space(Space::Sm.px(ui));
            if instances.is_empty() {
                ui.add(
                    Text::new(
                        "No workers. Choose a Worker model in the header to enable delegation.",
                    )
                    .muted()
                    .wrap(),
                );
            } else {
                egui::ScrollArea::vertical()
                    .id_salt((panel, "celeste-workers-list"))
                    .max_height(300.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (index, instance) in instances.iter().enumerate() {
                            let selected = state.worker_selected == index;
                            let task = one_line(&instance.task).unwrap_or_default();
                            let detail = if instance.model.is_empty() {
                                task
                            } else {
                                format!("{} · {task}", instance.model)
                            };
                            let mut row =
                                ListRow::new(format!("{} · {}", instance.id, instance.role))
                                    .detail(detail)
                                    .selected(selected)
                                    .busy(instance.running);
                            if instance.queued > 0 {
                                row = row.trailing(format!("{} queued", instance.queued));
                            }
                            if ui.add(row).clicked() {
                                state.worker_selected = index;
                            }
                        }
                    });
            }
            ui.add_space(Space::Sm.px(ui));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let selected = instances.get(state.worker_selected);
                let stop_button =
                    ui.add_enabled(selected.is_some(), Button::new("Stop worker").danger());
                if stop_button.clicked()
                    && let Some(instance) = selected
                {
                    stop = Some(instance.id.clone());
                }
                if ui.add(Button::new("Close")).clicked() {
                    close = true;
                }
            });
        });
    if response.should_close() {
        close = true;
    }
    if let Some(id) = stop {
        state.intents.push(ChatIntent::StopWorker(id));
    }
    if close {
        state.workers_open = false;
    }
}

fn draw_compact(ui: &mut egui::Ui, panel: Entity, state: &mut ChatState) {
    if !state.compact_open {
        return;
    }
    let ctx = ui.ctx().clone();
    let frame = theme::dialog_frame(&ctx.global_style());
    let mut compact = false;
    let mut close = false;
    let response = egui::Modal::new(egui::Id::new((panel, "celeste-compact")))
        .frame(frame)
        .show(&ctx, |ui| {
            ui.set_width(440.0);
            ui.add(Text::heading("Compact context"));
            ui.add(
                Text::caption(
                    "Summarize earlier work into a checkpoint. Instructions guide the summary; the full transcript stays here.",
                )
                .muted()
                .wrap(),
            );
            ui.add_space(Space::Xs.px(ui));
            ui.add(
                TextArea::new(&mut state.compact_text)
                    .hint("Optional instructions")
                    .label("Compaction instructions")
                    .rows(3)
                    .fill_width(),
            );
            ui.add_space(Space::Sm.px(ui));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(Button::new("Compact").primary()).clicked() {
                    compact = true;
                }
                if ui.add(Button::new("Cancel")).clicked() {
                    close = true;
                }
            });
        });
    if response.should_close() {
        close = true;
    }
    if compact {
        let instructions = state.compact_text.trim().to_owned();
        state.intents.push(ChatIntent::Compact(instructions));
        state.compact_open = false;
    } else if close {
        state.compact_open = false;
    }
}

fn draw_dialog(ui: &mut egui::Ui, panel: Entity, state: &mut ChatState) {
    let Some(dialog) = state.dialog.as_mut() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let frame = theme::dialog_frame(&ctx.global_style());
    let mut action: Option<ChatIntent> = None;
    let mut close = false;
    let response = egui::Modal::new(egui::Id::new((panel, "celeste-chat-dialog")))
        .frame(frame)
        .show(&ctx, |ui| {
            ui.set_width(420.0);
            match dialog {
                ChatDialog::Rename { text } => {
                    ui.add(Text::heading("Rename thread"));
                    ui.add_space(Space::Xs.px(ui));
                    let field = ui.add(
                        TextField::new(text)
                            .hint("Thread title")
                            .label("Thread title")
                            .fill_width(),
                    );
                    let enter =
                        field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.add_space(Space::Sm.px(ui));
                    let mut rename = enter;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(Button::new("Rename").primary()).clicked() {
                            rename = true;
                        }
                        if ui.add(Button::new("Cancel")).clicked() {
                            close = true;
                        }
                    });
                    if rename {
                        let title = text.trim().to_owned();
                        if title.is_empty() || title.contains(char::is_control) {
                            state.notice =
                                Some(Notice::Error("Enter a non-empty, single-line title".into()));
                            close = false;
                        } else {
                            action = Some(ChatIntent::RenameThread(title));
                        }
                    }
                }
                ChatDialog::DeleteThread => {
                    ui.add(Text::heading("Delete thread?"));
                    ui.add_space(Space::Xs.px(ui));
                    ui.add(Text::new(state.title.clone()).strong());
                    ui.add(
                        Text::new("Deletes this thread. This cannot be undone.")
                            .tone(Tone::Error)
                            .wrap(),
                    );
                    ui.add_space(Space::Sm.px(ui));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(Button::new("Delete").danger()).clicked() {
                            action = Some(ChatIntent::DeleteThread);
                        }
                        if ui.add(Button::new("Cancel")).clicked() {
                            close = true;
                        }
                    });
                }
            }
        });
    if response.should_close() {
        close = true;
    }
    if let Some(action) = action {
        state.intents.push(action);
        state.dialog = None;
    } else if close {
        state.dialog = None;
    }
}

fn draw_picker(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    state: &mut ChatState,
    catalog: Option<&crate::celeste::worker::Catalog>,
    catalog_version: u64,
) {
    let Some(picker) = state.picker.as_mut() else {
        return;
    };
    let worker = picker.worker;
    let current = if worker {
        state.options.worker.clone()
    } else {
        Some(state.options.main_model())
    };
    let outcome = models::draw(
        ui,
        context,
        picker,
        PickerView {
            panel,
            catalog,
            catalog_version,
            current,
        },
    );
    match outcome {
        Some(PickerOutcome::Chosen(config)) => {
            if worker {
                state.intents.push(ChatIntent::SetWorker(config));
            } else if let Some(config) = config {
                state.intents.push(ChatIntent::ApplyModel(config));
            }
            state.picker = None;
        }
        Some(PickerOutcome::Favourite { config, favourite }) => {
            state
                .intents
                .push(ChatIntent::SetFavourite { config, favourite });
        }
        Some(PickerOutcome::Cancelled) => state.picker = None,
        None => {}
    }
}

/// Open `thread` in a chat panel, focusing the one that shows it if there is
/// one already.
pub fn open_chat(
    world: &mut World,
    thread: ThreadId,
    session_id: Option<u64>,
    title: String,
    placement: Placement,
) -> Result<Entity, String> {
    let existing = world
        .query::<(Entity, &CelesteChatPanel)>()
        .iter(world)
        .find(|(_, panel)| panel.thread_id == thread.get())
        .map(|(entity, _)| entity);
    if let Some(panel) = existing {
        world.bedtime_mut().layouts_mut().focus_panel(panel)?;
        return Ok(panel);
    }
    world.bedtime_mut().open_panel_at(
        (
            CelesteChatPanel {
                thread_id: thread.get(),
                session_id,
                title: title.clone(),
            },
            ChatState::new(thread, session_id, title),
        ),
        placement,
    )
}

fn open_sessions(world: &mut World, from: Entity) -> Result<(), String> {
    let existing = world
        .query_filtered::<Entity, With<CelestePanel>>()
        .iter(world)
        .next();
    if let Some(panel) = existing {
        return world.bedtime_mut().layouts_mut().focus_panel(panel);
    }
    world
        .bedtime_mut()
        .open_panel_at(CelestePanel::default(), Placement::From(from))
        .map(|_| ())
}

fn open_file(
    world: &mut World,
    panel: Entity,
    cwd: &Path,
    path: PathBuf,
    line: Option<u32>,
) -> ActionResult {
    let resolved = if path.is_relative() {
        cwd.join(path)
    } else {
        path
    };
    let options = PathOptions {
        line: line.map(|line| (line.saturating_sub(1), 0)),
        place: Some(Placement::From(panel)),
        ..Default::default()
    };
    world
        .bedtime_mut()
        .open_path(&resolved, options)
        .map(|_| ())
}

/// Open a link from a transcript: web/mail externally, file paths in bEd.
fn open_link(world: &mut World, panel: Entity, cwd: &Path, link: &str) -> ActionResult {
    if link.starts_with("http://") || link.starts_with("https://") || link.starts_with("mailto:") {
        return world.bedtime_mut().open_externally_from(link, panel);
    }
    let path = link.strip_prefix("file://").unwrap_or(link);
    let (path, line) = split_line(path);
    open_file(world, panel, cwd, PathBuf::from(path), line)
}

/// `path/to/file.rs:12` or `path/to/file.rs:12:4` → path and 1-based line.
fn split_line(text: &str) -> (&str, Option<u32>) {
    let mut parts = text.rsplitn(3, ':');
    let last = parts.next().unwrap_or(text);
    let middle = parts.next();
    let first = parts.next();
    let line = |value: &str| value.parse::<u32>().ok().filter(|line| *line > 0);
    match (first, middle) {
        (Some(path), Some(line_text)) if line(line_text).is_some() => (path, line(line_text)),
        (None, Some(path)) if line(last).is_some() => (path, line(last)),
        _ => (text, None),
    }
}

pub(crate) fn request_attach(world: &mut World, panel: Entity, cwd: &Path) -> bool {
    let Some((thread, session, token)) = world.get_mut::<ChatState>(panel).map(|mut state| {
        state.token = state.token.wrapping_add(1);
        state.attach_requested = true;
        state.attaching = true;
        state.attach_error = None;
        (state.thread_id, state.session_id, state.token)
    }) else {
        return false;
    };
    world
        .resource::<CelesteConnection>()
        .send(Request::Attach {
            thread_id: thread,
            session_id: session,
            cwd: cwd.to_path_buf(),
            token,
        })
        .is_ok()
}

fn send_live(world: &World, thread: ThreadId, token: u64, command: LiveCommand) -> bool {
    world
        .resource::<CelesteConnection>()
        .send(Request::Live {
            thread_id: thread,
            token,
            command,
        })
        .is_ok()
}

/// Do what the chat panels' drawing and actions asked for.
pub(crate) fn apply_intents(world: &mut World) {
    let panels: Vec<Entity> = world
        .query_filtered::<Entity, With<CelesteChatPanel>>()
        .iter(world)
        .collect();
    for panel in panels {
        let intents = world
            .get_mut::<ChatState>(panel)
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

fn apply_intent(world: &mut World, panel: Entity, cwd: &Path, intent: ChatIntent) {
    let Some((thread, session, token)) = world
        .get::<ChatState>(panel)
        .map(|state| (state.thread_id, state.session_id, state.token))
    else {
        return;
    };
    match intent {
        ChatIntent::OpenLink(link) => {
            let result = open_link(world, panel, cwd, &link);
            world
                .bedtime_mut()
                .notify_failure("Couldn't open link", result);
        }
        ChatIntent::OpenFile { path, line } => {
            let result = open_file(world, panel, cwd, path, line);
            world
                .bedtime_mut()
                .notify_failure("Couldn't open file", result);
        }
        ChatIntent::OpenSessions => {
            let result = open_sessions(world, panel);
            world
                .bedtime_mut()
                .notify_failure("Couldn't open the Celeste panel", result);
        }
        ChatIntent::OpenThread(id) => {
            let title = world
                .get::<ChatState>(panel)
                .and_then(|state| state.threads.iter().find(|thread| thread.id == id))
                .map(|thread| thread.title.clone())
                .unwrap_or_else(|| format!("Thread #{id}"));
            let result = open_chat(world, id, session, title, Placement::From(panel));
            world
                .bedtime_mut()
                .notify_failure("Couldn't open the thread", result);
        }
        ChatIntent::PasteClipboardImage => {
            let image = world
                .get_resource_mut::<Clipboard>()
                .map(|mut clipboard| clipboard.read_image_if_present());
            let Some(mut state) = world.get_mut::<ChatState>(panel) else {
                return;
            };
            match image {
                Some(Ok(Some(image))) => match PendingAttachment::from_rgba(
                    "clipboard.png",
                    image.width as u32,
                    image.height as u32,
                    image.rgba,
                ) {
                    Ok(attachment) => {
                        state.attachments.push(attachment);
                        state.attachment_error = None;
                    }
                    Err(error) => state.attachment_error = Some(error),
                },
                Some(Err(error)) => {
                    state.attachment_error =
                        Some(format!("Couldn't read clipboard image: {error}"));
                }
                Some(Ok(None)) | None => {}
            }
        }
        ChatIntent::AttachPaths(paths) => {
            let Some(mut state) = world.get_mut::<ChatState>(panel) else {
                return;
            };
            for path in paths {
                match PendingAttachment::from_path(&path) {
                    Ok(attachment) => {
                        if !state.attachments.contains(&attachment) {
                            state.attachments.push(attachment);
                        }
                        state.attachment_error = None;
                    }
                    Err(error) => {
                        state.attachment_error = Some(format!(
                            "{}: {error}",
                            path.file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string())
                        ));
                    }
                }
            }
        }
        ChatIntent::OpenModelPicker | ChatIntent::OpenWorkerPicker => {
            let worker = matches!(intent, ChatIntent::OpenWorkerPicker);
            let catalog = world.resource::<CelesteConnection>().catalog.clone();
            let version = world.resource::<CelesteConnection>().catalog_version;
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::RefreshCatalog);
            let Some(mut state) = world.get_mut::<ChatState>(panel) else {
                return;
            };
            let current = if worker {
                state.options.worker.clone()
            } else {
                Some(state.options.main_model())
            };
            state.picker = Some(match &catalog {
                Some(catalog) => ModelPicker::new(
                    worker,
                    current.as_ref(),
                    &catalog.providers,
                    &catalog.preferences.favourites,
                    version,
                ),
                None => ModelPicker::new(worker, current.as_ref(), &[], &[], version),
            });
        }
        ChatIntent::RetryServer => {
            world.resource_mut::<CelesteConnection>().retry_server();
        }
        ChatIntent::RefreshThreads => {
            if let Some(session) = session {
                let _ = world
                    .resource::<CelesteConnection>()
                    .send(Request::ListThreads {
                        session_id: session,
                    });
            }
        }
        ChatIntent::NewChat => {
            if let Err(error) = world
                .resource::<CelesteConnection>()
                .send(Request::NewChat {
                    workspace_dir: cwd.to_path_buf(),
                })
            {
                notice(world, panel, format!("Couldn't start a chat: {error}"));
            }
        }
        ChatIntent::NewThread => {
            let Some(session) = session else {
                notice(world, panel, "This chat has no session yet");
                return;
            };
            let options = world
                .get::<ChatState>(panel)
                .map(|state| state.options.clone());
            let sent = world
                .resource::<CelesteConnection>()
                .send(Request::StartThread {
                    session_id: session,
                    options,
                });
            if sent.is_ok()
                && let Some(mut state) = world.get_mut::<ChatState>(panel)
            {
                state.new_thread_pending = true;
            }
        }
        ChatIntent::Fork => {
            let sent = world
                .resource::<CelesteConnection>()
                .send(Request::ForkThread { thread_id: thread });
            if sent.is_ok()
                && let Some(mut state) = world.get_mut::<ChatState>(panel)
            {
                state.fork_pending = true;
            }
        }
        ChatIntent::RenameThread(title) => {
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::RenameThread {
                    thread_id: thread,
                    title,
                });
        }
        ChatIntent::PromoteThread => {
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::PromoteThread { thread_id: thread });
        }
        ChatIntent::DeleteThread => {
            // The server refuses to delete a thread that's still open, so
            // detach first (and retry briefly in the worker).
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::Detach { thread_id: thread });
            if let Some(mut state) = world.get_mut::<ChatState>(panel) {
                state.deleting = true;
                state.attached = false;
                state.attaching = false;
                state.token = state.token.wrapping_add(1);
                state.running = false;
                state.compacting = false;
            }
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::DeleteThread { thread_id: thread });
        }
        ChatIntent::Reconnect => {
            let ready = world
                .get_resource::<CelesteConnection>()
                .is_some_and(|connection| connection.server == ServerStatus::Ready);
            if ready {
                request_attach(world, panel, cwd);
            } else if let Some(mut state) = world.get_mut::<ChatState>(panel) {
                state.attach_error = None;
                state.attach_requested = false;
                state.attached = false;
                state.attaching = false;
            }
        }
        ChatIntent::Stop => {
            if send_live(world, thread, token, LiveCommand::Cancel(CancelScope::Turn)) {
                let compacting = world
                    .get::<ChatState>(panel)
                    .is_some_and(|state| state.compacting);
                notice(
                    world,
                    panel,
                    if compacting {
                        "Cancelling compaction"
                    } else {
                        "Cancelling turn"
                    },
                );
            }
        }
        ChatIntent::Submit { steer } => submit(world, panel, thread, token, steer),
        ChatIntent::DropQueued(id) => {
            send_live(world, thread, token, LiveCommand::DropQueued(id));
        }
        ChatIntent::Decide { id, allow } => {
            if let Some(mut state) = world.get_mut::<ChatState>(panel) {
                state.approvals.retain(|approval| approval.id != id);
            }
            send_live(world, thread, token, LiveCommand::Decide { id, allow });
        }
        ChatIntent::Retry => {
            let Some(state) = world.get::<ChatState>(panel) else {
                return;
            };
            if state.busy() {
                notice(
                    world,
                    panel,
                    "The thread is busy. Wait for it to finish before retrying.",
                );
            } else if !state.attached {
                notice(world, panel, "Reconnect before retrying this thread.");
            } else if !state.pending.is_empty() {
                notice(world, panel, "Clear pending messages before retrying.");
            } else if !state.retryable {
                notice(world, panel, "Nothing to retry.");
            } else {
                send_live(world, thread, token, LiveCommand::Retry);
            }
        }
        ChatIntent::SetAutoApprove(enabled) => {
            let Some(session) = session else {
                notice(world, panel, "This chat has no session yet.");
                return;
            };
            if let Some(mut state) = world.get_mut::<ChatState>(panel) {
                state.auto_approve_previous =
                    state.session.as_ref().map(|session| session.auto_approve);
                if let Some(session) = state.session.as_mut() {
                    session.auto_approve = enabled;
                }
                state.note(if enabled {
                    "Auto-approve ON"
                } else {
                    "Auto-approve OFF"
                });
            }
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::SetAutoApprove {
                    session_id: session,
                    enabled,
                });
        }
        ChatIntent::ApplyModel(config) => {
            let Some(state) = world.get::<ChatState>(panel) else {
                return;
            };
            if !state.attached {
                notice(
                    world,
                    panel,
                    "Reconnect before changing this thread's settings.",
                );
                return;
            }
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::ApplyModel {
                    thread_id: thread,
                    token,
                    config,
                });
        }
        ChatIntent::SetWorker(worker) => {
            let Some(state) = world.get::<ChatState>(panel) else {
                return;
            };
            if !state.attached {
                notice(
                    world,
                    panel,
                    "Reconnect before changing this thread's settings.",
                );
                return;
            }
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::SetWorker {
                    thread_id: thread,
                    worker,
                });
        }
        ChatIntent::SetFavourite { config, favourite } => {
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::SetFavourite { config, favourite });
        }
        ChatIntent::Compact(instructions) => {
            let Some(state) = world.get::<ChatState>(panel) else {
                return;
            };
            if state.busy() {
                notice(
                    world,
                    panel,
                    "The thread is busy. Wait for it to finish before compacting.",
                );
            } else if !state.attached {
                notice(world, panel, "Reconnect before compacting this thread.");
            } else if !state.transcript.can_compact() {
                notice(world, panel, "No new messages to compact.");
            } else if send_live(world, thread, token, LiveCommand::Compact(instructions)) {
                if let Some(mut state) = world.get_mut::<ChatState>(panel) {
                    state.compacting = true;
                    state.running = true;
                    state.notice = None;
                }
            }
        }
        ChatIntent::RequestStatus => {
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::RequestStatus { thread_id: thread });
        }
        ChatIntent::StopWorker(name) => {
            let _ = world
                .resource::<CelesteConnection>()
                .send(Request::StopWorker {
                    thread_id: thread,
                    name,
                });
        }
    }
}

fn submit(world: &mut World, panel: Entity, thread: ThreadId, token: u64, steer: bool) {
    let Some((message, busy, compacting, attached)) =
        world.get_mut::<ChatState>(panel).map(|mut state| {
            if !state.attached {
                return (None, false, false, false);
            }
            let message = attachments::message(&state.input, &state.attachments);
            let busy = state.busy();
            let compacting = state.compacting;
            if message.is_some() {
                state.input.clear();
                state.attachments.clear();
                state.retryable = false;
                state.scroll_to_bottom = true;
            }
            (message, busy, compacting, state.attached)
        })
    else {
        return;
    };
    if !attached {
        notice(world, panel, "Reconnect before sending a message.");
        return;
    }
    let Some(message) = message else {
        return;
    };
    let command = if steer && busy && !compacting {
        LiveCommand::Interject(message)
    } else {
        LiveCommand::Say(message)
    };
    let queued = busy && !steer;
    if send_live(world, thread, token, command)
        && queued
        && let Some(mut state) = world.get_mut::<ChatState>(panel)
    {
        state.note("Message queued for the next turn");
    }
}

fn notice(world: &mut World, panel: Entity, text: impl Into<String>) {
    if let Some(mut state) = world.get_mut::<ChatState>(panel) {
        state.error(text.into());
    }
}

/// Show a worker result in the panel that asked for it (or as a notification
/// when the panel is gone).
pub(crate) fn notify_panel(world: &mut World, thread: ThreadId, text: impl Into<String>) {
    let text = text.into();
    let panel = world
        .query::<(Entity, &CelesteChatPanel)>()
        .iter(world)
        .find(|(_, panel)| panel.thread_id == thread.get())
        .map(|(entity, _)| entity);
    if let Some(panel) = panel {
        notice(world, panel, text);
    } else {
        world.bedtime_mut().notify(Notification::warning(text));
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolState, split_line, tool_symbol};

    #[test]
    fn links_can_name_a_line_or_a_column() {
        assert_eq!(split_line("src/lib.rs"), ("src/lib.rs", None));
        assert_eq!(split_line("src/lib.rs:12"), ("src/lib.rs", Some(12)));
        assert_eq!(split_line("src/lib.rs:12:4"), ("src/lib.rs", Some(12)));
        assert_eq!(split_line("docs/a:b.md"), ("docs/a:b.md", None));
        assert_eq!(split_line("src/lib.rs:0"), ("src/lib.rs:0", None));
    }

    #[test]
    fn tool_symbols_match_the_cli() {
        assert_eq!(tool_symbol(ToolState::Running), "✧");
        assert_eq!(tool_symbol(ToolState::Reviewing), "◇");
        assert_eq!(tool_symbol(ToolState::Done), "✦");
        assert_eq!(tool_symbol(ToolState::Failed), "✕");
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::transcript_markdown;
    use bedtime::ui::egui;

    fn height_of(ui: &mut egui::Ui, text: &str) -> f32 {
        let before = ui.cursor().top();
        let mut view = transcript_markdown(text);
        let _ = view.show_themed(ui, &bedtime::ui::Theme::dark(), 4.0);
        ui.cursor().top() - before
    }

    #[test]
    fn transcript_markdown_wraps_paragraphs_code_and_tables() {
        let mut heights = Vec::new();
        let ctx = egui::Context::default();
        ctx.set_fonts(bedtime::ui::fonts::definitions());
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(220.0, 600.0), egui::Sense::hover());
            let mut outer = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            egui::ScrollArea::vertical()
                .id_salt("wrap-test-scroll")
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(&mut outer, |ui| {
                    ui.set_max_width(ui.available_width().max(1.0));
                    heights.push(height_of(
                        ui,
                        "A long paragraph that should wrap onto several lines inside a narrow chat transcript panel.",
                    ));
                    heights.push(height_of(
                        ui,
                        &format!("```\n{}\n```", "x".repeat(200)),
                    ));
                    heights.push(height_of(
                        ui,
                        "| a | b |\n|---|---|\n| a long cell that should wrap | another long cell that should wrap |",
                    ));
                });
        });
        output.textures_delta.clear();
        assert!(
            heights.iter().all(|height| *height > 40.0),
            "expected wrapped blocks, got {heights:?}"
        );
    }
}
