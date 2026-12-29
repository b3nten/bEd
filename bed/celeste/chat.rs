//! The chat panel: one Celeste thread, shown. Its saved fields name the
//! thread; the panel owns a [`ChatView`] and shares a [`ChatState`].
//! Drawing lends that state to a read-only system and queues [`ChatIntent`]s,
//! applied in the update system.
use std::path::{Path, PathBuf};

use crate::celeste::ambient;
use crate::celeste::attachments::{self, PendingAttachment};
use crate::celeste::commands::{self, SlashCommand};
use crate::celeste::list::CelestePanel;
use crate::celeste::models::{
    self, ModelPicker, PickerOutcome, PickerView, reasoning_label, short_name,
};
use crate::celeste::shader::{self, HaloTarget};
use crate::celeste::state::{
    ChatDialog, ChatIntent, ChatLink, ChatState, ChatView, CompactionRow, Entry, Notice,
    ReasoningRow, RowView, StatusRow, StatusState, ToolRow, WorkerReport, hidden_tool, one_line,
    tool_action,
};
use crate::celeste::timeline::{self, MarkerKind, MinimapMarker, TranscriptSegment, WorkBurst};
use crate::celeste::worker::{CelesteConnection, LiveCommand, Request, ServerStatus};
use bedtime::ui::{
    BuiltinIcon, Button, Card, Column, Floating, MenuItem, Row, Space, Spinner, Submenu, Text,
    TextArea, TextField, TextRole, Tip as _, Tone, UiContext, UiFrame, ViewUi, draw, egui,
    markdown::{MarkdownStyle, MarkdownView},
    theme,
};
use bedtime::workbench::persistence::ReflectPersist;
use bedtime::workbench::{
    Action, ActionHandler, ActionInvocation, ActionResult, BedtimeWorldExt as _, Clipboard,
    Handler, Notification, Panel, PathOptions, Placement, Root,
};
use bevy::prelude::*;
use celeste_client::{
    Approval, ApprovalMode, CancelScope, ThreadId, ThreadPermission, UpdateThread,
};

/// One chat thread, in a panel of its own.
///
/// Saved with the layout by the thread it shows; the thread and what's being
/// typed are runtime state, and a restored panel reattaches.
#[bedtime::ui::panel]
#[derive(Reflect, Default, Clone, PartialEq, Eq)]
#[reflect(Component, Default)]
#[reflect(Persist)]
#[require(
    ChatView,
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

/// Toggle Ask and Auto-review for the focused thread. Keep the existing action key.
pub struct ToggleAutoApprove;
impl Action for ToggleAutoApprove {
    const KEY: &'static str = "celeste.toggle_auto_approve";
    const LABEL: &'static str = "Toggle Tool Auto-review";
}

fn push_intent(
    world: &mut World,
    invocation: ActionInvocation,
    intent: ChatIntent,
) -> ActionResult {
    let panel = invocation.entity.ok_or("No focused chat panel")?;
    let mut state = world
        .get_mut::<ChatView>(panel)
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
    let state = world
        .get::<ChatLink>(panel)
        .and_then(|link| world.get::<ChatState>(link.0))
        .ok_or("No focused chat thread")?;
    push_intent(world, invocation, state.toggle_review())
}

impl Panel for CelesteChatPanel {
    const LABEL: &'static str = "Chat";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        draw::with_view(
            ui,
            world,
            context,
            panel,
            |view: &mut ChatView| view,
            draw_chat,
        );
    }
}

/// The pure drawing system for [`CelesteChatPanel`].
fn draw_chat(
    ViewUi {
        ui,
        entity: panel,
        view: local,
        context,
    }: ViewUi<ChatView>,
    panels: Query<(&CelesteChatPanel, &ChatLink)>,
    threads: Query<&ChatState>,
    presentations: Query<&bedtime::workbench::PanelPresentation>,
    halos: Query<&HaloTarget>,
    connection: Option<Res<CelesteConnection>>,
    root: Option<Res<Root>>,
) {
    let Ok((saved, link)) = panels.get(panel) else {
        return;
    };
    let Ok(state) = threads.get(link.0) else {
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
    // Leave ordinary document drops to the workspace. During a drag the OS may
    // not disclose a path until release, so allow the preview in that case.
    let image_path = |path: &Path| {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ["png", "jpg", "jpeg", "jfif", "gif", "webp"]
                    .iter()
                    .any(|suffix| ext.eq_ignore_ascii_case(suffix))
            })
    };
    let dragging = pointer_in_panel
        && ui.input(|i| {
            i.raw
                .hovered_files
                .iter()
                .any(|file| file.path.as_deref().is_none_or(image_path))
        });
    if pointer_in_panel {
        let mut images = Vec::new();
        // For mixed drops, leave the other files in the layout's input.
        let remaining = ui.input_mut(|i| {
            i.raw.dropped_files.retain(|file| {
                if image_path(file.path()) {
                    images.push(file.path().to_owned());
                    false
                } else {
                    true
                }
            });
            !i.raw.dropped_files.is_empty()
        });
        if !remaining && (dragging || !images.is_empty()) {
            bedtime::workbench::PanelFactoryPayload::reserve_for_content(ui.ctx());
        }
        if !images.is_empty() {
            local.intents.push(ChatIntent::AttachPaths(images));
        }
    }

    let scale = ui.ctx().pixels_per_point();
    let band_h = (panel_rect.height() * shader::HALO_HEIGHT_FRACTION).max(32.0);
    local.halo_band_px = UVec2::new(
        (panel_rect.width() * scale).ceil().max(64.0) as u32,
        (band_h * scale).ceil().max(32.0) as u32,
    );
    local.halo_scale = scale;

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            egui::Panel::bottom(egui::Id::new((panel, "celeste-chat-composer")))
                .show_separator_line(false)
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    draw_composer(ui, &context, panel, state, local, pointer_in_panel, &server);
                });

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    if let Ok(target) = halos.get(panel) {
                        shader::paint_halo_texture(ui, panel_rect, target);
                    }
                    let focused = presentations.get(panel).is_ok_and(|p| p.focused);
                    draw_transcript(ui, &context, panel, state, local, &server, &cwd, focused);
                });
        });

    {
        let mut frame = context.frame(ui);
        draw_bar(&mut frame, panel, state, local, saved, panel_rect);
    }

    if dragging {
        let palette = &context.theme.palette;
        let painter = ui
            .painter()
            .with_clip_rect(panel_rect.intersect(ui.clip_rect()));
        bedtime::ui::paint_drop_overlay(&painter, palette, panel_rect.shrink(3.0), 5.0);
        let label = painter.layout_no_wrap(
            "Drop images to attach".into(),
            egui::TextStyle::Body.resolve(ui.style()),
            theme::color(palette.text),
        );
        let badge = egui::Rect::from_center_size(
            panel_rect.center(),
            label.size() + egui::vec2(28.0, 18.0),
        );
        painter.rect(
            badge,
            7.0,
            theme::color(palette.surface),
            egui::Stroke::new(1.0, theme::color(palette.accent)),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            badge.min + egui::vec2(14.0, 9.0),
            label,
            theme::color(palette.text),
        );
    }
    if local.workers_open {
        draw_workers_modal(ui, panel, state, local);
    } else {
        draw_picker(ui, &context, panel, state, local, catalog, catalog_version);
    }
}

/// The floating bar over the chat: the thread menu, model and worker icons,
/// thread access controls, worker activity, context usage and the chat menu.
fn draw_bar(
    frame: &mut UiFrame<'_>,
    panel: Entity,
    state: &ChatState,
    local: &mut ChatView,
    saved: &CelesteChatPanel,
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

        // Model: opens the searchable model picker directly.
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
        if model_button.clicked() {
            local.intents.push(ChatIntent::OpenModelPicker);
        }

        // Worker: opens the searchable worker picker directly.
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
        if worker_button.clicked() {
            local.intents.push(ChatIntent::OpenWorkerPicker);
        }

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
            let workers =
                f.ui.add(Button::new(text).ghost().selected(local.workers_open));
            (&workers).tip("Show workers");
            if workers.clicked() {
                local.workers_open = !local.workers_open;
            }
        }

        // The chat menu: threads, thread access, compaction, status, workers,
        // reconnect and deletion.
        let more = f.floating_button(BuiltinIcon::Sliders, "More");
        egui::Popup::menu(&more)
            .style(theme::menu_style)
            .gap(Space::Xs.px(f.ui))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .show(|ui| {
                Submenu::new("Threads").show(ui, |ui| {
                    draw_thread_menu(ui, state, local, &title);
                });
                ui.add_enabled_ui(state.attached && !state.access_pending, |ui| {
                    Submenu::new(format!("Permission: {}", state.permission.label())).show(ui, |ui| {
                        for permission in ThreadPermission::ALL {
                            let current = state.permission == permission;
                            if ui.add(MenuItem::new(permission.label()).checked(current)).clicked() && !current {
                                local.intents.push(ChatIntent::UpdateAccess(UpdateThread { permission: Some(permission), approval: None }));
                            }
                        }
                    });
                    Submenu::new(format!("Approval: {}", state.approval.label())).show(ui, |ui| {
                        for approval in ApprovalMode::ALL {
                            let current = state.approval == approval;
                            let item = MenuItem::new(approval.label()).checked(current);
                            let response = ui.add(if approval == ApprovalMode::Yolo { item.danger() } else { item });
                            (&response).tip(match approval {
                                ApprovalMode::Ask => "Ask you when a tool needs approval.",
                                ApprovalMode::AutoReview => "Have Celeste review tool requests.",
                                ApprovalMode::Yolo => "Skip approval prompts and review. Unsandboxed commands may run with your privileges.",
                            });
                            if response.clicked() && !current {
                                local.intents.push(ChatIntent::UpdateAccess(UpdateThread { permission: None, approval: Some(approval) }));
                            }
                        }
                    });
                });
                ui.separator();
                if ui.add(MenuItem::new("Compact…")).clicked() {
                    local.compact_text.clear();
                    local.compact_open = true;
                }
                if ui.add(MenuItem::new("Status")).clicked() {
                    local.intents.push(ChatIntent::RequestStatus);
                }
                if ui.add(MenuItem::new("Workers")).clicked() {
                    local.workers_open = true;
                }
                if ui.add(MenuItem::new("Reconnect")).clicked() {
                    local.intents.push(ChatIntent::Reconnect);
                }
                ui.separator();
                if ui.add(MenuItem::new("Delete thread").danger()).clicked() {
                    local.intents.push(ChatIntent::DeleteThread);
                }
            });

        // Context halo ring sits at the end of the floating toolbar.
        let usage = state.context_label();
        let context_fill =
            ambient::context_ratio(&state.transcript.context, state.options.context_window);
        if (!usage.is_empty() || context_fill.is_some()) && rect.width() >= 200.0 {
            let ctx = f.context().clone();
            let ring_resp = ambient::paint_context_ring(f.ui, 14.0, context_fill, &ctx);
            let click =
                f.ui.interact(
                    ring_resp.rect.expand(3.0),
                    egui::Id::new((panel, "celeste-context-ring")),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let tip = match (usage.is_empty(), context_fill) {
                (false, Some(r)) => {
                    format!(
                        "Context: {usage} ({:.0}% full) · click to compact",
                        r * 100.0
                    )
                }
                (false, None) => format!("Context: {usage} · click to compact"),
                (true, Some(r)) => format!("Context: {:.0}% full · click to compact", r * 100.0),
                (true, None) => "Compact context".to_owned(),
            };
            (&click).tip(tip);
            if click.clicked() {
                local.compact_text.clear();
                local.compact_open = !local.compact_open;
            }
        }
    });
}

fn draw_thread_menu(ui: &mut egui::Ui, state: &ChatState, local: &mut ChatView, title: &str) {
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
            local.intents.push(ChatIntent::OpenThread(thread.id));
            close = true;
        }
    }
    if !threads.is_empty() {
        ui.separator();
    }
    if ui.add(MenuItem::new("New thread")).clicked() {
        local.intents.push(ChatIntent::NewThread);
        close = true;
    }
    if ui.add(MenuItem::new("Fork thread")).clicked() {
        local.intents.push(ChatIntent::Fork);
        close = true;
    }
    if ui.add(MenuItem::new("Rename…")).clicked() {
        local.dialog = Some(ChatDialog::Rename {
            text: title.to_owned(),
        });
        close = true;
    }
    if Some(current) != main && ui.add(MenuItem::new("Make main thread")).clicked() {
        local.intents.push(ChatIntent::PromoteThread);
        close = true;
    }
    if ui.add(MenuItem::new("Refresh threads")).clicked() {
        local.intents.push(ChatIntent::RefreshThreads);
        close = true;
    }
    ui.separator();
    if ui.add(MenuItem::new("Sessions")).clicked() {
        local.intents.push(ChatIntent::OpenSessions);
        close = true;
    }
    if close {
        egui::Popup::close_all(ui.ctx());
    }
}

/// Models (or worker models) as submenus of their reasoning levels.
fn draw_composer(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    state: &ChatState,
    local: &mut ChatView,
    pointer_in_panel: bool,
    _server: &ServerStatus,
) {
    // Docked inline trays directly above the composer deck (no modals).
    draw_approval_tray(ui, panel, state, local);
    draw_compact_tray(ui, panel, local);
    draw_dialog_tray(ui, panel, local);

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
                            local.intents.push(ChatIntent::DropQueued(pending.id));
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let kind = match pending.kind {
                                celeste_client::PendingKind::Say => "Queued",
                                celeste_client::PendingKind::Interject => "Steer",
                            };
                            ui.add(Text::small(kind).tone(Tone::Accent));
                            ui.add(
                                Text::small(one_line(&pending.text).unwrap_or_default())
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

    let picker_open = local.picker.is_some() || local.workers_open;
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
    if paste_image && !picker_open {
        local.intents.push(ChatIntent::PasteClipboardImage);
    }

    let slash_query = (!picker_open)
        .then(|| commands::active_query(&local.input).map(str::to_owned))
        .flatten();
    let slash_matches = slash_query
        .as_deref()
        .map(commands::filter)
        .unwrap_or_default();
    let slash_open = !slash_matches.is_empty();
    let mut run_slash: Option<(SlashCommand, String)> = None;

    if slash_open && has_focus {
        ui.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                local.slash_selected = (local.slash_selected + 1) % slash_matches.len();
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                local.slash_selected = if local.slash_selected == 0 {
                    slash_matches.len() - 1
                } else {
                    local.slash_selected - 1
                };
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                local.input.clear();
                local.slash_selected = 0;
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Tab) {
                let idx = local.slash_selected.min(slash_matches.len() - 1);
                run_slash = Some((slash_matches[idx].command, String::new()));
            }
        });
    }

    if let Some(query) = slash_query.as_deref()
        && slash_open
    {
        if let Some(cmd) = commands::draw_slash_menu(ui, panel, query, &mut local.slash_selected) {
            run_slash = Some((cmd, String::new()));
        }
        ui.add_space(Space::Xs.px(ui));
    }

    let (enter, cmd_enter) = if has_focus && !picker_open {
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

    if enter && run_slash.is_none() {
        if slash_open {
            let idx = local.slash_selected.min(slash_matches.len() - 1);
            run_slash = Some((slash_matches[idx].command, String::new()));
        } else if let Some((cmd, args)) = commands::match_exact(&local.input) {
            run_slash = Some((cmd, args.to_owned()));
        }
    }

    if let Some((cmd, args)) = run_slash {
        execute_slash_command(state, local, cmd, args);
    }

    let hint = if state.compacting {
        "Queue a message for after compaction… (Enter to queue)"
    } else if state.running {
        "Steer the running turn… (Enter steers, Cmd/Ctrl+Enter queues)"
    } else {
        "Message Celeste… (/ for commands, Enter sends, Shift+Enter newline)"
    };

    let has_payload = !local.input.trim().is_empty() || !local.attachments.is_empty();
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
        local.intents.push(ChatIntent::Submit { steer });
    }

    let palette = &context.theme.palette;
    let border_color = if !state.approvals.is_empty() {
        theme::color(palette.warning)
    } else if has_focus {
        theme::color(palette.accent)
    } else {
        theme::color(palette.border)
    };

    let mut primary_clicked = false;
    egui::Frame::NONE
        .fill(theme::color(palette.surface))
        .stroke(egui::Stroke::new(1.0, border_color))
        .corner_radius(context.metrics.rounding)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            if !local.attachments.is_empty() {
                let items: Vec<AttachmentChip<'_>> = local
                    .attachments
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let label = item.label();
                        AttachmentChip {
                            short: label.clone(),
                            tooltip: label,
                            tex_id: egui::Id::new((
                                panel,
                                "celeste-pending-thumb",
                                index,
                                item.attachment.data.len(),
                            )),
                            attachment: &item.attachment,
                        }
                    })
                    .collect();
                if let Some(index) = draw_attachment_chips(ui, palette, &items, true) {
                    local.attachments.remove(index);
                }
                ui.add_space(Space::Xs.px(ui));
            }

            egui::ScrollArea::vertical()
                .id_salt((panel, "celeste-prompt-scroll"))
                .max_height(160.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(
                        TextArea::new(&mut local.input)
                            .id(input_id)
                            .hint(hint)
                            .label("Prompt")
                            .rows(2)
                            .plain()
                            .fill_width(),
                    );
                });

            ui.add_space(Space::Xs.px(ui));

            // Slim bottom toolbar integrated inside the composer deck.
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let primary = ui.add_enabled(can_send, Button::new(primary_label).primary());
                    if primary_steer {
                        (&primary).tip("Guide the running turn (Enter)");
                    }
                    if primary.clicked() {
                        primary_clicked = true;
                    }

                    if state.running && !state.compacting {
                        let queue = ui.add_enabled(can_send, Button::new("Queue").ghost());
                        (&queue).tip("Queue this message for the next turn (Cmd/Ctrl+Enter)");
                        if queue.clicked() {
                            local.intents.push(ChatIntent::Submit { steer: false });
                        }
                    }

                    if state.busy() {
                        if ui.add(Button::new("Stop").danger()).clicked() {
                            local.intents.push(ChatIntent::Stop);
                        }
                    }

                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if let Some(phase) = ambient::live_phase(state) {
                            let color = ambient::mood_glyph_color(phase.mood, context);
                            ambient::paint_celestial_spinner(ui, 14.0, color);
                            ui.add(Text::small(phase.label).color(color));
                        } else if state.retryable && state.pending.is_empty() {
                            let retry = ui.add(Button::new("Retry").ghost());
                            (&retry).tip("Resume the last interrupted turn");
                            if retry.clicked() {
                                local.intents.push(ChatIntent::Retry);
                            }
                        } else if !state.attached {
                            if let Some(error) = &state.attach_error {
                                ui.add(Text::small(error).tone(Tone::Warning).truncate());
                            }
                        }
                    });
                });
            });
        });

    if primary_clicked {
        local.intents.push(ChatIntent::Submit {
            steer: primary_steer,
        });
    }
}

fn draw_transcript(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    state: &ChatState,
    local: &mut ChatView,
    server: &ServerStatus,
    cwd: &Path,
    focused: bool,
) {
    if let ServerStatus::Error(error) = server {
        Card::new().tone(Tone::Warning).fill_width().show(ui, |ui| {
            ui.add(Text::new("Couldn't reach the Celeste server.").strong());
            ui.add(Text::small(error).wrap());
            ui.add_space(Space::Xs.px(ui));
            if ui.add(Button::new("Retry")).clicked() {
                local.intents.push(ChatIntent::RetryServer);
            }
        });
        ui.add_space(Space::Sm.px(ui));
    }
    if let Some(error) = &state.attach_error {
        Card::new().tone(Tone::Warning).fill_width().show(ui, |ui| {
            ui.add(Text::new("This chat is offline.").strong());
            ui.add(Text::small(error).wrap());
            ui.add_space(Space::Xs.px(ui));
            if ui.add(Button::new("Reconnect")).clicked() {
                local.intents.push(ChatIntent::Reconnect);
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

    if state.attached && !state.attaching && local.snapshot != Some(state.token) {
        local.snapshot = Some(state.token);
        local.rows.clear();
        local.burst_overrides.clear();
        local.minimap.clear();
        local.scroll_to_bottom = true;
    }
    let scroll_to_bottom = std::mem::take(&mut local.scroll_to_bottom);

    let pending_scroll = local.minimap.pending_scroll_y.take();
    let rail_width = timeline::MINIMAP_WIDTH + 4.0;
    let full_rect = ui.available_rect_before_wrap();
    let show_minimap = state.transcript.entries.len() >= 6 && full_rect.width() > rail_width;
    let scroll_rect = if show_minimap {
        egui::Rect::from_min_max(
            full_rect.min,
            egui::pos2(full_rect.right() - rail_width, full_rect.bottom()),
        )
    } else {
        full_rect
    };

    let scroll_bar_visibility = if show_minimap {
        egui::scroll_area::ScrollBarVisibility::AlwaysHidden
    } else {
        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
    };
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt((panel, "celeste-transcript"))
        .auto_shrink([false, false])
        .scroll_bar_visibility(scroll_bar_visibility)
        .stick_to_bottom(pending_scroll.is_none());
    if let Some(y) = pending_scroll {
        scroll = scroll.vertical_scroll_offset(y);
    } else if scroll_to_bottom && local.last_max_scroll > 0.0 {
        scroll = scroll.vertical_scroll_offset(local.last_max_scroll);
    }

    let mut messages = Vec::new();
    let nav_id = egui::Id::new((panel, "message-navigation"));
    let can_navigate = focused
        && ui.is_enabled()
        && !local.workers_open
        && local.picker.is_none()
        && !egui::Popup::is_any_open(ui.ctx())
        && !ui.ctx().egui_wants_keyboard_input();
    let direction = if can_navigate {
        ui.input_mut(|i| {
            if !i.modifiers.is_none() {
                return 0;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                -1
            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                1
            } else {
                0
            }
        })
    } else {
        0
    };
    if !can_navigate
        || scroll_to_bottom
        || pending_scroll.is_some()
        || ui.input(|i| {
            i.pointer.any_pressed()
                || i.raw
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::MouseWheel { .. }))
        })
    {
        ui.ctx().data_mut(|d| d.remove::<usize>(nav_id));
    }
    let mut markers: Vec<MinimapMarker> = Vec::new();
    let output = ui
        .scope_builder(egui::UiBuilder::new().max_rect(scroll_rect), |ui| {
            scroll.show(ui, |ui| {
                let content_top = ui.cursor().top();
                ui.set_max_width(ui.available_width().max(1.0));
                ui.spacing_mut().item_spacing.y = 2.0;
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

                let segments = timeline::group_entries(
                    &state.transcript.entries,
                    state.running,
                    state.transcript.pending_reasoning,
                );
                let mut prev_kind: Option<SegmentSpacingKind> = None;
                for segment in segments {
                    let kind = match &segment {
                        TranscriptSegment::Burst(_) => SegmentSpacingKind::Burst,
                        TranscriptSegment::Single(index) => {
                            spacing_kind(&state.transcript.entries[*index])
                        }
                    };
                    if let Some(prev) = prev_kind {
                        let gap = segment_gap(prev, kind);
                        if gap > 0.0 {
                            ui.add_space(gap);
                        }
                    }
                    prev_kind = Some(kind);

                    match segment {
                        TranscriptSegment::Single(index) => {
                            let y_min = ui.cursor().top() - content_top;
                            let entry = &state.transcript.entries[index];
                            draw_entry(ui, context, index, entry, cwd, local);
                            let y_max = ui.cursor().top() - content_top;
                            if matches!(entry, Entry::User { .. } | Entry::Assistant { .. }) {
                                messages.push((index, y_min, y_max));
                            }
                            if let Some(marker) = entry_marker(entry, y_min, y_max) {
                                markers.push(marker);
                            }
                        }
                        TranscriptSegment::Burst(burst) => {
                            let expanded = local
                                .burst_overrides
                                .get(&burst.start)
                                .copied()
                                .unwrap_or(burst.active);
                            let y_min = ui.cursor().top() - content_top;
                            if draw_burst(
                                ui,
                                context,
                                &burst,
                                expanded,
                                &state.transcript.entries,
                                cwd,
                                local,
                            ) {
                                local.burst_overrides.insert(burst.start, !expanded);
                            }
                            let y_max = ui.cursor().top() - content_top;
                            if burst.failed > 0 || burst.edits > 0 {
                                let kind = if burst.failed > 0 {
                                    MarkerKind::Failure
                                } else {
                                    MarkerKind::Edit
                                };
                                markers.push(MinimapMarker {
                                    y_min,
                                    y_max,
                                    kind,
                                    preview: burst.plain_summary(),
                                });
                            }
                        }
                    }
                }

                let streaming = state
                    .transcript
                    .streaming
                    .trim_matches(['\r', '\n'])
                    .to_owned();
                if !streaming.is_empty() {
                    if let Some(prev) = prev_kind {
                        let gap = segment_gap(prev, SegmentSpacingKind::Assistant);
                        if gap > 0.0 {
                            ui.add_space(gap);
                        }
                    }
                    let start = ui.cursor().top() - content_top;
                    let mut view = transcript_markdown(&streaming);
                    let mut dummy_copy = false;
                    let _ = draw_celeste_block(ui, context, false, &mut dummy_copy, |ui| {
                        ui.push_id((panel, "celeste-streaming"), |ui| {
                            if let Some(link) = show_markdown(ui, context, &mut view, context.theme)
                            {
                                local.intents.push(ChatIntent::OpenLink(link));
                            }
                        });
                    });
                    messages.push((
                        state.transcript.entries.len(),
                        start,
                        ui.cursor().top() - content_top,
                    ));
                }
                let mut selected = ui.ctx().data(|d| d.get_temp::<usize>(nav_id));
                if direction != 0 && !messages.is_empty() {
                    let top = ui.clip_rect().top() - content_top;
                    let current = messages
                        .iter()
                        .position(|(index, _, _)| Some(*index) == selected);
                    let next = message_target(&messages, current, top, direction);
                    let (index, y, _) = messages[next];
                    selected = Some(index);
                    ui.ctx().data_mut(|d| d.insert_temp(nav_id, index));
                    ui.scroll_to_rect(
                        egui::Rect::from_min_size(
                            egui::pos2(ui.min_rect().left(), content_top + y),
                            egui::Vec2::splat(1.0),
                        ),
                        Some(egui::Align::TOP),
                    );
                }
                if let Some((_, y, end)) = messages
                    .iter()
                    .find(|(index, _, _)| Some(*index) == selected)
                {
                    let bounds = egui::Rect::from_min_max(
                        egui::pos2(ui.min_rect().left(), content_top + y),
                        egui::pos2(ui.min_rect().right(), content_top + end - 2.0),
                    );
                    ui.painter().rect_stroke(
                        bounds,
                        context.metrics.rounding,
                        egui::Stroke::new(
                            1.0,
                            theme::color(context.theme.palette.accent).gamma_multiply(0.65),
                        ),
                        egui::StrokeKind::Inside,
                    );
                }
                if scroll_to_bottom && pending_scroll.is_none() {
                    ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                }
            })
        })
        .inner;

    let max_scroll = (output.content_size.y - output.inner_rect.height()).max(0.0);
    local.last_max_scroll = max_scroll;
    local.scrolled_up =
        !scroll_to_bottom && max_scroll > 24.0 && (max_scroll - output.state.offset.y) > 48.0;

    if show_minimap {
        local.minimap.markers = markers;
        local.minimap.content_height = output.content_size.y;
        local.minimap.viewport_height = output.inner_rect.height();
        local.minimap.scroll_offset = output.state.offset.y;
        let rail_rect = egui::Rect::from_min_max(
            egui::pos2(
                full_rect.right() - timeline::MINIMAP_WIDTH,
                output.inner_rect.top(),
            ),
            egui::pos2(full_rect.right(), output.inner_rect.bottom()),
        );
        timeline::draw_minimap_rail(ui, rail_rect, context, &mut local.minimap);
    } else {
        local.minimap.clear();
    }

    // Floating jump-to-bottom button when scrolled up.
    if local.scrolled_up {
        let live = state.running || !state.transcript.streaming.trim().is_empty();
        let palette = &context.theme.palette;
        let fg_color = if live {
            theme::color(palette.terminal[5])
        } else {
            theme::color(palette.text).gamma_multiply(0.85)
        };
        let border_color = if live {
            theme::color(palette.terminal[5]).gamma_multiply(0.65)
        } else {
            theme::color(palette.border)
        };
        let right_edge = if show_minimap {
            full_rect.right() - rail_width - 10.0
        } else {
            full_rect.right() - 12.0
        };
        let pill_w = if live { 114.0 } else { 28.0 };
        let pill_h = 28.0;
        let pill_rect = egui::Rect::from_min_size(
            egui::pos2(
                (right_edge - pill_w).max(full_rect.left() + 8.0),
                (output.inner_rect.bottom() - pill_h - 10.0).max(output.inner_rect.top()),
            ),
            egui::vec2(pill_w, pill_h),
        );
        let pill_id = egui::Id::new((panel, "celeste-scroll-bottom"));
        let resp = ui
            .interact(pill_rect, pill_id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let fill = if resp.hovered() {
            theme::color(palette.surface)
        } else {
            theme::color(palette.surface).gamma_multiply(0.92)
        };
        let painter = ui.painter();
        painter.rect(
            pill_rect,
            14.0,
            fill,
            egui::Stroke::new(1.0, border_color),
            egui::StrokeKind::Inside,
        );

        // Crisp vector down-chevron (with stem) instead of a raw font glyph.
        let icon_center = if live {
            egui::pos2(pill_rect.left() + 14.0, pill_rect.center().y)
        } else {
            pill_rect.center()
        };
        let stroke = egui::Stroke::new(1.5, fg_color);
        painter.line_segment(
            [
                egui::pos2(icon_center.x, icon_center.y - 4.5),
                egui::pos2(icon_center.x, icon_center.y + 3.5),
            ],
            stroke,
        );
        painter.add(egui::Shape::line(
            vec![
                egui::pos2(icon_center.x - 3.8, icon_center.y + 0.5),
                egui::pos2(icon_center.x, icon_center.y + 4.3),
                egui::pos2(icon_center.x + 3.8, icon_center.y + 0.5),
            ],
            stroke,
        ));
        if live {
            painter.text(
                egui::pos2(pill_rect.left() + 24.0, pill_rect.center().y),
                egui::Align2::LEFT_CENTER,
                "New activity",
                egui::FontId::proportional(TextRole::Small.size(ui)),
                fg_color,
            );
        }

        (&resp).tip("Jump to latest");
        if resp.clicked() {
            local.scroll_to_bottom = true;
        }
    }
}

// Keep the keyboard cursor independent of scroll animation and bottom clamping.
fn message_target(
    messages: &[(usize, f32, f32)],
    current: Option<usize>,
    top: f32,
    direction: isize,
) -> usize {
    if let Some(index) = current {
        return index
            .saturating_add_signed(direction)
            .min(messages.len() - 1);
    }
    if direction < 0 {
        messages
            .iter()
            .rposition(|(_, y, _)| *y < top - 2.0)
            .unwrap_or(0)
    } else {
        messages
            .iter()
            .position(|(_, y, _)| *y > top + 2.0)
            .unwrap_or(messages.len() - 1)
    }
}

fn draw_entry(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    entry: &Entry,
    cwd: &Path,
    local: &mut ChatView,
) {
    let intents = &mut local.intents;
    let row_view = local.rows.entry(index).or_insert_with(|| RowView {
        expanded: matches!(entry, Entry::Subagent(report) if report.initially_expanded),
        ..Default::default()
    });
    match entry {
        Entry::User { text, attachments } => {
            let palette = &context.theme.palette;
            let fill = theme::color(palette.surface).gamma_multiply(0.72);
            let rail = theme::color(palette.accent).gamma_multiply(0.85);
            let hover_id = ui.id().with(("celeste-user-hover", index));
            let was_hovered = ui
                .ctx()
                .data(|data| data.get_temp::<bool>(hover_id).unwrap_or(false));
            let mut copy_clicked = false;
            let block_rect = draw_message_block(ui, context, fill, rail, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if was_hovered
                            && !text.is_empty()
                            && ui.add(Button::new("Copy").ghost()).clicked()
                        {
                            copy_clicked = true;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                Text::small("You")
                                    .color(theme::color(palette.accent))
                                    .strong(),
                            );
                        });
                    });
                });
                if !text.is_empty() {
                    ui.add_space(4.0);
                    ui.add(Text::new(text.as_str()).wrap().selectable());
                }
                if !attachments.is_empty() {
                    ui.add_space(6.0);
                    let items: Vec<AttachmentChip<'_>> = attachments
                        .iter()
                        .enumerate()
                        .map(|(att_idx, item)| {
                            let short = item
                                .label
                                .split(" · ")
                                .next()
                                .unwrap_or(&item.label)
                                .to_owned();
                            AttachmentChip {
                                short,
                                tooltip: item.label.clone(),
                                tex_id: egui::Id::new(("celeste-user-thumb", index, att_idx)),
                                attachment: &item.attachment,
                            }
                        })
                        .collect();
                    let _ = draw_attachment_chips(ui, palette, &items, false);
                }
            });
            let hovered = ui
                .ctx()
                .pointer_hover_pos()
                .is_some_and(|pos| block_rect.contains(pos));
            ui.ctx()
                .data_mut(|data| data.insert_temp(hover_id, hovered));
            if copy_clicked {
                intents.push(ChatIntent::CopyText(text.clone()));
            }
        }
        Entry::Assistant { text } => {
            let hover_id = ui.id().with(("celeste-assistant-hover", index));
            let was_hovered = ui
                .ctx()
                .data(|data| data.get_temp::<bool>(hover_id).unwrap_or(false));
            let mut copy_clicked = false;
            let view = row_view
                .markdown
                .get_or_insert_with(|| transcript_markdown(text));
            let block_rect = draw_celeste_block(
                ui,
                context,
                was_hovered && !text.is_empty(),
                &mut copy_clicked,
                |ui| {
                    ui.push_id(("celeste-md", index), |ui| {
                        if let Some(link) = show_markdown(ui, context, view, context.theme) {
                            intents.push(ChatIntent::OpenLink(link));
                        }
                    });
                },
            );
            let hovered = ui
                .ctx()
                .pointer_hover_pos()
                .is_some_and(|pos| block_rect.contains(pos));
            ui.ctx()
                .data_mut(|data| data.insert_temp(hover_id, hovered));
            if copy_clicked {
                intents.push(ChatIntent::CopyText(text.clone()));
            }
        }
        Entry::Subagent(report) => {
            draw_worker_report(ui, context, index, row_view, report, intents)
        }
        Entry::Reasoning(row) => draw_reasoning(ui, context, index, row_view, row),
        Entry::Tool(tool) => draw_tool(ui, context, index, row_view, tool, cwd, intents),
        Entry::Compaction(row) => draw_compaction(ui, context, index, row_view, row),
        Entry::Status(row) => draw_status(ui, context, row),
    }
}

/// A work burst: one summary header that expands to its indented entries with
/// a vertical timeline spine. Returns whether the header was clicked.
fn draw_burst(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    burst: &WorkBurst,
    expanded: bool,
    entries: &[Entry],
    cwd: &Path,
    local: &mut ChatView,
) -> bool {
    let colors = TranscriptColors::new(context);
    let palette = &context.theme.palette;
    let total_steps = burst.edits
        + burst.reads
        + burst.commands
        + burst.searches
        + burst.other_tools
        + burst.thoughts;
    let chevron = if expanded { "▾" } else { "▸" };

    // Compact disclosure pill when collapsed; unified container encompassing the
    // header and all entries when expanded.
    let id = ui.id().with(("celeste-burst-hdr", burst.start));
    let prev_hovered = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(id).unwrap_or(false));
    let bg = if expanded {
        theme::color(palette.surface).gamma_multiply(0.45)
    } else if prev_hovered {
        theme::color(palette.surface)
    } else {
        theme::color(palette.surface).gamma_multiply(0.55)
    };
    let stroke_color = if burst.active {
        colors.lavender.gamma_multiply(0.42)
    } else if prev_hovered {
        theme::color(palette.border)
    } else {
        theme::color(palette.border).gamma_multiply(0.45)
    };

    let mut header_rect = egui::Rect::NOTHING;
    let mut files_rect = egui::Rect::NOTHING;
    let progress =
        bedtime::ui::animate_expansion(ui.ctx(), id.with("open"), expanded, context.motion);
    let inner_margin = egui::Margin::symmetric(8, 3);

    egui::Frame::NONE
        .fill(bg)
        .stroke(egui::Stroke::new(1.0, stroke_color))
        .corner_radius(context.metrics.rounding)
        .inner_margin(inner_margin)
        .show(ui, |ui| {
            let hdr = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                ui.add(Text::new(chevron).color(colors.dim));
                if burst.active {
                    ambient::paint_celestial_spinner(ui, 12.0, colors.lavender);
                } else if burst.failed > 0 {
                    ui.add(Text::new("✕").color(colors.rose));
                } else {
                    let star_color = if burst.edits > 0 {
                        colors.mint
                    } else {
                        colors.dim
                    };
                    ui.add(Text::new("✦").color(star_color));
                }

                // Proportional DNA telemetry bar: visual fingerprint of the burst.
                paint_burst_dna_bar(ui, burst, &colors, palette);

                // Ultra-terse headline counters only; `N files` opens a quick-jump popover.
                if !burst.touched_paths.is_empty() {
                    let n = burst.touched_paths.len();
                    let noun = if n == 1 { "file" } else { "files" };
                    let files_btn = ui.add(
                        Text::small(format!("{n} {noun}"))
                            .color(colors.mint)
                            .clickable(),
                    );
                    files_rect = files_btn.rect;
                    (&files_btn).tip("Open edited files");
                    egui::Popup::menu(&files_btn)
                        .style(theme::menu_style)
                        .gap(Space::Xs.px(ui))
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                        .show(|ui| {
                            for raw_path in &burst.touched_paths {
                                let display = relative_display(cwd, Path::new(raw_path));
                                if ui.add(MenuItem::new(display)).clicked() {
                                    local.intents.push(ChatIntent::OpenFile {
                                        path: PathBuf::from(raw_path),
                                        line: None,
                                    });
                                }
                            }
                        });
                } else {
                    ui.add(Text::small(format!("{total_steps} steps")).color(colors.dim));
                }
                if burst.failed > 0 {
                    ui.add(Text::small(format!("{} failed", burst.failed)).color(colors.rose));
                }
            });
            header_rect = hdr.response.rect;

            reveal(ui, id, progress, |ui| {
                ui.set_width(ui.available_width());
                ui.add_space(4.0);
                let sep_y = ui.cursor().top();
                let sep_rect = ui.available_rect_before_wrap();
                ui.painter().line_segment(
                    [
                        egui::pos2(sep_rect.left(), sep_y),
                        egui::pos2(sep_rect.right(), sep_y),
                    ],
                    egui::Stroke::new(1.0, theme::color(palette.border).gamma_multiply(0.45)),
                );
                ui.add_space(4.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                for index in burst.start..burst.end {
                    draw_entry(ui, context, index, &entries[index], cwd, local);
                }
            });
        });

    let over_files = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| files_rect.contains(pos));
    let response = ui
        .interact(
            header_rect.expand2(egui::vec2(4.0, 2.0)),
            id,
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.ctx()
        .data_mut(|data| data.insert_temp(id, response.hovered()));

    // Tooltip carries the full breakdown + touched paths (unless hovering the files button itself).
    if !over_files {
        let mut tip = burst.plain_summary();
        if !burst.touched_paths.is_empty() {
            let paths = burst
                .touched_paths
                .iter()
                .map(|path| relative_display(cwd, Path::new(path)))
                .collect::<Vec<_>>()
                .join("\n");
            if !tip.is_empty() {
                tip.push_str("\n\n");
            }
            tip.push_str(&paths);
        }
        if !tip.is_empty() {
            (&response).tip(tip);
        }
    }

    response.clicked() && !over_files
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SegmentSpacingKind {
    User,
    Assistant,
    Burst,
    Block,
    Row,
}

fn spacing_kind(entry: &Entry) -> SegmentSpacingKind {
    match entry {
        Entry::User { .. } => SegmentSpacingKind::User,
        Entry::Assistant { .. } => SegmentSpacingKind::Assistant,
        Entry::Status(StatusRow {
            state: StatusState::Report(_),
            ..
        })
        | Entry::Compaction(_)
        | Entry::Subagent(_) => SegmentSpacingKind::Block,
        Entry::Tool(_) | Entry::Reasoning(_) | Entry::Status(_) => SegmentSpacingKind::Row,
    }
}

/// Uniform vertical rhythm between transcript segments (on top of `item_spacing.y = 2.0`).
fn segment_gap(prev: SegmentSpacingKind, next: SegmentSpacingKind) -> f32 {
    match (prev, next) {
        (SegmentSpacingKind::Row, SegmentSpacingKind::Row) => 0.0,
        (SegmentSpacingKind::Burst, SegmentSpacingKind::Assistant) => 6.0,
        _ => 10.0,
    }
}

/// Execute a composer `/` slash command, clearing the prompt input.
fn execute_slash_command(state: &ChatState, local: &mut ChatView, cmd: SlashCommand, args: String) {
    local.input.clear();
    local.slash_selected = 0;
    match cmd {
        SlashCommand::Model => local.intents.push(ChatIntent::OpenModelPicker),
        SlashCommand::Worker => local.intents.push(ChatIntent::OpenWorkerPicker),
        SlashCommand::Compact => {
            if args.is_empty() {
                local.compact_text.clear();
                local.compact_open = true;
            } else {
                local.intents.push(ChatIntent::Compact(args));
            }
        }
        SlashCommand::Status => local.intents.push(ChatIntent::RequestStatus),
        SlashCommand::Workers => local.workers_open = !local.workers_open,
        SlashCommand::AutoApprove => {
            local.intents.push(state.toggle_review());
        }
        SlashCommand::Fork => local.intents.push(ChatIntent::Fork),
        SlashCommand::New => local.intents.push(ChatIntent::NewChat),
        SlashCommand::Reconnect => local.intents.push(ChatIntent::Reconnect),
    }
}

/// Shared editorial message block used by both `You` and `Celeste` messages so
/// they align cleanly to the same column while differentiating by rail & tint.
fn draw_message_block(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    fill: egui::Color32,
    rail_color: egui::Color32,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Rect {
    let frame = egui::Frame::NONE
        .fill(fill)
        .corner_radius(context.metrics.rounding)
        .inner_margin(egui::Margin {
            left: 14,
            right: 12,
            top: 7,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    let rect = frame.response.rect;
    let rail = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 1.0, rect.top() + 5.0),
        egui::pos2(rect.left() + 3.5, rect.bottom() - 5.0),
    );
    ui.painter().rect_filled(rail, 1.25, rail_color);
    rect
}

/// Editorial "✦ Celeste" message container matching `You` messages with a
/// softer angelcore lavender rail and subtle surface tint.
fn draw_celeste_block(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    show_copy: bool,
    copy_clicked: &mut bool,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Rect {
    let colors = TranscriptColors::new(context);
    let fill = theme::color(context.theme.palette.surface).gamma_multiply(0.36);
    let rail = colors.lavender.gamma_multiply(0.80);
    draw_message_block(ui, context, fill, rail, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if show_copy && ui.add(Button::new("Copy").ghost()).clicked() {
                    *copy_clicked = true;
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.add(Text::small("✦").color(colors.lavender));
                    ui.add(Text::small("Celeste").color(colors.lavender).strong());
                });
            });
        });
        ui.add_space(4.0);
        add(ui);
    })
}

struct AttachmentChip<'a> {
    short: String,
    tooltip: String,
    tex_id: egui::Id,
    attachment: &'a celeste_core::Attachment,
}

/// Partition chip widths into wrapped rows that stay within `max_width`.
fn pack_chip_rows(widths: &[f32], max_width: f32, gap: f32) -> Vec<std::ops::Range<usize>> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut row_w = 0.0_f32;
    for (idx, &w) in widths.iter().enumerate() {
        let clamped = w.min(max_width);
        let needed = if idx == start { clamped } else { gap + clamped };
        if idx > start && row_w + needed > max_width {
            rows.push(start..idx);
            start = idx;
            row_w = clamped;
        } else {
            row_w += needed;
        }
    }
    if start < widths.len() {
        rows.push(start..widths.len());
    }
    rows
}

/// Render attachment chips wrapped cleanly across multiple rows without
/// overflowing the composer or user message card. Returns the removed index
/// when `removable` is true and a chip's close button is clicked.
fn draw_attachment_chips(
    ui: &mut egui::Ui,
    palette: &bedtime::ui::theme::Palette,
    chips: &[AttachmentChip<'_>],
    removable: bool,
) -> Option<usize> {
    if chips.is_empty() {
        return None;
    }
    let gap = Space::Xs.px(ui);
    let max_width = ui.available_width().max(80.0);
    let pad_x = if removable { 6.0 } else { 5.0 };
    let pad_y = if removable { 3 } else { 2 };
    let close_w = if removable {
        Button::icon_only(BuiltinIcon::Close, "Remove attachment")
            .ghost()
            .width_in(ui)
    } else {
        0.0
    };
    let font = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Small)
        .cloned()
        .unwrap_or_else(|| egui::FontId::proportional(TextRole::Small.size(ui)));
    let muted = theme::color(palette.muted);

    let widths: Vec<f32> = chips
        .iter()
        .map(|chip| {
            let text_w = ui
                .painter()
                .layout_no_wrap(chip.short.clone(), font.clone(), muted)
                .size()
                .x;
            let thumb_w = if chip.attachment.media_type.starts_with("image/") {
                16.0 + gap
            } else {
                0.0
            };
            let remove_w = if removable { close_w + gap } else { 0.0 };
            (pad_x * 2.0 + thumb_w + text_w + remove_w + 4.0).min(max_width)
        })
        .collect();

    let rows = pack_chip_rows(&widths, max_width, gap);
    let fill = theme::color(palette.border).gamma_multiply(if removable { 0.38 } else { 0.42 });
    let rounding = if removable { 5.0 } else { 4.0 };
    let mut removed = None;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = gap;
        for range in rows {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for idx in range {
                    let chip = &chips[idx];
                    let has_thumb = chip.attachment.media_type.starts_with("image/");
                    let overhead = pad_x * 2.0
                        + if has_thumb { 16.0 + gap } else { 0.0 }
                        + if removable { close_w + gap } else { 0.0 };
                    let text_max = (max_width - overhead).max(24.0);
                    let resp = egui::Frame::NONE
                        .fill(fill)
                        .corner_radius(rounding)
                        .inner_margin(egui::Margin::symmetric(pad_x as i8, pad_y))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                paint_attachment_thumb(ui, chip.tex_id, chip.attachment);
                                ui.scope(|ui| {
                                    ui.set_max_width(text_max);
                                    ui.add(Text::small(&chip.short).muted().truncate());
                                });
                                if removable {
                                    let close = ui.add(
                                        Button::icon_only(BuiltinIcon::Close, "Remove attachment")
                                            .ghost(),
                                    );
                                    if close.clicked() {
                                        removed = Some(idx);
                                    }
                                }
                            });
                        });
                    attachment_hover_preview(
                        &resp.response,
                        chip.tex_id,
                        chip.attachment,
                        &chip.tooltip,
                    );
                }
            });
        }
    });

    removed
}

/// Small 16x16 rounded inline thumbnail preview inside an attachment chip.
fn paint_attachment_thumb(
    ui: &mut egui::Ui,
    tex_id: egui::Id,
    attachment: &celeste_core::Attachment,
) {
    if !attachment.media_type.starts_with("image/") {
        return;
    }
    let Ok(texture) = super::tools::image_texture(ui.ctx(), tex_id, attachment) else {
        return;
    };
    let size = egui::vec2(16.0, 16.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    // Center-crop UV so wide/tall screenshots fill the square thumbnail cleanly.
    let [tw, th] = texture.size();
    let uv = if tw > 0 && th > 0 {
        let aspect = tw as f32 / th as f32;
        if aspect > 1.0 {
            let inset = (1.0 - 1.0 / aspect) * 0.5;
            egui::Rect::from_min_max(egui::pos2(inset, 0.0), egui::pos2(1.0 - inset, 1.0))
        } else {
            let inset = (1.0 - aspect) * 0.5;
            egui::Rect::from_min_max(egui::pos2(0.0, inset), egui::pos2(1.0, 1.0 - inset))
        }
    } else {
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
    };
    ui.painter().add(
        egui::epaint::RectShape::filled(rect, 3.0, egui::Color32::WHITE)
            .with_texture(texture.id(), uv),
    );
}

/// Larger image preview popover when hovering an image attachment chip.
fn attachment_hover_preview(
    response: &egui::Response,
    tex_id: egui::Id,
    attachment: &celeste_core::Attachment,
    label: &str,
) {
    if !attachment.media_type.starts_with("image/") {
        response.tip(label);
        return;
    }
    let Ok(texture) = super::tools::image_texture(&response.ctx, tex_id, attachment) else {
        response.tip(label);
        return;
    };
    let [tw, th] = texture.size();
    if tw == 0 || th == 0 {
        response.tip(label);
        return;
    }
    let max_side = 220.0_f32;
    let scale = (max_side / tw as f32).min(max_side / th as f32).min(1.0);
    let preview_size = egui::vec2((tw as f32 * scale).max(32.0), (th as f32 * scale).max(32.0));
    response.clone().on_hover_ui(|ui| {
        ui.add(
            egui::Image::new(egui::load::SizedTexture::new(texture.id(), preview_size))
                .corner_radius(4.0),
        );
        ui.add(Text::small(label).muted());
    });
}

/// Custom-painted proportional telemetry bar showing a work burst's mix of
/// edits (mint), bash (cerulean), reads/searches (muted), computing (lavender),
/// and failures (rose).
fn paint_burst_dna_bar(
    ui: &mut egui::Ui,
    burst: &WorkBurst,
    colors: &TranscriptColors,
    palette: &bedtime::ui::theme::Palette,
) {
    let width = 76.0;
    let height = 5.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let ok_edits = burst.edits;
    let ok_commands = burst.commands;
    let ok_inspect = burst.reads + burst.searches + burst.other_tools;
    let segments: [(usize, egui::Color32); 5] = [
        (ok_edits, colors.mint),
        (ok_commands, theme::color(palette.terminal[6])),
        (ok_inspect, theme::color(palette.muted).gamma_multiply(0.85)),
        (burst.thoughts, colors.lavender.gamma_multiply(0.75)),
        (burst.failed, colors.rose),
    ];
    let active: Vec<(usize, egui::Color32)> = segments
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .collect();
    if active.is_empty() {
        return;
    }

    let total: usize = active.iter().map(|(c, _)| *c).sum();
    let gap = 2.0;
    let usable = (width - gap * (active.len().saturating_sub(1) as f32)).max(8.0);
    let painter = ui.painter();
    let mut x = rect.left();
    for (idx, (count, color)) in active.iter().enumerate() {
        let seg_w = if idx + 1 == active.len() {
            (rect.right() - x).max(3.0)
        } else {
            ((usable * (*count as f32 / total as f32)).round()).max(4.0)
        };
        let seg_rect = egui::Rect::from_min_max(
            egui::pos2(x, rect.top()),
            egui::pos2((x + seg_w).min(rect.right()), rect.bottom()),
        );
        painter.rect_filled(seg_rect, 2.5, *color);
        x = seg_rect.right() + gap;
    }
}

/// A minimap marker for a standalone transcript entry, when the entry is one
/// of the landmarks the minimap shows.
fn entry_marker(entry: &Entry, y_min: f32, y_max: f32) -> Option<MinimapMarker> {
    let (kind, preview) = match entry {
        Entry::User { text, .. } => (
            MarkerKind::User,
            match one_line(text) {
                Some(text) => format!("You: {text}"),
                None => "You".to_owned(),
            },
        ),
        Entry::Assistant { text, .. } => (
            MarkerKind::Assistant,
            match one_line(text) {
                Some(text) => format!("Celeste: {text}"),
                None => "Celeste".to_owned(),
            },
        ),
        Entry::Subagent(report) => (
            MarkerKind::Worker,
            one_line(&report.label).unwrap_or_else(|| "Subagent".to_owned()),
        ),
        Entry::Compaction(row) => (MarkerKind::Compaction, compaction_preview(row)),
        Entry::Tool(tool) => {
            let failed = tool.failed();
            let edits = matches!(tool.name.as_str(), "edit" | "write");
            if !failed && !edits {
                return None;
            }
            let kind = if failed {
                MarkerKind::Failure
            } else {
                MarkerKind::Edit
            };
            let action = tool_action(&tool.name);
            let preview = match tool.preview() {
                Some(preview) => format!("{action} {preview}"),
                None => action.to_owned(),
            };
            (kind, preview)
        }
        Entry::Reasoning(_) | Entry::Status(_) => return None,
    };
    Some(MinimapMarker {
        y_min,
        y_max,
        kind,
        preview,
    })
}

fn compaction_preview(row: &CompactionRow) -> String {
    match &row.outcome {
        None => "Compacting".to_owned(),
        Some(celeste_client::CompactionOutcome::Completed {
            covered_messages,
            estimated_tokens,
            ..
        }) => {
            let covered = match covered_messages {
                1 => "1 message".to_owned(),
                count => format!("{count} messages"),
            };
            format!("Compacted {covered} · ~{estimated_tokens} tokens")
        }
        Some(celeste_client::CompactionOutcome::Failed { error }) => match one_line(error) {
            Some(error) => format!("Compaction failed: {error}"),
            None => "Compaction failed".to_owned(),
        },
        Some(celeste_client::CompactionOutcome::Cancelled) => "Compaction cancelled".to_owned(),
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
    if !toggles {
        let _ = ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.horizontal(|ui| add(ui));
        });
        return false;
    }
    transcript_row_response(ui, index, add).clicked()
}

/// Like [`transcript_row`], returning the row's response so it can carry a
/// tooltip.
fn transcript_row_response(
    ui: &mut egui::Ui,
    index: usize,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let id = ui.id().with(("celeste-row", index));
    let response = ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.horizontal(|ui| add(ui));
    });
    ui.interact(response.response.rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Lay out the body at full size so wrapped text and nested scroll areas stay
/// stable. Only the clip and the amount of space reserved in the parent change.
fn reveal(ui: &mut egui::Ui, id: egui::Id, progress: f32, add: impl FnOnce(&mut egui::Ui)) {
    if progress <= 0.0 {
        return;
    }
    let mut body = ui.new_child(egui::UiBuilder::new().id_salt(id));
    let key = id.with("height");
    if progress < 1.0 {
        let height = ui.ctx().data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0);
        let mut clip = body.clip_rect();
        clip.max.y = clip.bottom().min(body.cursor().top() + height * progress);
        body.set_clip_rect(clip);
        body.multiply_opacity(progress.sqrt());
    }
    add(&mut body);
    let mut rect = body.min_rect();
    ui.ctx().data_mut(|d| d.insert_temp(key, rect.height()));
    rect.max.y = rect.top() + rect.height() * progress;
    ui.advance_cursor_after_rect(rect);
}

fn detail_block(ui: &mut egui::Ui, index: usize, expanded: bool, add: impl FnOnce(&mut egui::Ui)) {
    let id = ui.id().with(("celeste-detail", index));
    let progress = bedtime::ui::animate_expansion(
        ui.ctx(),
        id.with("open"),
        expanded,
        bedtime::ui::MotionPolicy::of(ui),
    );
    reveal(ui, id, progress, |ui| {
        ui.indent(id, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            add(ui);
        });
    });
}

/// Markdown in the transcript.
pub(super) fn show_markdown(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    view: &mut MarkdownView,
    theme: &bedtime::ui::Theme,
) -> Option<String> {
    view.show_themed(ui, theme, context.metrics.rounding)
}

pub(super) fn detail_text(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    ui.add(Text::new(text).color(color).wrap().selectable());
}

fn draw_worker_report(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    row_view: &mut RowView,
    report: &WorkerReport,
    intents: &mut Vec<ChatIntent>,
) {
    let colors = TranscriptColors::new(context);
    let chevron = if row_view.expanded { "▾" } else { "▸" };
    let label = if !row_view.expanded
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
    let preview = if row_view.expanded {
        None
    } else {
        one_line(report.body.lines().next().unwrap_or_default())
    };
    let clicked = transcript_row(ui, index, true, |ui| {
        ui.add(Text::new(chevron).color(colors.accent));
        ui.add(Text::new(&label).color(colors.accent).strong());
        if let Some(preview) = &preview {
            ui.add(Text::new(" · ").color(colors.dim));
            ui.add(Text::new(preview).color(colors.dim).truncate());
        }
    });
    if clicked {
        row_view.expanded = !row_view.expanded;
    }
    if !report.body.trim().is_empty() {
        detail_block(ui, index, row_view.expanded, |ui| {
            let view = row_view
                .markdown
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
    row_view: &mut RowView,
    row: &ReasoningRow,
) {
    let colors = TranscriptColors::new(context);
    if row.text.trim().is_empty() && row.done {
        return;
    }
    let chevron = if row_view.expanded { "▾" } else { "▸" };
    let clicked = transcript_row(ui, index, true, |ui| {
        if row.done {
            ui.add(Text::new("✦").color(colors.mint));
        } else {
            ambient::paint_thinking_glyph(ui, 13.0, colors.lavender);
        }
        let label = if row.done {
            "computing"
        } else {
            "computing…"
        };
        ui.add(Text::new(label).color(colors.lavender));
        ui.add(Text::new(chevron).color(colors.dim));
    });
    if clicked {
        row_view.expanded = !row_view.expanded;
    }
    if !row.text.trim().is_empty() {
        detail_block(ui, index, row_view.expanded, |ui| {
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
    row_view: &mut RowView,
    tool: &ToolRow,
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
    let expanded_read = row_view.expanded && matches!(tool.name.as_str(), "read" | "view_image");
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        match state {
            ToolState::Running => {
                let color = theme::color(context.theme.palette.terminal[6]);
                ambient::paint_celestial_spinner(ui, 13.0, color);
            }
            ToolState::Reviewing => {
                let color = theme::color(context.theme.palette.warning);
                ambient::paint_review_pulse(ui, 13.0, color);
            }
            ToolState::Done | ToolState::Failed => {
                ui.add(Text::new(symbol).color(symbol_color));
            }
        }
        ui.add(Text::new(&action).color(colors.accent).strong());
        if matches!(tool.name.as_str(), "read" | "view_image" | "write" | "edit") {
            let result = tool.result.as_ref();
            let path = tool
                .target_path()
                .map(PathBuf::from)
                .or_else(|| result?.output.diff.as_ref().map(|diff| diff.path.clone()))
                .or_else(|| result?.output.written.first().cloned());
            if let Some(path) = path {
                let open = super::tools::file_action(ui, relative_display(cwd, &path), &colors);
                if open.clicked() {
                    let line = if tool.name == "read" {
                        result.and_then(|r| super::tools::read_start(&r.output.text))
                    } else {
                        result.and_then(|r| r.output.diff.as_ref()).map(|diff| {
                            (diff
                                .before
                                .lines()
                                .zip(diff.after.lines())
                                .take_while(|(a, b)| a == b)
                                .count()
                                + 1) as u32
                        })
                    };
                    intents.push(ChatIntent::OpenFile { path, line });
                }
                if expanded_read
                    && let Some(note) = result.and_then(|r| r.output.annotation.as_ref())
                {
                    ui.add(Text::small(note).color(colors.dim).truncate());
                }
                return Some(open.rect.left());
            }
        }
        if let Some(preview) = tool.preview() {
            ui.add(Text::new(preview).color(colors.secondary).truncate());
        }
        None
    });
    let mut toggle = row.response.rect;
    if let Some(left) = row.inner {
        toggle.max.x = left;
    }
    if ui
        .interact(
            toggle,
            ui.id().with(("celeste-row", index)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        row_view.expanded = !row_view.expanded;
    }
    detail_block(ui, index, row_view.expanded, |ui| {
        super::tools::draw_details(
            ui,
            context,
            index,
            tool,
            &mut row_view.markdown,
            cwd,
            intents,
        );
    });
}

fn draw_compaction(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    index: usize,
    row_view: &mut RowView,
    row: &CompactionRow,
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
        row_view.expanded = !row_view.expanded;
    }
    detail_block(ui, index, row_view.expanded, |ui| {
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

fn draw_approval_tray(ui: &mut egui::Ui, panel: Entity, state: &ChatState, local: &mut ChatView) {
    let Some(request) = state.approvals.front().cloned() else {
        return;
    };
    let count = state.approvals.len();
    let details = approval_details(&request);
    let args = &request.call.arguments;
    let mut decision: Option<bool> = None;

    Card::new().tone(Tone::Warning).fill_width().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(Button::new("Allow").primary()).clicked() {
                    decision = Some(true);
                }
                if ui.add(Button::new("Deny").danger()).clicked() {
                    decision = Some(false);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(Text::new("Approval needed").tone(Tone::Warning).strong());
                    ui.add(Text::new(&request.call.name).strong());
                    if count > 1 {
                        ui.add(Text::small(format!("1 of {count}")).muted());
                    }
                    if let Some(child) = &request.subagent {
                        ui.add(Text::small(format!("Worker: {child}")).tone(Tone::Accent));
                    }
                });
            });
        });

        ui.add_space(Space::Xs.px(ui));
        ui.add(Text::small(details.risk).tone(Tone::Warning).wrap());
        if let Some(reason) = &request.reason {
            let text = if matches!(request.call.name.as_str(), "web_fetch" | "web_search") {
                reason.clone()
            } else {
                format!("Reviewer: {reason}")
            };
            ui.add(Text::small(text).tone(Tone::Accent).wrap());
        }

        ui.add_space(Space::Xs.px(ui));
        egui::ScrollArea::vertical()
            .id_salt((panel, "celeste-approval-details", request.id))
            .max_height(130.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if let Some(target) = &details.target {
                    ui.add(
                        Text::small(format!("{}: {target}", details.label))
                            .wrap()
                            .selectable(),
                    );
                    if let Some(map) = args.as_object() {
                        for (key, value) in map {
                            if key == details.field {
                                continue;
                            }
                            let text = format!("{key}: {}", compact_json(value));
                            ui.add(Text::small(text).muted().wrap().selectable());
                        }
                    }
                } else {
                    ui.add(
                        Text::new("Invalid target. Deny this request.")
                            .tone(Tone::Error)
                            .wrap(),
                    );
                    ui.add(Text::small(format!("{args:#}")).muted().wrap().selectable());
                }
            });
    });
    ui.add_space(Space::Xs.px(ui));

    if let Some(allow) = decision {
        local.intents.push(ChatIntent::Decide {
            id: request.id,
            allow,
        });
    }
}

fn compact_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| format!("{other:#}")),
    }
}

fn draw_workers_modal(ui: &mut egui::Ui, panel: Entity, state: &ChatState, local: &mut ChatView) {
    let instances = &state.instances;
    let running = state.running_subagents;
    let idle = instances.len().saturating_sub(running);
    let waiting = state.waiting_for_subagents;
    let mut stop: Option<String> = None;
    let mut close = false;

    let ctx = ui.ctx();
    let response = egui::Modal::new(egui::Id::new((panel, "celeste-workers")))
        .frame(theme::dialog_frame(&ctx.global_style()))
        .show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 52.0).clamp(160.0, 580.0));
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(Button::icon_only(BuiltinIcon::Close, "Close workers").ghost())
                        .clicked()
                    {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(Text::heading("Workers"));
                        ui.add(
                            Text::small(format!("{running} running · {idle} idle"))
                                .tone(Tone::Accent),
                        );
                        if waiting {
                            ui.add(Text::small("· waiting").muted());
                        }
                    });
                });
            });

            ui.add_space(Space::Xs.px(ui));
            if instances.is_empty() {
                ui.add(
                    Text::small(if state.options.worker.is_some() {
                        "No workers yet. Delegated tasks will appear here."
                    } else {
                        "Choose a worker model to enable delegation."
                    })
                    .muted()
                    .wrap(),
                );
            } else {
                egui::ScrollArea::vertical()
                    .id_salt((panel, "celeste-workers-list"))
                    .max_height((ctx.content_rect().height() * 0.6).min(420.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for instance in instances {
                            let task = one_line(&instance.task).unwrap_or_default();
                            ui.separator();
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.add(Button::new("Stop").danger()).clicked() {
                                            stop = Some(instance.id.clone());
                                        }
                                        if instance.queued > 0 {
                                            ui.add(
                                                Text::small(format!("{} queued", instance.queued))
                                                    .muted(),
                                            );
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                if instance.running {
                                                    ui.add(Spinner::new());
                                                }
                                                ui.add(
                                                    Text::new(format!(
                                                        "{} · {}",
                                                        instance.id, instance.role
                                                    ))
                                                    .strong(),
                                                );
                                                let model = ui.add(
                                                    Text::small(short_name(&instance.model))
                                                        .muted()
                                                        .truncate(),
                                                );
                                                (&model).tip(instance.model.as_str());
                                            },
                                        );
                                    },
                                );
                            });
                            if !task.is_empty() {
                                let summary = ui.add(Text::small(task).truncate());
                                (&summary).tip(instance.task.as_str());
                            }
                        }
                    });
            }
        });

    if let Some(id) = stop {
        local.intents.push(ChatIntent::StopWorker(id));
    }
    if close || response.should_close() {
        local.workers_open = false;
    }
}

fn draw_compact_tray(ui: &mut egui::Ui, panel: Entity, local: &mut ChatView) {
    if !local.compact_open {
        return;
    }
    let mut compact = false;
    let mut close = ui.input(|input| input.key_pressed(egui::Key::Escape));

    Card::new().fill_width().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(Button::new("Compact").primary()).clicked() {
                    compact = true;
                }
                if ui.add(Button::new("Cancel").ghost()).clicked() {
                    close = true;
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(Text::new("Compact context").strong());
                });
            });
        });
        ui.add_space(Space::Xs.px(ui));
        ui.add(
            Text::small(
                "Summarize earlier work into a checkpoint. The full transcript stays here.",
            )
            .muted()
            .wrap(),
        );
        ui.add_space(Space::Xs.px(ui));
        ui.add(
            TextArea::new(&mut local.compact_text)
                .id(egui::Id::new((panel, "celeste-compact-input")))
                .hint("Optional instructions to guide the summary…")
                .label("Compaction instructions")
                .rows(2)
                .fill_width(),
        );
    });
    ui.add_space(Space::Xs.px(ui));

    if compact {
        let instructions = local.compact_text.trim().to_owned();
        local.intents.push(ChatIntent::Compact(instructions));
        local.compact_open = false;
    } else if close {
        local.compact_open = false;
    }
}

fn draw_dialog_tray(ui: &mut egui::Ui, panel: Entity, local: &mut ChatView) {
    let Some(dialog) = local.dialog.as_mut() else {
        return;
    };
    let mut action: Option<ChatIntent> = None;
    let mut close = ui.input(|input| input.key_pressed(egui::Key::Escape));

    Card::new().fill_width().show(ui, |ui| match dialog {
        ChatDialog::Rename { text } => {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut rename = ui.add(Button::new("Rename").primary()).clicked();
                    if ui.add(Button::new("Cancel").ghost()).clicked() {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let field = ui.add(
                            TextField::new(text)
                                .id(egui::Id::new((panel, "celeste-rename-thread")))
                                .hint("Thread title")
                                .label("Thread title")
                                .fill_width(),
                        );
                        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            rename = true;
                        }
                    });
                    if rename {
                        let title = text.trim().to_owned();
                        if title.is_empty() || title.contains(char::is_control) {
                            local.intents.push(ChatIntent::InvalidTitle);
                            close = false;
                        } else {
                            action = Some(ChatIntent::RenameThread(title));
                        }
                    }
                });
            });
        }
    });
    ui.add_space(Space::Xs.px(ui));

    if let Some(action) = action {
        local.intents.push(action);
        local.dialog = None;
    } else if close {
        local.dialog = None;
    }
}

fn draw_picker(
    ui: &mut egui::Ui,
    context: &UiContext<'_>,
    panel: Entity,
    state: &ChatState,
    local: &mut ChatView,
    catalog: Option<&crate::celeste::worker::Catalog>,
    catalog_version: u64,
) {
    let Some(picker) = local.picker.as_mut() else {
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
                local.intents.push(ChatIntent::SetWorker(config));
            } else if let Some(config) = config {
                local.intents.push(ChatIntent::ApplyModel(config));
            }
            local.picker = None;
        }
        Some(PickerOutcome::Favourite { config, favourite }) => {
            local
                .intents
                .push(ChatIntent::SetFavourite { config, favourite });
        }
        Some(PickerOutcome::Cancelled) => local.picker = None,
        None => {}
    }
}

/// A click reuses a panel only within the active layout. Drops bypass this.
pub fn open_chat(
    world: &mut World,
    thread: ThreadId,
    session_id: Option<u64>,
    title: String,
    placement: Placement,
) -> Result<Entity, String> {
    let existing = world.bedtime().layouts().active().and_then(|layout| {
        world
            .bedtime()
            .layouts()
            .panels(layout)
            .into_iter()
            .find(|&panel| {
                world
                    .get::<CelesteChatPanel>(panel)
                    .is_some_and(|chat| chat.thread_id == thread.get())
            })
    });
    if let Some(panel) = existing {
        world.bedtime_mut().layouts_mut().focus_panel(panel)?;
        return Ok(panel);
    }
    world.bedtime_mut().open_panel_at(
        CelesteChatPanel {
            thread_id: thread.get(),
            session_id,
            title,
        },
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

pub(crate) fn request_attach(world: &mut World, shared: Entity, cwd: &Path) -> bool {
    let Some((thread, session, token)) = world.get_mut::<ChatState>(shared).map(|mut state| {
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
    let panels: Vec<_> = world
        .query::<(Entity, &ChatLink)>()
        .iter(world)
        .map(|(panel, link)| (panel, link.0))
        .collect();
    for (panel, shared) in panels {
        let Some(mut view) = world.get_mut::<ChatView>(panel) else {
            continue;
        };
        let intents = std::mem::take(&mut view.intents);
        let pending_att_err = view.attachment_error.take();
        let pending_notice = world
            .get_mut::<ChatState>(shared)
            .and_then(|mut state| state.notice.take());
        if let Some(notice) = pending_notice {
            let toast = match notice {
                Notice::Error(text) => Notification::error(text),
                Notice::Note(text) => Notification::info(text),
            };
            world.bedtime_mut().notify(toast);
        }
        if let Some(error) = pending_att_err {
            world.bedtime_mut().notify(Notification::warning(error));
        }
        if intents.is_empty() {
            continue;
        }
        let cwd = world
            .get_resource::<Root>()
            .map(|root| root.0.clone())
            .unwrap_or_default();
        for intent in intents {
            apply_intent(world, panel, shared, &cwd, intent);
        }
    }
}

fn apply_intent(world: &mut World, panel: Entity, shared: Entity, cwd: &Path, intent: ChatIntent) {
    let Some((thread, session, token)) = world
        .get::<ChatState>(shared)
        .map(|state| (state.thread_id, state.session_id, state.token))
    else {
        return;
    };
    match intent {
        ChatIntent::InvalidTitle => notice(world, panel, "Enter a non-empty, single-line title"),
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
                .get::<ChatState>(shared)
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
            let Some(mut state) = world.get_mut::<ChatView>(panel) else {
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
            let Some(mut state) = world.get_mut::<ChatView>(panel) else {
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
        ChatIntent::CopyText(text) => {
            if let Some(mut clipboard) = world.get_resource_mut::<Clipboard>() {
                match clipboard.write_text(&text) {
                    Ok(()) => world.bedtime_mut().notify(Notification::info("Copied")),
                    Err(error) => world
                        .bedtime_mut()
                        .notify(Notification::warning(format!("Couldn't copy: {error}"))),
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
            let Some(state) = world.get::<ChatState>(shared) else {
                return;
            };
            let current = if worker {
                state.options.worker.clone()
            } else {
                Some(state.options.main_model())
            };
            let Some(mut view) = world.get_mut::<ChatView>(panel) else {
                return;
            };
            view.picker = Some(match &catalog {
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
                .get::<ChatState>(shared)
                .map(|state| state.options.clone());
            let sent = world
                .resource::<CelesteConnection>()
                .send(Request::StartThread {
                    session_id: session,
                    options,
                });
            if sent.is_ok()
                && let Some(mut state) = world.get_mut::<ChatState>(shared)
            {
                state.new_thread_pending = Some(panel);
            }
        }
        ChatIntent::Fork => {
            let sent = world
                .resource::<CelesteConnection>()
                .send(Request::ForkThread { thread_id: thread });
            if sent.is_ok()
                && let Some(mut state) = world.get_mut::<ChatState>(shared)
            {
                state.fork_pending = Some(panel);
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
            if let Some(mut state) = world.get_mut::<ChatState>(shared) {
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
                request_attach(world, shared, cwd);
            } else if let Some(mut state) = world.get_mut::<ChatState>(shared) {
                state.attach_error = None;
                state.attach_requested = false;
                state.attached = false;
                state.attaching = false;
            }
        }
        ChatIntent::Stop => {
            if send_live(world, thread, token, LiveCommand::Cancel(CancelScope::Turn)) {
                let compacting = world
                    .get::<ChatState>(shared)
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
        ChatIntent::Submit { steer } => submit(world, panel, shared, steer),
        ChatIntent::DropQueued(id) => {
            send_live(world, thread, token, LiveCommand::DropQueued(id));
        }
        ChatIntent::Decide { id, allow } => {
            if let Some(mut state) = world.get_mut::<ChatState>(shared) {
                state.approvals.retain(|approval| approval.id != id);
            }
            send_live(world, thread, token, LiveCommand::Decide { id, allow });
        }
        ChatIntent::Retry => {
            let Some(state) = world.get::<ChatState>(shared) else {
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
        ChatIntent::UpdateAccess(update) => {
            let Some(state) = world.get::<ChatState>(shared) else {
                return;
            };
            if !state.attached || state.access_pending {
                notice(
                    world,
                    panel,
                    "Wait for the thread to connect or finish updating.",
                );
                return;
            }
            match world
                .resource::<CelesteConnection>()
                .send(Request::UpdateAccess {
                    thread_id: thread,
                    update,
                }) {
                Ok(()) => world.get_mut::<ChatState>(shared).unwrap().access_pending = true,
                Err(error) => notice(world, panel, error),
            }
        }
        ChatIntent::ApplyModel(config) => {
            let Some(state) = world.get::<ChatState>(shared) else {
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
            let Some(state) = world.get::<ChatState>(shared) else {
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
            let Some(state) = world.get::<ChatState>(shared) else {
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
                if let Some(mut state) = world.get_mut::<ChatState>(shared) {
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

fn submit(world: &mut World, panel: Entity, shared: Entity, steer: bool) {
    let Some(state) = world.get::<ChatState>(shared) else {
        return;
    };
    if !state.attached {
        notice(world, panel, "Reconnect before sending a message.");
        return;
    }
    let (thread, token, busy, compacting) =
        (state.thread_id, state.token, state.busy(), state.compacting);
    let Some(view) = world.get::<ChatView>(panel) else {
        return;
    };
    let Some(message) = attachments::message(&view.input, &view.attachments) else {
        return;
    };
    let command = if steer && busy && !compacting {
        LiveCommand::Interject(message)
    } else {
        LiveCommand::Say(message)
    };
    let queued = busy && !steer;
    if send_live(world, thread, token, command) {
        if let Some(mut view) = world.get_mut::<ChatView>(panel) {
            view.input.clear();
            view.attachments.clear();
        }
        if let Some(mut state) = world.get_mut::<ChatState>(shared) {
            state.retryable = false;
            if queued {
                state.note("Message queued for the next turn");
            }
        }
    }
}

fn notice(world: &mut World, panel: Entity, text: impl Into<String>) {
    if let Some(&ChatLink(shared)) = world.get::<ChatLink>(panel)
        && let Some(mut state) = world.get_mut::<ChatState>(shared)
    {
        state.error(text.into());
    }
}

/// Report a worker result once, regardless of the number of panels.
pub(crate) fn notify_panel(world: &mut World, thread: ThreadId, text: impl Into<String>) {
    let text = text.into();
    if let Some(mut state) = world
        .query::<&mut ChatState>()
        .iter_mut(world)
        .find(|state| state.thread_id == thread)
    {
        state.error(text);
    } else {
        world.bedtime_mut().notify(Notification::warning(text));
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolState, split_line, tool_symbol};

    #[test]
    fn chip_rows_wrap_without_overflow() {
        use super::pack_chip_rows;
        assert_eq!(
            pack_chip_rows(&[60.0, 60.0, 60.0], 130.0, 6.0),
            vec![0..2, 2..3]
        );
        assert_eq!(pack_chip_rows(&[200.0, 40.0], 120.0, 6.0), vec![0..1, 1..2]);
        assert!(pack_chip_rows(&[], 120.0, 6.0).is_empty());
    }

    #[test]
    fn message_navigation_skips_work_and_clamps_at_both_ends() {
        use super::message_target;
        let rows = [(0, 0.0, 30.0), (5, 90.0, 140.0), (9, 180.0, 200.0)];
        assert_eq!(message_target(&rows, None, 75.0, -1), 0);
        assert_eq!(message_target(&rows, None, 75.0, 1), 1);
        assert_eq!(message_target(&rows, Some(1), 75.0, 1), 2);
        assert_eq!(message_target(&rows, Some(2), 75.0, 1), 2);
        assert_eq!(message_target(&rows, Some(0), 75.0, -1), 0);
    }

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
