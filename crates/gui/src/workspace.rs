//! The window's root: one attached Rex session, its terminals, and the
//! state of everything drawn around them.
//!
//! The connection hears from every session on the server, so the sidebar's
//! list of sessions and their activity stay current. Only the shown session's
//! terminals are streamed, sized and colored; others may stay attached for Undo.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    future::poll_fn,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use anyhow::Context as _;
use gpui_kit::{component::input::InputState, prelude::*, *};
use rex_core::{
    control::{self, Control},
    input::TerminalInput,
    session::{self, SessionEntry},
    stream::DataMsg,
    view::{SessionView, refresh},
};
use serde_json::{Value, json};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
};

#[cfg(test)]
use crate::motion::SystemMotion;
use crate::{
    attachments::{Attachments, ShownLease},
    commands::Fold,
    motion::{Feel, Spring, Style},
    theme::{Theme, alpha, color},
};

mod appearance;
pub(crate) use appearance::{EditorThemePreview, refresh_component_theme, set_editor_theme_preview};
use appearance::{TerminalDefaults, ThemeDelivery};
pub use appearance::{is_dark, sync_component_theme};
pub(crate) mod attach_failure;
mod badge_sources;
mod build;
mod clipboard;
pub(crate) use clipboard::{mark_explicit_clipboard_write, write_explicit_clipboard};
pub(crate) mod close_history;
use close_history::CloseBatchIssuer;
pub use close_history::UndoOutcome;
mod command_dispatch;
pub use command_dispatch::Command;
use command_dispatch::NO_SIDEBAR;
pub(crate) use command_dispatch::move_session_payload;
mod connection_receipt;
use connection_receipt::{
    AttachmentPhase, AttemptKey, AttemptKind, Handshake, Transition as ReceiptTransition, WorkspaceReceipt,
};
pub(crate) use connection_receipt::{ReceiptStamp, revoke_other_receipt};
mod control_state;
pub use control_state::Link;
pub(crate) use control_state::RESTORED;
use control_state::{Back, ControlState};
mod creator_list;
mod directional_hold;
mod displayed;
mod group_undo_input;
use displayed::{Displayed, RecoveredDisplay, RecoveryRejected};
mod copy_feedback;
pub use copy_feedback::{Chip, Shine};
mod copy_mode;
mod directory;
pub(crate) use directory::PathBrowserConnection;
mod drag_geometry;
pub(crate) use drag_geometry::GeometryCapture;
pub(crate) mod file_drag;
pub(crate) mod file_transfer;
mod float_tab;
mod home_hosts;
mod host_connection;
use host_connection::RestoreFallback;
#[allow(unused_imports, reason = "Preserve the workspace path for the host switch error formatter.")]
pub use host_connection::host_switch_error_toast;
pub use host_connection::prune_all_ssh_tunnels;
mod host_sidebar;
pub(crate) use host_sidebar::session_fold_key;
#[allow(unused_imports, reason = "Preserve the workspace paths for the sidebar sizing helpers.")]
pub use host_sidebar::{NARROW_WIDTH, narrow_sidebar_step};
mod image_paste;
pub(crate) use image_paste::install_pane_clipboard;
#[path = "insert_file.rs"]
pub(crate) mod insert_file;
mod keyboard;
use keyboard::{EmptyPreedit, KeyRepeat, RepeatKey, TypedBy, shortcut_for_press};
pub use keyboard::{LEADER_WAIT, SendBackTab, SendTab, bind_keys, shortcut, shortcut_with_physical};
mod link_consent;
pub(crate) mod mouse_reports;
mod move_tab;
mod msg;
pub use msg::Msg;
mod navigation;
mod notifications;
pub use notifications::Toast;
pub(crate) use notifications::activate_notification;
use notifications::activate_notification_window;
mod open_target;
mod opening;
#[cfg(test)]
pub(crate) use opening::QUICK_ATTACH_SUBMISSIONS;
pub use opening::{ExactOpening, Opening, open_workspace, workspace_windows};
use opening::{ExactPlace, InitialSession};
pub(crate) use opening::{open_quick_workspace, window_options};
mod ordered_queue;
mod pane_availability;
mod pane_focus;
pub(crate) mod pane_gestures;
pub use pane_gestures::{Drag, SelectionDrag};
mod pane_hosts;
mod pane_layout;
mod pane_write;
pub(crate) use pane_write::PointerWriteTarget;
mod presenter_closes;
mod presenter_frames;
mod presenter_layout;
mod presenter_window;
pub(crate) use presenter_window::surface_target::SurfaceTarget;
mod presenters;
pub(crate) use presenter_closes::CloseTicket;
pub(crate) use presenters::Token as PresenterToken;
mod quick_session;
mod remote_control;
pub(crate) mod resume_card;
mod same_machine;
mod script_actions;
pub(crate) use script_actions::ActionOrigin;
mod dropped_events;
pub(crate) mod script_questions;
mod server_events;
mod session_activity;
mod session_context;
mod session_end;
pub use session_activity::TerminalSample;
use session_activity::read_activity;
use session_end::ClosesWith;
mod session_switch;
pub use session_switch::{ExactSwitch, SwitchHandoff};
mod settings_adoption;
mod settings_windows;
mod shell_creation;
mod shown_view;
pub(crate) use shell_creation::allows_startup_argv;
mod startup_command;
mod startup_trim;
// Keep the private gesture and input types within the workspace module.
#[path = "stage/surface.rs"]
mod surface;
pub use surface::Surface;
pub(crate) use surface::SurfaceKey;
mod switching;
mod tab_attention;
pub(crate) use tab_attention::{MarkToggle, mark_toggle};
mod tab_reorder;
mod tab_shortcut_hints;
mod target_queries;
pub(crate) use target_queries::ShownCommandTarget;
mod terminal_keys;
mod terminal_streams;
use terminal_streams::{StreamData, TerminalStreams};
pub(crate) mod tiled_drag;
pub(crate) mod transfer_tab;
mod undo_close;
mod window_resize;
pub(crate) use window_resize::WindowResize;
pub(crate) mod window_state;
pub(crate) use move_tab::{last_window_quits, move_pending, pending_ssh_tunnels, quit_if_idle};
use ordered_queue::{Ordered, OrderedTx, focus_target_gone, run_ordered};
use pane_focus::{FocusCompletion, FocusOrder, FocusView, LocalPaneFocus};
use switching::{NotificationRaise, SessionCompletion, SwitchIntent, SwitchReply, SwitchState};

type ControlEvents = RefCell<mpsc::UnboundedReceiver<control::Event>>;

pub struct Workspace {
    role: WorkspaceRole,
    quick_generation: Option<u64>,
    pub rt: Handle,
    pub local_server: String,
    pub(crate) restart_probe: crate::server_restart::Probe,
    pub(crate) file_transfer: file_transfer::Transfers,
    image_paste: image_paste::UploadSlot,
    file_choice: Option<std::rc::Rc<insert_file::FileChoice>>,
    released_drop: Option<insert_file::ReleasedDrop>,
    inspecting_drops: Vec<std::rc::Weak<insert_file::FileTarget>>,
    pub(crate) attachments: Option<Attachments>,
    clipboard_binding: Option<clipboard::Binding>,
    sidebar_control_since: Option<Instant>,
    displayed: Displayed,
    presenters: presenters::Presenters,
    presenter_windows: presenter_window::Windows,
    presenter_closes: presenter_closes::CloseGuards,
    remote_control: remote_control::State,
    pane_drop_methods: Option<tiled_drag::protocol::MethodCache>,
    pane_drop_pending: tiled_drag::protocol::PendingDrops,
    float_tab: float_tab::State,
    diagnostics_destination_epoch: u64,
    connection_receipt: WorkspaceReceipt,
    control_state: ControlState,
    control_events: Option<Weak<ControlEvents>>,
    pane_hosts: pane_hosts::PaneHostState,
    /// Keys, mouse reports and pastes for the terminals, in order.
    input: Option<TerminalInput>,
    // The window and global event sources outlive this root on a host switch.
    _subscriptions: Vec<Subscription>,
    _message_pump: gpui_kit::Task<()>,
    _host_links: gpui_kit::Task<()>,
    tab_transfers: transfer_tab::Transfers,
    local_pane_focus: Option<LocalPaneFocus>,
    directional_holds: HashMap<SurfaceKey, directional_hold::DirectionalHold>,
    directional_floors: HashMap<SurfaceKey, directional_hold::DirectionalFloor>,
    badge_list_at: Option<Instant>,
    badge_views: HashMap<String, Instant>,
    pub sessions: session::SessionList,
    repairs: dropped_events::Repairs,
    /// How far each session's row has grown in, 0 to 1, as sessions come
    /// and go or move.
    pub session_rows: HashMap<String, Spring>,
    /// Sessions folding between collapsed (0) and expanded (1), by
    /// [`session_fold_key`], with the frame each was last drawn on. Their tab
    /// rows and chevron follow the one value. Folds whose session wasn't
    /// drawn are dropped, so one can't play later from a stale start.
    pub session_folds: HashMap<String, (Instant, Spring)>,
    /// Rows of sessions that are gone, kept where they were while they
    /// fold away.
    pub leaving: Vec<(usize, SessionEntry)>,
    pending_create_notices: Vec<String>,
    /// Sessions this window is closing, which leave without a warning and
    /// without first showing that they have no tabs.
    pub ending: HashSet<String>,
    /// What this window did lately that can empty the shown session.
    pub ends: crate::closing::Ends,
    pub(crate) implicit_end: crate::closing::ImplicitEnd,
    pub(crate) close_policy_pending: bool,
    pub(crate) close_prompt: Option<WeakEntity<crate::closing::ClosePrompt>>,
    pub(crate) focus_after_prompt: bool,
    close_batches: CloseBatchIssuer,
    /// Bytes `write` was given, for tests of what reaches a program.
    #[cfg(test)]
    pub(crate) test_writes: std::cell::RefCell<Vec<(String, Vec<u8>)>>,
    pub(crate) terminals: TerminalStreams,
    theme_delivery: ThemeDelivery,
    pane_availability: rex_core::availability::Reported,
    pane_availability_incarnation: u64,
    pub(crate) msg_tx: mpsc::UnboundedSender<Msg>,
    /// Calls whose order matters, such as theme changes and a divider
    /// being dragged, go through one task: the server may run requests sent
    /// together at the same time, and the last one sent must win.
    ordered_tx: Option<OrderedTx>,
    focus_order: FocusOrder,
    presenter_focus_order: FocusOrder,
    post_restore: Option<presenter_window::PostRestore>,
    /// The colors drawn in this window, including any active preview.
    pub theme: Theme,
    /// The only theme sent to Rex; previews are local to the app.
    saved_theme: Theme,
    saved_defaults: TerminalDefaults,
    display_defaults: TerminalDefaults,
    picker_theme: Option<Theme>,
    pub motion: Style,
    pub surface: crate::stage::Surface,
    pub clock: Instant,

    pub autobalance: crate::autobalance::Autobalance,
    pub(crate) hover_tips: crate::tooltip::HoverTips,
    resume_card: Option<resume_card::Card>,
    pending_resume_focus: Option<resume_card::PendingResumeFocus>,
    resume_request_id: u64,
    /// The filter menu replaced the sidebar's filter button with its field.
    pub host_filter_menu: bool,
    pub sidebar_open: bool,
    pub was_narrow: bool,
    pub sidebar_before_narrow: bool,
    pub sidebar: Spring,
    pub sidebar_resize: Option<crate::chrome::sidebar_resize::SidebarResize>,
    /// The share of the window the sidebar keeps while Preserve width is
    /// off, measured when it last changed. The width itself stays in the
    /// settings, which a resize leaves alone.
    pub sidebar_share: Option<f32>,
    pub sidebar_state: crate::sidebar::SidebarState,
    host_sidebar: host_sidebar::HostSidebar,
    sidebar_window_visible: bool,
    pub sidebar_scroll: ScrollHandle,
    /// Server, session, and tab last shown with the sidebar open.
    pub(crate) sidebar_shown_tab: Option<[String; 3]>,
    pub(crate) sidebar_reveal_pending: bool,
    pub(crate) sidebar_reveal_layout: Option<(Bounds<Pixels>, Bounds<Pixels>)>,
    pub sidebar_filter: Entity<InputState>,
    pub sidebar_filter_button: FocusHandle,
    _sidebar_filter_sub: Subscription,
    pub shine: Option<Shine>,
    pub chip: Option<Chip>,
    feedback_expiry: Option<(Instant, gpui_kit::Task<()>)>,
    pub toast: Option<Toast>,
    plain_http_warning: Option<Toast>,
    pane_sizing: session::PaneSizing,
    pub(crate) link_chip: crate::chrome::LinkChip,
    restored_expiry: Option<gpui_kit::Task<()>>,
    pub(crate) sidebar_swipe: crate::stage::SidebarSwipe,
    pub row_springs: HashMap<String, (Instant, Spring)>,
    pub tab_highlight: Option<Spring>,
    /// The titlebar was pressed and a drag would move the window.
    pub title_press: bool,
    /// A press on the empty part of the sidebar's top row, which a drag
    /// turns into a window move there too.
    pub sidebar_top_press: Option<Point<Pixels>>,
    pub palette: Option<crate::palette::Palette>,
    pub(crate) favorite_tabs: Vec<crate::anything::favorites::Favorite>,
    /// The card as it looked when the palette closed, kept for its fade.
    pub palette_snapshot: Option<crate::palette::ClosedPalette>,
    pub palette_flash: Option<Instant>,
    pub(crate) pending_action: Option<crate::palette::PendingAction>,
    pub(crate) pending_transfer_input: Option<EntityId>,
    /// The X11 input timestamp, kept because palette actions run on the next frame.
    pub(crate) palette_tab_move_time: Option<u32>,
    /// Calls and temporary grants for the active attachment.
    script_questions: script_questions::ScriptQuestions,
    pub(crate) question_notices: script_questions::QuestionNotices,
    /// Light or dark chosen in the app, over the desktop's.
    pub appearance: Option<bool>,
    pub rename: Option<crate::rename::Rename>,
    /// Recent pane visits for Go to Anything.
    pub history: crate::history::History,
    focus_navigation: navigation::Navigation,
    /// A row just renamed, and when, for the underline that settles under it.
    pub renamed: Option<(String, Instant)>,
    /// When the leader key was pressed; the next key picks a command.
    pub leader: Option<Instant>,
    /// The card **Show Key Hints** raised, until the next key or click.
    pub key_hints: Option<crate::hints::KeyHints>,
    pub activity: crate::activity::Activity,
    session_context: session_context::Cache,
    /// A finish or failure in each tab not yet looked at. Rex drops a
    /// command's records once the shell's prompt is back, so the badge
    /// can't rest on them.
    pub(crate) outcomes: HashMap<String, crate::attention::PendingOutcomes>,
    /// The same for sessions not on screen, with the pane it came from, so
    /// it moves to that pane's tab when the session is shown.
    session_outcomes: HashMap<String, crate::attention::PendingOutcomes>,
    /// Which finishes and failures have been seen, kept across launches.
    attention: crate::attention::Store,
    /// The unread tab that being in front doesn't clear.
    unread_hold: crate::attention::UnreadHold,
    /// Something on screen moves for as long as a state lasts, and redraws
    /// on a slow timer.
    pub ambient: bool,
    pub stage_ambient: bool,
    pub(crate) status_interval: Option<Duration>,
    pub(crate) ambient_tick: Option<(Duration, gpui_kit::Task<()>)>,
    /// The Ghostty config migration reading and writing its themes off the UI
    /// thread.
    ghostty_migration_task: Option<gpui_kit::Task<()>>,
    pub settings: crate::settings::Settings,
    /// The settings as this window last read or wrote them, so a save
    /// writes only what changed here since.
    settings_base: crate::settings::Settings,
    /// The terminal font size, which eases to a new size.
    pub font_size: Spring,
    pub font_moving: bool,
    parked_surfaces: HashMap<SurfaceKey, Surface>,
    pub(crate) close_guard: crate::chrome::CloseGuard,
    /// Explicit choices, including same-session tabs and cross-host preflights.
    navigation: u64,
    /// The desktop's appearance, which the app follows unless told otherwise.
    pub system_dark: bool,
    pub(crate) high_contrast: bool,
    pub toolbar: crate::toolbar::Toolbar,
    pub(crate) tab_reorder: crate::chrome::tab_drag::TabReorder,
    pub switcher: Option<crate::switcher::Switcher>,
    pub host_sessions: crate::switcher::HostSessionCache,
    // On drop, cancel sidebar probes before aborting the pending host attach.
    switches: SwitchState,
    pub home_sync: crate::home_sync::HomeSyncState,
    home_sync_seq: u64,
    home_sync_repair: control::dropped::SnapshotRecovery,
    pub started_via_cli_server: bool,
    pub activity_panel: Option<crate::activity_panel::ActivityPanel>,
    pub(crate) sidebar_activity: crate::activity_panel::SidebarActivity,
    pub activity_sidebar: bool,
    /// Holds the keys while the sidebar's Activity list is up.
    pub(crate) activity_focus: FocusHandle,
    /// The sidebar's Activity list drew elapsed times as it was last painted.
    pub(crate) activity_sidebar_labels: bool,
    /// Ports forwarded from the server's machine, until stopped.
    pub(crate) forwards: Vec<crate::forward::Forward>,
    pub(crate) retired_open_forwards: Vec<rex_core::tunnel::Forward>,
    pub(crate) forward_cleanup_connection: Option<u64>,
    /// Serialize starts and their publication so both entry points share one cap.
    pub(crate) forward_gate: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// A question from ssh, such as a key's passphrase, waiting for an answer.
    pub ssh_ask: Option<crate::askpass::Ask>,
    pub(crate) restored_ssh: Option<crate::askpass::RestoredConnection>,
    /// The prompt a click on a link to an app opened, waiting for an answer.
    pub(crate) pending_terminal_link: Option<link_consent::PendingTerminalLink>,
    consent_seq: u64,
    /// How the Activity popover groups its rows, kept between openings.
    pub activity_grouping: crate::activity::Grouping,
    pub tab_menu: Option<crate::tab_menu::TabMenu>,
    _tab_menu_keys: Subscription,
    _list_row_keys: Subscription,
    pub settings_window: Option<WindowHandle<crate::settings_window::SettingsWindow>>,
    /// The server's own version, read once the connection is up.
    pub server_version: Option<rex_core::session::ServerVersion>,
    /// The step the walkthrough's block is on, by block ID.
    pub onboarding_steps: HashMap<String, String>,
    pub(crate) onboarding_migration: HashMap<String, crate::onboarding::Migration>,
    pub(crate) onboarding_themes: crate::onboarding::ThemeStrip,
    pub(crate) onboarding_motion: crate::onboarding::StepMotion,
    pub(crate) opening: Option<crate::onboarding::Opening>,
    pub(crate) onboarding_stops: Option<crate::onboarding::Stops>,
    /// The session the walkthrough was opened from, to return to.
    pub(crate) onboarding_return: Option<String>,
    /// Only the switch that finished the walkthrough may close its session.
    pub(crate) onboarding_done: Option<crate::onboarding::FinishedWalkthrough>,
    /// Whether the opening is waiting for the walkthrough's first attachment.
    pub(crate) first_run: bool,
    /// The window reopens a remote host from the last run, and opens This
    /// Computer if it can't connect.
    falls_back: bool,
    /// A window opened to run one command ends with that command's session.
    closes_with_session: ClosesWith,
    /// A launch window never saves the session to reopen. Unlike the close
    /// rule, this policy survives host switches and reconnects.
    launch_window: bool,
    /// A pause before the first attachment must not turn a move into a best-effort restore.
    pending_attach: Option<attach_failure::PendingAttach>,
    /// This window shows This Computer only because the reopened host was
    /// unreachable, so it leaves the record alone until a session is chosen:
    /// the next launch tries that host again.
    record_held: bool,
    /// What `rex skill status` said, once it has been asked.
    pub(crate) onboarding_agents: Option<Result<crate::integrations::SkillStatus, String>>,
    /// Whether `agy` is on PATH, once looked up beside `rex skill status`,
    /// which doesn't report it.
    pub(crate) onboarding_agy: Option<bool>,
    /// A `rex skill status` run is in flight.
    pub(crate) onboarding_agents_probing: bool,
    /// A `rex skill setup` run is in flight.
    pub(crate) onboarding_agents_installing: bool,
    /// The shortcuts in force, from the defaults and Settings > Shortcuts.
    pub keys: crate::keybind::Keymap,
    /// This client's actions under the names keymaps bind.
    pub actions: crate::actions::ClientActions,
    /// The keymap the server resolved with `init.lua`. Until it answers,
    /// and on a server without `client.keymap`, `keys` alone decides.
    pub server_keymap: Option<crate::server_keymap::ServerKeymap>,
    /// Newest keymap request, including one whose reply has not arrived.
    keymap_request: u64,
    /// Connection and request number of the last resolved shortcut map.
    keymap_stamp: Option<(u64, u64)>,
    /// The newest keymap request still waiting for its reply.
    keymap_in_flight: Option<u64>,
    /// The `keymap_changed` identity that arrived while a read was in flight.
    keymap_changed_pending: Option<(String, Option<String>)>,
    /// The block creators the server last listed on the current connection.
    creators: rex_core::refresh::CreatorCache,
    block_calls: script_actions::block_calls::BlockCalls,
    pub key_state: crate::server_keymap::KeyState,
    sequence_target: Option<keyboard::sequence::SequenceTarget>,
    key_repeat: Option<(RepeatKey, KeyRepeat)>,
    key_press_generation: u64,
    /// Commands a script's action asked for. They run at the next frame,
    /// which has the window some of them need.
    pub queued: Vec<Command>,
}

/// Hands the main thread back to the event loop once. A tokio receiver
/// polled outside tokio's runtime has no cooperative budget and never
/// returns `Pending` while messages wait, so a busy foreground task has to
/// step aside itself. GPUI runs the woken task only after the loop has
/// dispatched pending input and frame timers.
async fn yield_now() {
    let mut yielded = false;
    futures::future::poll_fn(|cx| {
        if yielded {
            return std::task::Poll::Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await
}

/// Joins the chunks of `m`'s block that wait right behind it, up to
/// `MAX_JOINED` bytes. Where one message ends and the next begins means
/// nothing in a data stream, and a pane still restoring its snapshot decodes
/// it from the start for each chunk it's fed, so a backlog fed as a few large
/// chunks costs far less. Only chunks from the same follower join. A message
/// for anything else is left in `held`, which must be empty on entry.
fn join_chunks(
    m: StreamData,
    rx: &mut mpsc::UnboundedReceiver<StreamData>,
    held: &mut Option<StreamData>,
) -> StreamData {
    let StreamData { install, message: DataMsg::Chunk { block, mut bytes } } = m else { return m };
    while bytes.len() < MAX_JOINED {
        match rx.try_recv() {
            Ok(StreamData { install: i, message: DataMsg::Chunk { block: b, bytes: more } })
                if i == install && b == block =>
            {
                bytes.extend_from_slice(&more)
            }
            Ok(other) => {
                *held = Some(other);
                break;
            }
            Err(_) => break,
        }
    }
    StreamData { install, message: DataMsg::Chunk { block, bytes } }
}

/// How long one turn of feeding terminal output may hold the main thread
/// before it lets the window draw and take input. Time rather than bytes,
/// because a chunk's cost varies: one that doesn't finish a snapshot decodes
/// the whole snapshot so far again.
const DRAIN_BUDGET: Duration = Duration::from_millis(8);
/// Bounds one joined chunk, and so the time one call to feed a pane takes.
const MAX_JOINED: usize = 1 << 20;

pub struct Attachment {
    quick: Option<quick_session::Target>,
    connection: u64,
    instance_id: Option<String>,
    ctl: Control,
    events: mpsc::UnboundedReceiver<control::Event>,
    session_id: String,
    view: Value,
    sessions: Vec<SessionEntry>,
    seq: u64,
    list_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkspaceRole {
    Normal,
    Quick,
}

pub(crate) use notifications::raise_window;

impl Workspace {
    #[cfg(test)]
    pub(crate) fn test_hold_transfer_close(&self, cx: &mut App) {
        self.mark_test_transfer_exit(cx);
    }

    pub(crate) fn quick_dialog_open(&self, window: &Window) -> bool {
        window.has_active_prompt()
            || self.ssh_ask.is_some()
            || self.pending_terminal_link.is_some()
            || self.has_script_question_card()
            || self.file_choice.is_some()
            || self.file_transfer.choosing()
            || self.surface.marked_text.is_some()
    }

    fn pump_msgs(
        window: AnyWindowHandle,
        mut rx: mpsc::UnboundedReceiver<Msg>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Task<()> {
        let origin = cx.entity_id();
        cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.recv().await {
                let needs_window = matches!(&msg, Msg::Keymap { .. } | Msg::PaneHosts(_))
                    || matches!(&msg, Msg::Repaired(reply) if reply.is_keymap());
                let apply = |ws: &mut Self, window: Option<&mut Window>, cx: &mut Context<Self>| {
                    let front_changed =
                        matches!(msg, Msg::TabOrderView { .. } | Msg::Activity { .. } | Msg::SessionActivity { .. });
                    let inventory_changed = matches!(
                        msg,
                        Msg::Sessions(..)
                            | Msg::SessionView { .. }
                            | Msg::SidebarHost(_)
                            | Msg::HostLinks
                            | Msg::BadgeObserversChanged
                    );
                    if let Some(window) = window {
                        ws.on_window_msg(msg, window, cx);
                    } else {
                        ws.on_msg(msg, cx);
                    }
                    if front_changed {
                        ws.badge_front_changed(cx);
                    } else if inventory_changed {
                        crate::badge::refresh_badge(cx);
                    }
                    if let Some(p) = ws.palette.as_mut() {
                        p.stale = true;
                    }
                };
                let handled = if needs_window {
                    cx.update_window(window, |_, window, cx| {
                        if let Some(root) = window.root::<Self>().flatten().filter(|root| root.entity_id() == origin) {
                            root.update(cx, |ws, cx| apply(ws, Some(window), cx));
                        }
                    })
                } else {
                    this.update(cx, |ws, cx| apply(ws, None, cx))
                };
                if handled.is_err() {
                    break;
                }
            }
        })
    }

    /// Output can arrive faster than frames, so whatever is waiting is fed
    /// in one go, up to `DRAIN_BUDGET`. What's left stays queued, in order,
    /// for the next turn.
    fn pump_data(generation: u64, mut rx: mpsc::UnboundedReceiver<StreamData>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut held = None;
            loop {
                let first = match held.take() {
                    Some(m) => m,
                    None => match rx.recv().await {
                        Some(m) => m,
                        None => break,
                    },
                };
                let fed = this.update(cx, |ws, cx| {
                    if !ws.terminals.accepts_inbox(generation) {
                        return None;
                    }
                    let deadline = Instant::now() + DRAIN_BUDGET;
                    let mut next = Some(first);
                    let mut spent = false;
                    let mut repaint = false;
                    let mut touched = HashSet::new();
                    while let Some(m) = next.take() {
                        if let Some(block) = ws.on_data(m, |m| join_chunks(m, &mut rx, &mut held)) {
                            repaint = true;
                            if !ws.parked_surfaces.is_empty() {
                                touched.insert(block);
                            }
                        }
                        spent = Instant::now() >= deadline;
                        if spent {
                            break;
                        }
                        next = held.take().or_else(|| rx.try_recv().ok());
                    }
                    if repaint {
                        ws.finish_data_batch(&touched, cx);
                    }
                    Some(spent)
                });
                match fed {
                    Ok(Some(true)) => yield_now().await,
                    Ok(Some(false)) => {}
                    _ => break,
                }
            }
        })
        .detach();
    }

    fn pump_events(&mut self, events: mpsc::UnboundedReceiver<control::Event>, cx: &mut Context<Self>) {
        let events = Rc::new(RefCell::new(events));
        self.control_events = Some(Rc::downgrade(&events));
        let window = self.surface.window_handle;
        let origin = cx.entity_id();
        let incarnation = self.incarnation();
        cx.spawn(async move |_, cx| {
            while let Some(ev) = poll_fn(|task| events.borrow_mut().poll_recv(task)).await {
                if !matches!(
                    cx.update_window(window, |_, window, cx| {
                        // A host swap replaces the root in this window. Its connection numbers can repeat.
                        let Some(root) = window.root::<Self>().flatten().filter(|root| root.entity_id() == origin)
                        else {
                            return false;
                        };
                        root.update(cx, |ws, cx| {
                            if ws.installed_control().is_none() || ws.incarnation() != incarnation {
                                return false;
                            }
                            ws.dispatch_control_event(ev, window, cx)
                        })
                    }),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
    }

    fn finish_attached(&mut self, att: Attachment, cx: &mut Context<Self>) -> bool {
        self.clear_geometry_drags();
        self.pending_attach = None;
        let Attachment { quick, connection, ctl, events, session_id, view, sessions, seq, list_at, instance_id } = att;
        let bootstrap = self.control_state.begin_bootstrap(connection);
        self.sidebar_control_since = Some(Instant::now());
        let landing = self.displayed.begin_bootstrap(session_id.clone(), connection);
        self.pane_sizing.new_attachment();
        let attachments = Attachments::new(ctl.clone(), connection, session_id);
        self.attachments = Some(attachments.clone());
        let (tx, rx) = ordered_queue::channel();
        self.switches.finish_attachment();
        self.pending_create_notices.clear();
        self.tab_transfers = Default::default();
        self.rt.spawn(run_ordered(rx, ctl.clone(), attachments, self.msg_tx.clone(), bootstrap.incarnation()));
        self.ordered_tx = Some(tx);
        self.focus_order = FocusOrder::default();
        let dropped = self.msg_tx.clone();
        self.input = Some(TerminalInput::new_observed(
            ctl.clone(),
            self.rt.clone(),
            move |why| {
                let _ = dropped.send(Msg::Status(why));
            },
            self.connection_receipt.replace_input_observer(),
        ));
        crate::sidebar_ssh::note_attachment(self.endpoint(), ctl.ssh_attachment(connection));
        self.control_state.install(bootstrap, ctl);
        self.reset_pane_hosts(Some(connection));
        self.sync_pane_availability_control();
        self.bind_clipboard(instance_id.as_deref().unwrap_or_default(), connection, cx);
        self.fetch_pane_drop_methods();
        // A key bound to a block's action needs the list before anything else asks for it.
        self.ensure_creator_list();
        if self.palette.as_ref().is_some_and(|p| p.mode == crate::palette::Mode::Commands) {
            self.probe_server_restart(cx);
            self.probe_transfer_support(cx);
        }
        self.fetch_keymap();
        self.sync_home_hosts(true, cx);
        // The bootstrap call has gone out already, so this asks
        // nothing before it.
        if let Some(ctl) = self.installed_control().cloned() {
            let tx = self.msg_tx.clone();
            self.rt.spawn(async move {
                if let Ok(v) = session::server_version(&ctl).await {
                    let _ = tx.send(Msg::ServerVersion(v));
                }
            });
        }
        self.control_state.attached();
        self.connection_receipt.observe_back(connection, Handshake::Fresh, cx);
        self.sidebar_swipe.reset();
        self.displayed.finish_bootstrap(landing, || {
            self.remote_control.await_view();
            self.local_pane_focus = None;
        });
        self.presenters_transition(presenter_window::Transition::Bootstrap, cx);
        self.theme_delivery.attached();
        self.remember_shown();
        self.attention.attached();
        self.pump_events(events, cx);
        if let Some(target) = quick {
            // The direct attachment stands even if its view fails admission.
            // Only apply_view can adopt a tab from the incoming inventory.
            self.surface.selected_tab = target.saved_tab(self.shown_id());
            self.quick_generation = target.remember_attached(self.shown_id(), None).ok();
            if self.quick_generation.is_none() {
                self.toast("Could not save the Quick Terminal session.", true);
            }
        }
        let installed = self.apply_view(view);
        let fallback = self.installed_control().and_then(Control::resolved_fallback);
        self.show_plain_http_notice(fallback, cx);
        if let Some(tab) = self.main_tab_id().filter(|tab| self.attention.tab(self.shown_id(), tab).unread) {
            let tab = tab.to_owned();
            self.unread_hold.hold(&tab);
        }
        let others: Vec<String> = sessions.iter().map(|s| s.id.clone()).filter(|id| id != self.shown_id()).collect();
        self.set_sessions(sessions, seq, self.sessions.epoch(), list_at);
        self.badge_front_changed(cx);
        self.sidebar_state.mark_loading(&others);
        if let Some(ctl) = self.installed_control().cloned() {
            self.rt.spawn(read_activity(
                ctl,
                self.msg_tx.clone(),
                self.accepted_epoch(),
                others,
                self.sidebar_state.epoch(),
                None,
            ));
        }
        self.first_run = false;
        installed
    }

    fn on_window_msg(&mut self, msg: Msg, window: &mut Window, cx: &mut Context<Self>) {
        if let Msg::PaneHosts(ref reply) = msg
            && reply.is_current(self)
            && let Some(events) = self.control_events.as_ref().and_then(Weak::upgrade)
        {
            // A reply can wake the UI before a notice that already invalidated its list.
            let next = || events.borrow_mut().try_recv();
            while let Ok(ev) = next() {
                if !self.dispatch_control_event(ev, window, cx) {
                    break;
                }
            }
        }
        self.on_msg(msg, cx);
    }

    fn on_msg(&mut self, msg: Msg, cx: &mut Context<Self>) {
        match msg {
            Msg::ReconcilePresenters(retire) => self.reconcile_presenter_windows(retire, cx),
            Msg::PaneHosts(result) => return self.finish_pane_hosts(result, cx),
            Msg::SubmitPresenterSplit(split) => split.submit(self),
            Msg::PresenterLayout(layout) => layout.submit(self),
            Msg::SubmitSurface(submit) => submit(self),
            Msg::PresenterFocusCancelled(cancelled) => self.cancel_presenter_focus(cancelled, cx),
            Msg::DirectionalHold => self.drain_directional_holds(cx),
            Msg::DirectionalReply(reply) => self.raise_directional_floor(reply),
            Msg::PaneWindowNotice { origin, text, fallback } => {
                if origin.same_attachment(self)
                    && let SurfaceKey::Presenter(token) = origin.surface_key()
                {
                    self.pane_window_notice(token, text, fallback);
                }
            }
            Msg::Attached { id, mut attachment, notice, attach_outcome } => {
                let matches_workspace = match (&attachment.quick, self.role) {
                    (Some(target), WorkspaceRole::Quick) => target.matches(self.endpoint()),
                    (None, WorkspaceRole::Normal) => true,
                    _ => false,
                };
                if !matches_workspace {
                    attachment.ctl.close();
                    return;
                }
                let Some(pending) = self.accept_startup_result(id, None, attach_outcome, cx) else {
                    attachment.ctl.close();
                    return;
                };
                let quick_keys = std::mem::take(&mut pending.quick_keys);
                let expected = attachment.quick.as_mut().and_then(|quick| quick.input_destination.take());
                let choice = self.switches.take_startup_exact(Some(id));
                let connection = attachment.connection;
                self.arm_close_with_session(&attachment.session_id, &attachment.view);
                let installed = self.finish_attached(attachment, cx);
                if installed && !quick_keys.is_empty() {
                    self.replay_quick_keys(quick_keys, expected, cx);
                }
                self.connection_receipt.finish_attempt(
                    AttemptKey::Startup(id),
                    attach_outcome,
                    &[AttachmentPhase::view(installed)],
                );
                match notice {
                    Some(attach_failure::StartupNotice::Transfer(warning)) => self.toast(warning, true),
                    Some(attach_failure::StartupNotice::SessionFolderFallback(notice)) => {
                        self.toast_wrapped(notice, false)
                    }
                    None => {}
                }
                if self.current_control(connection)
                    && let Some(choice) = choice
                {
                    self.apply_startup_exact(choice, cx);
                }
            }
            Msg::Failed { id, failure, attach_outcome } => {
                self.accept_startup_result(id, Some(failure), attach_outcome, cx);
            }
            Msg::PostRestoreView { token, control_id, connection, session, view } => {
                self.post_restore_view(token, control_id, connection, session, view, cx);
            }
            Msg::View { control_id, connection, session, view } => {
                if control_id == self.incarnation()
                    && self.current_control(connection)
                    && self.displayed.shown_id() == session
                {
                    self.on_front_view(view, cx);
                }
            }
            Msg::Refreshed { control_id, connection, session, reply } => {
                if control_id != self.incarnation() || !self.current_control(connection) || self.shown_id() != session {
                    return;
                }
                match self.displayed.finish_refresh(reply) {
                    refresh::Outcome::Apply(view) => self.on_front_view(view, cx),
                    refresh::Outcome::NewerAnnouncement => self.refresh_announced_view(),
                    refresh::Outcome::Stalled => (),
                    refresh::Outcome::Ignore => return,
                }
            }
            Msg::PanePaste(paste) => paste.apply(self, cx),
            Msg::MouseModeChecked(checked) => self.restore_mouse_releases(checked),
            Msg::DragResizeResult { control_id, update, result, unanswered_notice } => {
                self.on_drag_resize_result(control_id, update, result, unanswered_notice);
            }
            Msg::DragViewResult { control_id, update, result } => {
                self.on_drag_view_result(control_id, update, result, cx);
            }
            Msg::ThemeAttachmentChecked(check) => {
                if let Some(check) =
                    self.displayed.confirm_theme_check(&self.control_state, &mut self.theme_delivery, check)
                {
                    if let Some(view) = check.into_view() {
                        self.on_view(view);
                    }
                    self.send_theme();
                }
            }
            Msg::PaneDrop(update) => self.on_pane_drop_update(update),
            Msg::FloatTab(update) => self.on_float_tab_update(update, cx),
            Msg::TiledHover(request, result) => self.on_tiled_hover(request, result),
            Msg::RecoveredView { control_id, connection, session, lease, restoring, view, attach_outcome } => {
                let observed = control_id == self.incarnation()
                    && self.accepted_epoch() == connection
                    && self.displayed.shown_id() == session;
                let key = AttemptKey::Recovery { connection, control_id };
                let current = observed && self.current_control(connection);
                // A dropped socket can still report how its attach ended.
                if observed && !current && attach_outcome.is_some() {
                    self.connection_receipt.finish_attempt(key, attach_outcome, &[AttachmentPhase::ViewUnavailable]);
                    return;
                }
                let lease_phase = if lease == ShownLease::Confirmed {
                    AttachmentPhase::LeaseConfirmed
                } else {
                    AttachmentPhase::LeaseUnconfirmed
                };
                if !current {
                    return;
                }
                let recovered = match self.displayed.recover_current(connection, restoring, lease, view.is_ok()) {
                    Ok(recovered) => recovered,
                    Err(RecoveryRejected::Superseded) => return,
                    Err(RecoveryRejected::Unavailable) => {
                        if restoring {
                            // An old lease can survive a failed direct client-list check.
                            let phases: &[_] = if matches!(lease_phase, AttachmentPhase::LeaseUnconfirmed) {
                                &[AttachmentPhase::LeaseUnconfirmed, AttachmentPhase::ViewUnavailable]
                            } else {
                                &[AttachmentPhase::ViewUnavailable]
                            };
                            self.connection_receipt.finish_attempt(key, attach_outcome, phases);
                        }
                        return;
                    }
                };
                if recovered == RecoveredDisplay::Restored {
                    self.switches.finish_attachment();
                }
                let attached = recovered != RecoveredDisplay::Unconfirmed;
                // A read can fail on a confirmed attachment, or succeed on an
                // unconfirmed one. Only the direct attachment authorizes a send.
                let check_defaults = self.theme_delivery.recovered(lease);
                let installed = match view {
                    Ok(view) => self.on_recovered_mouse_view(connection, lease, view),
                    Err(why) => {
                        self.toast(why, true);
                        false
                    }
                };
                if attached && installed && attach_outcome == Some(session::AttachOutcome::Replied) {
                    self.tab_transfers.input = Default::default();
                }
                self.connection_receipt.finish_attempt(
                    key,
                    attach_outcome,
                    &[lease_phase, AttachmentPhase::view(installed)],
                );
                if attached && !installed && self.announced_after(self.shown_id(), self.view_floor()) {
                    self.refresh_announced_view();
                }
                self.recover_switch_input(attached, cx);
                if check_defaults {
                    self.send_theme();
                }
            }
            Msg::RepairClosedStream { block, stream } => {
                self.repair_closed_stream(block, stream);
            }
            Msg::Sessions(list, seq, epoch, list_at) => {
                self.set_sessions(list, seq, epoch, list_at);
                self.redraw_entered_stage(cx);
                return;
            }
            Msg::Repaired(repair) => self.finish_dropped_read(repair, cx),
            Msg::TabTransferred { stamp, outcome } => self.tab_transferred(stamp, outcome, cx),
            Msg::DirectTabReorderSettled => {}
            Msg::TabReordered { control_id, connection, session, token, result } => {
                let live = control_id == self.incarnation() && self.current_control(connection);
                self.finish_tab_reorder(live, session, token, result);
            }
            Msg::TabOrderView { control_id, connection, session, token, view } => {
                let live = control_id == self.incarnation() && self.current_control(connection);
                self.finish_tab_order_view(live, session, token, view);
            }
            Msg::Switched { control_id, connection, seq, session_id, view, exact, shown, attach_outcome } => {
                let key = AttemptKey::Session { seq, control_id };
                let reply = SwitchReply {
                    seq,
                    connection,
                    // Sample liveness only for the current attempt; a superseded reply must not read the socket.
                    live: self.switches.attempt == Some(seq)
                        && control_id == self.incarnation()
                        && self.current_control(connection),
                    navigation: self.navigation,
                    session: &session_id,
                    view: &view,
                    exact: exact.as_ref(),
                };
                let completion =
                    self.switches.complete_session(reply, &self.sessions, &self.sidebar_state, &self.displayed);
                let switching =
                    self.switches.destination.as_deref() == Some(session_id.as_str()) && self.shown_id() != session_id;
                let landing = match completion {
                    SessionCompletion::Stale => return,
                    SessionCompletion::Superseded => None,
                    SessionCompletion::Refused(error) => {
                        self.connection_receipt.fail_attempt(key, attach_outcome, false);
                        self.finish_session_switch_failed(error.map(str::to_owned));
                        cx.notify();
                        return;
                    }
                    SessionCompletion::ReadAgain => {
                        let _ = shown.send(SwitchHandoff::ReadAgain);
                        return;
                    }
                    SessionCompletion::Install => self.install_switched_view(session_id, view, cx),
                };
                let Some((done, installed)) = landing else {
                    self.connection_receipt.finish_attempt(key, None, &[AttachmentPhase::Superseded]);
                    self.finish_session_switch_failed(None);
                    return;
                };
                self.connection_receipt.finish_attempt(key, attach_outcome, &[AttachmentPhase::view(installed)]);
                let _ = shown.send(SwitchHandoff::Shown(done));
                if switching && installed {
                    self.report_switch("Session switched");
                }
                self.switches.destination = None;
                self.continue_session_switch(true);
                self.check_shown();
                self.badge_front_changed(cx);
            }
            Msg::NavigateFinished(stamp, update) => self.navigation_finished(stamp, update, cx),
            Msg::UndoFinished { control_id, connection, navigation, outcome, keys_discarded, settled: _settled } => {
                if control_id != self.incarnation() || self.installed_control().is_none() {
                    return;
                }
                // The count can outlive the socket, but only live replies can change the workspace.
                self.report_group_undo(&outcome, keys_discarded);
                if self.current_control(connection) {
                    self.finish_undo_close(navigation, outcome, cx);
                }
            }
            Msg::SwitchFailed { control_id, connection, seq, target, error, attach_outcome } => {
                if control_id == self.incarnation()
                    && connection == self.accepted_epoch()
                    && self.switches.settle_retired_attach(
                        seq,
                        target.as_deref(),
                        attach_outcome == Some(session::AttachOutcome::Deadline),
                    )
                {
                    self.check_shown();
                    return;
                }
                let matching = control_id == self.incarnation() && self.switches.attempt == Some(seq);
                let live = matching && self.current_control(connection);
                // The socket can close before the worker reports the missing reply.
                let lost_reply = matching
                    && attach_outcome == Some(session::AttachOutcome::ConnectionLost)
                    && self.accepted_epoch() == connection
                    && self.installed_control().is_some_and(|ctl| ctl.connection() == connection);
                if live || lost_reply {
                    let key = AttemptKey::Session { seq, control_id };
                    if self.switches.navigation == self.navigation || lost_reply {
                        self.connection_receipt.fail_attempt(key, attach_outcome, false);
                    } else {
                        self.connection_receipt.finish_attempt(key, None, &[AttachmentPhase::Superseded]);
                    }
                }
                if let Some(error) = self.switches.fail_session(seq, live, self.navigation, target, error) {
                    self.finish_session_switch_failed(error);
                }
            }
            Msg::MainTabCreated { control_id, connection, navigation, created } => {
                if self.incarnation() == control_id && self.current_navigation(navigation, connection) {
                    self.confirm_main_tab_creation(navigation, created);
                }
            }
            Msg::CreateUnconfirmed { control_id, text } => self.notice_unconfirmed_create(control_id, text),
            Msg::SessionCreateUnconfirmed { control_id, text } => {
                self.notice_session_create_unconfirmed(control_id, text);
            }
            Msg::SessionEnding { connection, session, after_move } => {
                // The program this window was opened for left with the tab, whatever becomes of the close.
                if after_move && self.closes_with(&session) {
                    self.closes_with_session = ClosesWith::Never;
                }
                if self.current_control(connection) {
                    self.ending.insert(session);
                }
            }
            Msg::SessionKept { connection, session } => {
                if self.current_control(connection) {
                    self.ending.remove(&session);
                }
            }
            Msg::MoveEmptied { stamp, session, revision, permit } => {
                self.move_emptied(stamp, session, revision, &permit);
            }
            Msg::ClosePolicyPrompt(close) => self.begin_close_policy_prompt(close, cx),
            Msg::PresentedCloseSettled(ticket) => self.presented_close_settled(ticket, cx),
            Msg::PresentedPaneClosed(ticket) => self.presented_pane_closed(ticket),
            Msg::NewTabIn { control_id, connection, navigation, session, result } => {
                if self.incarnation() != control_id {
                    return;
                }
                match result {
                    Err(error) if session::create::is_create_unconfirmed(&error) => {
                        if self.current_control(connection) {
                            self.refresh_unconfirmed_tab(&session);
                        }
                        self.notice_unconfirmed_create(control_id, CreatedThing::Tab.unconfirmed(&error));
                    }
                    result if self.current_navigation(navigation, connection) => match result {
                        Ok(window) => self.request_session_switch(session, window.map(crate::anything::Aim::Tab)),
                        Err(error) => self.toast(creation_error_toast(&error), true),
                    },
                    _ => {}
                }
            }
            Msg::NavigationError { connection, navigation, error } => {
                if self.current_navigation(navigation, connection) {
                    self.toast(error, true);
                }
            }
            Msg::OtherTabAction { server, connection, navigation, session, window, item, result } => {
                if self.endpoint() == server
                    && self.current_control(connection)
                    && navigation.is_none_or(|ticket| ticket == self.navigation)
                {
                    self.finish_other_tab_action(session, window, item, result, cx);
                }
            }
            Msg::SessionActivity { client, connection, session, revision, terminals } => {
                if !self.current_control(connection)
                    || self.installed_control().is_none_or(|ctl| ctl.client_id != client)
                {
                    return;
                }
                let current_revision = if session == self.displayed.shown_id() {
                    self.displayed.view_floor()
                } else if let Some(crate::sidebar::SessionTabsState::Loaded { revision, .. }) =
                    self.sidebar_state.tabs_of(&session)
                {
                    *revision
                } else {
                    return;
                };
                self.apply_session_activity(session, revision, current_revision, terminals);
            }
            Msg::SessionView { epoch, session, from_refresh, result } => {
                if epoch != self.sidebar_state.epoch() {
                    return;
                }
                self.finish_sidebar_session_view(epoch, session, from_refresh, result);
            }
            Msg::OnboardingStep { block, step } => {
                // A walkthrough picked up where it was left opens on its step.
                self.onboarding_motion.cut();
                self.onboarding_steps.insert(block, step);
            }
            Msg::Keymap { client, incarnation, connection, request, value, ready } => {
                if incarnation != self.incarnation()
                    || !self.current_control(connection)
                    || self.installed_control().is_none_or(|ctl| ctl.client_id != client)
                {
                    self.finish_keymap_read(request);
                    return;
                }
                if let Some(value) = &value {
                    // The connection's instance proof is independent of shortcut freshness.
                    if let Some(id) = value["config"]["instance_id"].as_str() {
                        self.bind_clipboard(id, connection, cx);
                    }
                }
                self.finish_keymap_read(request);
                let latest = request == self.keymap_request;
                if let Some(value) = value
                    && latest
                {
                    let pending = self.keymap_changed_pending.take();
                    self.apply_current_keymap(request, value, cx);
                    self.finish_keymap_pending(pending, connection);
                } else if latest {
                    let pending = self.keymap_changed_pending.take();
                    self.finish_keymap_pending(pending, connection);
                }
                if let Some(ready) = ready {
                    let _ = ready.send(());
                }
            }
            Msg::Creators { client, incarnation, connection, fetch, seq, value } => {
                if incarnation != self.incarnation()
                    || self.installed_control().is_none_or(|ctl| ctl.client_id != client)
                {
                    return;
                }
                self.on_creators_reply(connection, fetch, seq, value, cx);
            }
            Msg::PortPreview(request, seq, preview) => self.receive_forward_preview(request, seq, preview),
            Msg::PortHints(scan, list) => self.receive_forward_hints(scan, list),
            Msg::ForwardCleanupReady(connection) => self.close_retired_open_forwards(connection),
            Msg::ClientActions(list) => self.client_actions(list, cx),
            Msg::ServerVersion(v) => self.publish_server_version(v, cx),
            Msg::Probed { connection, session, gone } => {
                let current = self.current_control(connection);
                let switching = self.is_switching();
                if let Some(newly_destroyed) = self.displayed.resolve_missing_probe(&session, current, gone, switching)
                {
                    if newly_destroyed {
                        self.presenters_transition(presenter_window::Transition::Destroyed, cx);
                        self.retire_tab_menu();
                        self.cancel_navigation_step();
                    }
                    if self.role == WorkspaceRole::Quick {
                        self.quick_session_destroyed(cx);
                    } else if self.closes_with_session.is(self.displayed.shown_id()) {
                        self.close_with_session(cx);
                    } else {
                        self.shown_session_closed();
                    }
                }
            }
            Msg::Status(s) => self.toast(s, true),
            Msg::Note(s) => self.toast(s, false),
            Msg::SessionFolderFallback(s) => self.toast_wrapped(s, false),
            Msg::LaunchSessionKept { connection, session, revision } => {
                // Only the empty view the server confirmed closes the window,
                // not a later one that is empty again.
                if self.current_control(connection)
                    && self.closes_with_session.is(&session)
                    && self.shown_id() == session
                    && self.displayed.snapshot().revision() == revision
                    && !self.announced_after(&session, revision)
                    && self.shows_empty_session()
                {
                    self.close_with_session(cx);
                }
            }
            Msg::BadgeObserversChanged => cx.defer(crate::diagnostics_window::receipt_changed),
            Msg::Activity { connection, session, block, sample } => {
                if !self.current_control(connection) || !self.has_terminal(&session, &block) {
                    return;
                }
                self.apply_block_activity(session, block, sample);
            }
            Msg::SessionContext { directory, value } => {
                if !self.finish_session_context(&directory, value) {
                    return;
                }
            }
            Msg::SessionContextRefresh => {
                self.refresh_session_context();
                cx.notify();
            }
            Msg::TerminalSample(sample) => {
                let accepted = self.accepted_epoch();
                if let Some(ctl) = self.control_state.installed()
                    && self.current_control(accepted)
                    && self.has_terminal(&sample.session, &sample.block)
                {
                    let shown_block = (sample.session == self.shown_id()).then(|| sample.block.clone());
                    sample.apply(&ctl.client_id, accepted, &mut self.activity);
                    if let Some(block) = shown_block {
                        self.sync_pane_window_title(&block, cx);
                    }
                }
            }
            Msg::SidebarHost(update) => {
                if !self.apply_sidebar_host_update(update, cx) {
                    return;
                }
                if self.switcher.is_some() {
                    self.switcher_clamp_selection(cx);
                }
            }
            Msg::HostLinks => self.host_links_changed(cx),
            Msg::HostProbed { canonical, req_id, result } => self.on_host_probed(canonical, req_id, result, cx),
            Msg::HostSwitchReady { seq, host_name, attached, list_at, attach_outcome, folder_notice } => {
                self.on_host_switch_ready(seq, host_name, attached, list_at, attach_outcome, folder_notice, cx);
                return;
            }
            Msg::HostSwitchFailed { seq, canonical, host_name, error, attach_outcome } => {
                self.on_host_switch_failed(seq, canonical, host_name, error, attach_outcome, cx);
                return;
            }
            Msg::PassiveHomeResolved { seq, resolution } => {
                self.on_passive_home_resolved(seq, resolution);
            }
            Msg::HomeSynced { seq, report } => {
                if !self.home_sync_repair.finish(Some(seq)) {
                    self.sync_home_hosts(true, cx);
                    return;
                }
                if !crate::home_sync::HOST_WRITES.admits(report.write_gen) {
                    self.sync_home_hosts(true, cx);
                    return;
                }
                let saved = match self.home_sync.persist_report(&report, &self.local_server, &self.settings) {
                    Ok((saved, _)) => saved,
                    Err(err) => {
                        self.toast(err, true);
                        return;
                    }
                };
                self.publish_synced_home(&report, saved, cx);
            }
        }
        cx.notify();
    }

    #[cfg(feature = "terminal-a11y-viewport-lab")]
    pub(crate) fn fixture_pane_confirmed(&self, block: &str) -> bool {
        self.current_control(self.last_direct_epoch())
            && !self.is_switching()
            && !self.has_chosen_host_switch()
            && !self.was_destroyed()
            && !self.announced_after(self.shown_id(), self.view_floor())
            && self.local_pane_focus.as_ref().is_none_or(|focus| !focus.unanswered())
            && self.pending_pane_focus().is_none()
            && self.main_focused_block() == Some(block)
            && self.is_terminal_block(block)
            && self.terminals.follows(block)
            && !self.terminals.is_suppressed(block)
            && self.term_error(block).is_none()
            && self.resume_card.is_none()
    }

    /// Records the shown session as the one to reopen on the next launch.
    fn remember_shown(&self) {
        if self.role == WorkspaceRole::Quick
            || self.record_held
            || self.launch_window
            || matches!(self.status(), Link::Paused { .. } | Link::Failed(_) | Link::StartupFailed(_))
        {
            return;
        }
        crate::last_session::remember(self.endpoint(), self.displayed.shown_id(), &self.settings.remote_hosts);
    }
}

pub(crate) mod create_notice;
use create_notice::CreatedThing;
pub(crate) use create_notice::{creation_error_toast, shell_creation_error};

#[cfg(test)]
pub(crate) use clipboard::tests::with_pending_clipboard_read;
#[cfg(test)]
mod creation_tests;
#[cfg(test)]
mod refresh_tests;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
use crate::{
    attention::TabFlags,
    chrome::tab_drag::Move as TabMove,
    remote::{Code, Refusal},
};
#[cfg(test)]
use command_dispatch::move_tab_payload;
#[cfg(test)]
use rex_core::pane::Pane;
#[cfg(test)]
use session_switch::tab_number;
#[cfg(test)]
use switching::{PendingHostSwitch, TabTarget};
