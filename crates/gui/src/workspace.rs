//! The window's root: one attached Rex session, its terminals, and the
//! state of everything drawn around them.
//!
//! The connection hears from every session on the server, so the sidebar's
//! list of sessions and their activity stay current. Only the shown session's
//! terminals are streamed, sized and colored; others may stay attached for Undo.

use std::{
    collections::{HashMap, HashSet},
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

use crate::{
    activity::StatusSample,
    attachments::{Attachments, ShownCheck, ShownLease},
    commands::Fold,
    desktop_a11y::SystemContrast,
    drag_resize::DragUpdate,
    motion::{self, Feel, Spring, Style, SystemMotion},
    theme::{Theme, alpha, color},
};

mod appearance;
pub(crate) use appearance::{EditorThemePreview, refresh_component_theme, set_editor_theme_preview};
use appearance::{TerminalDefaults, ThemeDelivery};
pub use appearance::{is_dark, sync_component_theme};
pub(crate) mod attach_failure;
mod badge_sources;
mod clipboard;
pub(crate) use clipboard::{mark_explicit_clipboard_write, write_explicit_clipboard};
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
use control_state::{Back, ControlState};
mod displayed;
use displayed::{Displayed, RecoveredDisplay, RecoveryRejected, ShownInventory};
mod copy_feedback;
pub use copy_feedback::{Chip, Shine};
mod copy_mode;
mod directory;
pub(crate) use directory::PathBrowserConnection;
mod drag_geometry;
pub(crate) use drag_geometry::GeometryCapture;
pub(crate) mod file_transfer;
mod float_tab;
mod home_hosts;
mod host_connection;
#[allow(unused_imports, reason = "Preserve the workspace path for the host switch error formatter.")]
pub use host_connection::host_switch_error_toast;
pub use host_connection::prune_all_ssh_tunnels;
use host_connection::{RestoreFallback, prune_ssh_tunnels};
mod host_sidebar;
pub(crate) use host_sidebar::session_fold_key;
#[allow(unused_imports, reason = "Preserve the workspace paths for the sidebar sizing helpers.")]
pub use host_sidebar::{NARROW_WIDTH, narrow_sidebar_step};
mod image_paste;
pub(crate) use image_paste::install_pane_clipboard;
#[path = "insert_file.rs"]
mod insert_file;
mod keyboard;
use keyboard::{EmptyPreedit, KeyRepeat, RepeatKey, TypedBy, shortcut_for_press};
pub use keyboard::{LEADER_WAIT, SendBackTab, SendTab, bind_keys, shortcut, shortcut_with_physical};
mod link_consent;
pub(crate) mod mouse_reports;
mod move_tab;
mod navigation;
mod notifications;
pub use notifications::Toast;
pub(crate) use notifications::activate_notification;
use notifications::activate_notification_window;
mod open_target;
mod ordered_queue;
mod pane_availability;
mod pane_focus;
pub(crate) mod pane_gestures;
pub use pane_gestures::{Drag, SelectionDrag};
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
mod script_actions;
pub(crate) use script_actions::ActionOrigin;
mod dropped_events;
pub(crate) mod script_questions;
mod session_activity;
mod session_context;
pub use session_activity::TerminalSample;
use session_activity::read_activity;
mod session_switch;
pub use session_switch::{ExactSwitch, SwitchHandoff};
mod settings_adoption;
use settings_adoption::{terminal_family, use_ssh_agent};
mod settings_windows;
mod shell_creation;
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
use terminal_streams::{FollowerHandle, StreamData, TerminalStreams};
pub(crate) mod tiled_drag;
mod transfer_tab;
mod undo_close;
pub use undo_close::UndoOutcome;
mod window_resize;
pub(crate) use window_resize::WindowResize;
pub(crate) mod window_state;
pub(crate) use move_tab::{last_window_quits, move_pending, pending_ssh_tunnels, quit_if_idle};
use ordered_queue::{Ordered, OrderedTx, focus_target_gone, run_ordered};
use pane_focus::{FocusCompletion, FocusOrder, FocusView, LocalPaneFocus};
use switching::{DestroyedSuccessor, NotificationRaise, SessionCompletion, SwitchIntent, SwitchReply, SwitchState};

/// Results of work done on the network runtime.
pub enum Msg {
    ClosePolicyPrompt(Vec<crate::closing::UndoableClose>),
    ReconcilePresenters(Vec<presenters::Token>),
    SubmitPresenterSplit(shell_creation::PresenterSplit),
    PresenterLayout(presenter_layout::Ready),
    SubmitSurface(presenter_window::surface_target::SurfaceSubmission),
    PaneWindowNotice {
        origin: SurfaceTarget,
        text: &'static str,
        fallback: bool,
    },
    PostRestoreView {
        token: PresenterToken,
        control_id: u64,
        connection: u64,
        session: String,
        view: Option<Value>,
    },
    Attached {
        id: u64,
        attachment: Attachment,
        notice: Option<attach_failure::StartupNotice>,
        attach_outcome: Option<session::AttachOutcome>,
    },
    Failed {
        id: u64,
        failure: attach_failure::StartupFailure,
        attach_outcome: Option<session::AttachOutcome>,
    },
    View {
        control_id: u64,
        connection: u64,
        session: String,
        view: Value,
    },
    Refreshed {
        control_id: u64,
        connection: u64,
        session: String,
        reply: refresh::Reply,
    },
    PanePaste(image_paste::PanePaste),
    DragResizeResult {
        control_id: u64,
        update: DragUpdate,
        result: anyhow::Result<u64>,
        unanswered_notice: Option<String>,
    },
    DragViewResult {
        control_id: u64,
        update: DragUpdate,
        result: anyhow::Result<Value>,
    },
    PaneDrop(tiled_drag::protocol::Update),
    FloatTab(float_tab::Update),
    TiledHover(tiled_drag::hover::Focus, anyhow::Result<bool>),
    RecoveredView {
        control_id: u64,
        connection: u64,
        session: String,
        lease: ShownLease,
        restoring: bool,
        view: Result<Value, String>,
        attach_outcome: Option<session::AttachOutcome>,
    },
    MouseModeChecked(mouse_reports::CheckedMode),
    ThemeAttachmentChecked(ShownCheck),
    /// Every session, as read at an event `seq` on the connection of a
    /// `SessionList` epoch.
    Sessions(Vec<SessionEntry>, u64, u64, Instant),
    Repaired(dropped_events::Repaired),
    TabTransferred {
        stamp: transfer_tab::Stamp,
        outcome: transfer_tab::Outcome,
    },
    DirectTabReorderSettled,
    TabReordered {
        control_id: u64,
        connection: u64,
        session: String,
        token: u64,
        result: Result<u64, String>,
    },
    TabOrderView {
        control_id: u64,
        connection: u64,
        session: String,
        token: u64,
        /// The order read to confirm the move, when it came back at least as
        /// new as the move's revision.
        view: Option<Value>,
    },
    Switched {
        control_id: u64,
        connection: u64,
        seq: u64,
        session_id: String,
        view: Value,
        exact: Option<ExactSwitch>,
        shown: oneshot::Sender<SwitchHandoff>,
        attach_outcome: Option<session::AttachOutcome>,
    },
    SwitchFailed {
        control_id: u64,
        connection: u64,
        seq: u64,
        target: Option<String>,
        error: Option<String>,
        attach_outcome: Option<session::AttachOutcome>,
    },
    MainTabCreated {
        control_id: u64,
        connection: u64,
        navigation: u64,
        created: Option<(String, u64)>,
    },
    CreateUnconfirmed {
        control_id: u64,
        text: String,
    },
    SessionCreateUnconfirmed {
        control_id: u64,
        text: String,
    },
    Status(String),
    /// A toast that reports, not warns.
    Note(String),
    SessionFolderFallback(String),
    /// A launch window's session is empty with nothing running, and stays
    /// because it was the host's last one.
    LaunchSessionKept {
        connection: u64,
        session: String,
        /// The empty revision the server confirmed.
        revision: u64,
    },
    /// A held block's stream ended, but the server still has the pane.
    RepairClosedStream {
        block: String,
        stream: FollowerHandle,
    },
    /// A terminal's program status records, read when its stream opens or,
    /// in other sessions, after connecting.
    Activity {
        connection: u64,
        session: String,
        block: String,
        sample: StatusSample,
    },
    TerminalSample(TerminalSample),
    SessionContext {
        directory: String,
        value: Option<(String, Option<String>)>,
    },
    SessionContextRefresh,
    BadgeObserversChanged,
    /// Every terminal's records in a session, read after events were lost.
    SessionActivity {
        client: String,
        connection: u64,
        session: String,
        revision: u64,
        terminals: Vec<(String, Option<StatusSample>)>,
    },
    NavigateFinished(navigation::Stamp, navigation::Update),
    /// The server, not the local view, decides which session a close restored.
    UndoFinished {
        connection: u64,
        navigation: u64,
        outcome: UndoOutcome,
        settled: watch::Sender<()>,
    },
    /// The server-side last-tab checks passed; treat handover as a local close.
    SessionEnding {
        connection: u64,
        session: String,
    },
    /// A session this window set out to close stays, or may: the close
    /// failed or went unanswered, or the session was the host's only one or
    /// had a tab again.
    SessionKept {
        connection: u64,
        session: String,
    },
    PresentedCloseSettled(CloseTicket),
    PresentedPaneClosed(CloseTicket),
    /// A tab made in a session the window wasn't showing, to show there.
    NewTabIn {
        control_id: u64,
        connection: u64,
        navigation: u64,
        session: String,
        result: anyhow::Result<Option<String>>,
    },
    NavigationError {
        connection: u64,
        navigation: u64,
        error: String,
    },
    OtherTabAction {
        server: String,
        connection: u64,
        navigation: Option<u64>,
        session: String,
        window: String,
        item: crate::tab_menu::Item,
        result: Result<Value, String>,
    },
    /// A session's unwrapped `session.view` (or error) fetched for the sidebar
    /// tab hierarchy.
    SessionView {
        epoch: u64,
        session: String,
        from_refresh: bool,
        result: Result<Value, String>,
    },
    /// Whether the server still has a session the list no longer shows.
    Probed {
        connection: u64,
        session: String,
        gone: bool,
    },
    /// What `server.version` said about the server this window is on.
    ServerVersion(rex_core::session::ServerVersion),
    /// What `client.keymap` answered.
    Keymap {
        client: String,
        incarnation: u64,
        connection: u64,
        request: u64,
        value: Option<Value>,
        ready: Option<oneshot::Sender<()>>,
    },
    /// What `block_creator.list` answered.
    Creators {
        client: String,
        incarnation: u64,
        connection: u64,
        fetch: rex_core::refresh::CreatorFetch,
        seq: Option<u64>,
        value: Option<Value>,
    },
    /// A truncated scan needs admission before the picker reads its stored list.
    PortPreview(crate::forward::Stamp, u64, Value),
    PortHints(crate::forward::Scan, crate::forward::PortList),
    /// The reconnected control socket can close dial blocks again.
    ForwardCleanupReady(u64),
    /// Actions a script's `client.action` asked this client to perform.
    ClientActions(Vec<Value>),
    /// The step an onboarding block reported when it was first seen.
    OnboardingStep {
        block: String,
        step: String,
    },
    SidebarHost(crate::sidebar_hosts::SidebarHostUpdate),
    /// Settings > Remote Hosts connected to or disconnected from a host.
    HostLinks,
    /// Result of a one-shot `session.list` probe against a non-current host.
    HostProbed {
        canonical: String,
        req_id: u64,
        result: std::result::Result<Vec<SessionEntry>, rex_core::control::ProbeError>,
    },
    /// Pre-flight connection and attach succeeded for a cross-host switch.
    HostSwitchReady {
        seq: u64,
        host_name: String,
        attached: rex_core::session::AttachedHost,
        list_at: Instant,
        attach_outcome: Option<session::AttachOutcome>,
        folder_notice: Option<String>,
    },
    /// Pre-flight cross-host switch failed; the current workspace stays alive.
    HostSwitchFailed {
        seq: u64,
        canonical: String,
        host_name: String,
        error: rex_core::session::HostSwitchError,
        attach_outcome: Option<session::AttachOutcome>,
    },
    PassiveHomeResolved {
        seq: u64,
        resolution: rex_core::hosts::HomeResolution,
    },
    /// Latest shared home host list sync result.
    HomeSynced {
        seq: u64,
        report: Box<crate::home_sync::HomeFetchReport>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Connecting,
    Up,
    /// Reconnecting, with why it dropped.
    Lost(String),
    /// Back after a drop; the indicator shows a check, then leaves.
    Restored(Instant),
    Failed(String),
    StartupFailed(attach_failure::StartupFailure),
    /// Explicitly paused by the user; holds the last session ID/label so
    /// resuming can reattach to it without restarting any server.
    Paused {
        host_name: String,
        resume_session: Option<String>,
    },
    /// Explicitly disconnected from Settings > Remote Hosts. Unlike a pause
    /// this lasts only as long as the app, and choosing the host connects to
    /// it again.
    Disconnected {
        host_name: String,
        resume_session: Option<String>,
    },
}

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
    /// Keys, mouse reports and pastes for the terminals, in order.
    input: Option<TerminalInput>,
    // The window and global event sources outlive this root on a host switch.
    _subscriptions: Vec<Subscription>,
    _message_pump: gpui_kit::Task<()>,
    _host_links: gpui_kit::Task<()>,
    tab_transfers: transfer_tab::Transfers,
    local_pane_focus: Option<LocalPaneFocus>,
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
    bulk_batch: u64,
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
    /// The toolbar, sidebar or find bar control whose tooltip is due.
    pub hover_tip: Option<crate::tooltip::Shown>,
    /// A tab's card that a press or a key took down, which stays down until
    /// the pointer leaves the tab.
    pub tip_dismissed: Option<String>,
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
    pub link_pulse: Instant,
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
    high_contrast: bool,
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
    pub(crate) onboarding_footer_focus: Option<crate::onboarding::OnboardingFooterFocus>,
    /// The session the walkthrough was opened from, to return to.
    pub(crate) onboarding_return: Option<String>,
    /// The finished walkthrough's session, destroyed once the window has
    /// moved off it.
    pub(crate) onboarding_done: Option<String>,
    /// Whether the settings file was missing when this window opened.
    first_run: bool,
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
    pub key_state: crate::server_keymap::KeyState,
    key_repeat: Option<(RepeatKey, KeyRepeat)>,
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

#[derive(Debug, PartialEq)]
enum ClosesWith {
    Never,
    /// Waits for the session the window creates.
    Created,
    /// The session, and the block that runs the command in it.
    Session {
        id: String,
        block: Option<String>,
    },
}

impl ClosesWith {
    /// Windows opened with `-e`, `--dir` or `--title` end with their session,
    /// as a terminal opened for one folder or program does.
    fn for_opening(opening: &Opening) -> Self {
        match opening {
            Opening::NewSession(shell) if shell.launched => Self::Created,
            _ => Self::Never,
        }
    }

    fn is(&self, session: &str) -> bool {
        matches!(self, Self::Session { id, .. } if id == session)
    }

    /// The launched pane's exit counts only in the session it was launched
    /// in. Moved elsewhere, it is a pane like any other there.
    fn fresh_ends(&self, shown: &str) -> crate::closing::Ends {
        let mut ends = crate::closing::Ends::default();
        if let Self::Session { id, block: Some(block) } = self
            && id == shown
        {
            ends.launched(block);
        }
        ends
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkspaceRole {
    Normal,
    Quick,
}

/// Which session a workspace window opens on.
#[derive(Clone, Debug, PartialEq)]
pub enum Opening {
    /// Only the Quick Terminal identity on the chosen host.
    QuickTerminal,
    /// An explicit session query, or with no query, the first session or a new main.
    Pick(Option<String>),
    /// The session with this ID, else the first one, else a new one named
    /// main. A session from an earlier run may be gone, which isn't a
    /// failure.
    Restore(String),
    /// A new session, named by the server unless the shell has a label. A
    /// server shows one tab per session at a time, so a second window on
    /// the same session would only mirror the first.
    NewSession(Box<crate::launch_request::Shell>),
    /// A selected destination that must be confirmed without opening another one.
    Exact(ExactOpening),
    Restart(crate::updates::restart::Target),
    /// Exact ID: a missing destination must not open a different session.
    Transferred {
        id: String,
        tab: String,
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExactOpening {
    id: String,
    label: String,
    place: ExactPlace,
}

#[derive(Clone, Debug, PartialEq)]
enum ExactPlace {
    Session,
    Tab(String),
    Pane(String),
}

impl ExactOpening {
    fn from_target(target: &session::HostTarget) -> Option<Self> {
        use session::HostTarget::*;
        let (id, label, place) = match target {
            ExactSession { id, label } => (id, label, ExactPlace::Session),
            ExactTab { id, label, window } => (id, label, ExactPlace::Tab(window.clone())),
            ExactPane { id, label, block } => (id, label, ExactPlace::Pane(block.clone())),
            _ => return None,
        };
        Some(Self { id: id.clone(), label: label.clone(), place })
    }

    fn host_target(self) -> session::HostTarget {
        let Self { id, label, place } = self;
        match place {
            ExactPlace::Session => session::HostTarget::ExactSession { id, label },
            ExactPlace::Tab(window) => session::HostTarget::ExactTab { id, label, window },
            ExactPlace::Pane(block) => session::HostTarget::ExactPane { id, label, block },
        }
    }
}

#[derive(Debug, PartialEq)]
enum InitialSession<'a> {
    Resolve(&'a str),
    Attach(&'a str),
    Transfer { id: &'a str, tab: &'a str, name: &'a str },
    Create(Option<&'a str>),
}

impl Opening {
    fn initial_session<'a>(&'a self, sessions: &'a [session::SessionEntry]) -> anyhow::Result<InitialSession<'a>> {
        let existing = match self {
            Self::NewSession(shell) => return Ok(InitialSession::Create(shell.label.as_deref())),
            Self::Exact(_) | Self::Restart(_) => anyhow::bail!("exact openings require target confirmation"),
            Self::QuickTerminal => anyhow::bail!("Quick Terminal requires its host record"),
            Self::Transferred { id, tab, name } => return Ok(InitialSession::Transfer { id, tab, name }),
            Self::Pick(Some(query)) => return Ok(InitialSession::Resolve(query)),
            Self::Pick(None) => sessions.first(),
            Self::Restore(id) => crate::last_session::pick(sessions, id),
        };
        Ok(existing.map_or(InitialSession::Create(Some("main")), |s| InitialSession::Attach(&s.id)))
    }
}

fn ordinary_options(cx: &App, restart: Option<window_state::Record>) -> (WindowOptions, window_state::Launch) {
    let shadow = if cx.compositor_name() == "X11" { 2.0 * crate::chrome::WINDOW_SHADOW } else { 0.0 };
    // X11 measures the minimum against the CSD buffer; reserve the shared shadow on both sides
    // so its visible frame matches Wayland's 720 × 524 minimum.
    let minimum = size(px(720. + shadow), px(524. + shadow));
    let launch = window_state::Launch::new(cx, minimum, restart);
    let options =
        WindowOptions { window_bounds: Some(launch.bounds), window_min_size: Some(minimum), ..window_options(cx) };
    (options, launch)
}

pub(crate) fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        app_id: Some(crate::DESKTOP_APP_ID.into()),
        icon: crate::icons::window_icon(cx.compositor_name()),
        window_decorations: Some(WindowDecorations::Client),
        // Required for client-side rounded corners and drop shadows on Linux.
        window_background: WindowBackgroundAppearance::Transparent,
        ..gpui_kit::component::TitleBar::window_options()
    }
}

/// Opens a workspace window on `server`. Each window has its own
/// connection, so closing one leaves the others and every session running.
pub fn open_workspace(
    rt: Handle,
    local_server: String,
    server: String,
    opening: Opening,
    started_via_cli_server: bool,
    publication: crate::activation::Publication,
    cx: &mut App,
) -> anyhow::Result<()> {
    window_state::install(cx);
    let restart = match &opening {
        Opening::Restart(target) => Some(target.geometry),
        _ => None,
    };
    let (mut options, launch) = ordinary_options(cx, restart);
    if let Opening::NewSession(shell) = &opening
        && let Some(id) = &shell.app_id
    {
        options.app_id = Some(id.clone());
    }
    open_window(rt, local_server, server, opening, started_via_cli_server, options, Some((launch, publication)), cx)?;
    Ok(())
}

pub(crate) fn open_quick_workspace(
    rt: Handle,
    local_server: String,
    server: String,
    source: Option<crate::quick_terminal::placement::Source>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Workspace>> {
    let options = crate::quick_terminal::placement::ordinary_options(source, cx);
    open_window(rt, local_server, server, Opening::QuickTerminal, false, options, None, cx)
}

#[allow(clippy::too_many_arguments)]
fn open_window(
    rt: Handle,
    local_server: String,
    server: String,
    opening: Opening,
    started_via_cli_server: bool,
    options: WindowOptions,
    ordinary: Option<(window_state::Launch, crate::activation::Publication)>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Workspace>> {
    // Only a launch falls back; a host resumed or switched to on purpose
    // shows why it failed.
    let falls_back = crate::last_session::falls_back(&opening, &server, &local_server, started_via_cli_server);
    let activation_runtime = rt.clone();
    let transferred = matches!(opening, Opening::Transferred { .. });
    let (launch, publication) = ordinary.unzip();
    let handle = cx.open_window_sync(options, |window, cx| {
        crate::chrome::watch_window_buttons(window);
        if transferred
            && raw_window_handle::HasWindowHandle::window_handle(window)
                .is_ok_and(|handle| matches!(handle.as_raw(), raw_window_handle::RawWindowHandle::Wayland(_)))
        {
            window.on_next_frame(|window, cx| {
                cx.activate(true);
                window.activate_window();
            });
        }
        cx.new(|cx| {
            if let Some(launch) = launch {
                launch.apply(window, cx);
            } else {
                crate::quick_terminal::placement::correct_initial_size(window, cx);
            }
            Workspace::build_base(
                rt,
                local_server,
                server,
                Default::default(),
                Some(&opening),
                started_via_cli_server,
                window,
                cx,
            )
        })
    })?;
    // A starter must publish before it can attach or create a session.
    let advertised = match publication {
        Some(_) => crate::activation::publish(handle, &activation_runtime, cx),
        None => crate::activation::publish_quick(handle, &activation_runtime, cx),
    };
    let warning = match (publication, advertised) {
        (_, Ok(())) => false,
        (None | Some(crate::activation::Publication::Required), Err(error)) => {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return Err(error.context(crate::activation::Unpublished));
        }
        (_, Err(error)) => {
            eprintln!("rex-gui: {}: {error:#}", crate::activation::Unpublished);
            true
        }
    };
    handle.update(cx, |ws, _, cx| {
        ws.start_opening(opening);
        ws.falls_back = falls_back && !matches!(ws.status(), Link::Paused { .. });
        if warning {
            ws.toast("Desktop relaunch is unavailable for this window.", true);
            cx.notify();
        }
    })?;
    Ok(handle)
}

pub(crate) use notifications::raise_window;

/// Every workspace window, to apply a change of settings to all of them.
pub fn workspace_windows(cx: &App) -> Vec<WindowHandle<Workspace>> {
    cx.windows().into_iter().filter_map(|w| w.downcast::<Workspace>()).collect()
}

#[cfg(test)]
thread_local! {
    pub(crate) static QUICK_ATTACH_SUBMISSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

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

    fn refresh_motion(&mut self, cx: &mut App) -> bool {
        let next = motion::configured(self.settings.animation_style, cx);
        if next == self.motion {
            return false;
        }
        self.motion = next;
        if next == Style::Off {
            self.shine = None;
        }
        true
    }

    fn walkthrough_on_open(opening: &Opening) -> bool {
        // The walkthrough must not take over a window opened on an explicit session or command.
        let explicit = match opening {
            Opening::Pick(Some(_)) | Opening::Exact(_) | Opening::Restart(_) | Opening::QuickTerminal => true,
            Opening::NewSession(shell) => shell.launched,
            _ => false,
        };
        !explicit && !crate::settings::Settings::file_exists()
    }

    fn start_opening(&mut self, opening: Opening) {
        use attach_failure::{PendingAttach, RetryTarget};
        if matches!(opening, Opening::Restart(_)) {
            // Keep the pinned identity until finish_attached, including across a failed attempt.
            self.start_attach(RetryTarget::Original(opening));
            return;
        }
        if matches!(opening, Opening::QuickTerminal) {
            self.role = WorkspaceRole::Quick;
        }
        self.closes_with_session = ClosesWith::for_opening(&opening);
        self.launch_window |= self.closes_with_session == ClosesWith::Created;
        if self.settings.is_host_paused(self.endpoint()) {
            let host_name = self.settings.host_name(self.endpoint()).unwrap_or_else(|| "Remote Host".to_owned());
            let resume_session = match &opening {
                Opening::Restore(id) | Opening::Transferred { id, .. } => Some(id.clone()),
                _ => None,
            };
            self.control_state.pause(host_name, resume_session);
            self.pending_attach = Some(PendingAttach::new(RetryTarget::Original(opening)));
            return;
        }
        // A window opened on a host the user disconnected from waits to be
        // told to connect, as one on a paused host does.
        if crate::host_link::is_disconnected(self.endpoint()) {
            let host_name = self.settings.host_name(self.endpoint()).unwrap_or_else(|| "Remote Host".to_owned());
            let resume_session = match &opening {
                Opening::Restore(id) | Opening::Transferred { id, .. } => Some(id.clone()),
                _ => None,
            };
            self.control_state.disconnect_here(host_name, resume_session);
            self.pending_attach = Some(PendingAttach::new(RetryTarget::Original(opening)));
            return;
        }
        self.start_attach(RetryTarget::Original(opening));
        #[cfg(test)]
        if self.is_quick_terminal() && self.pending_attach.as_ref().and_then(PendingAttach::active_id).is_some() {
            QUICK_ATTACH_SUBMISSIONS.set(QUICK_ATTACH_SUBMISSIONS.get() + 1);
        }
    }

    /// A window on a host already attached to. `fallback` is the toast of a
    /// window opened on This Computer because the host it was reopening
    /// couldn't be reached.
    #[allow(clippy::too_many_arguments)]
    fn from_attached(
        rt: Handle,
        local_server: String,
        attached: rex_core::session::AttachedHost,
        remote_control_host: Option<crate::settings::remote_control::HostIdentity>,
        list_at: Instant,
        mut sidebar: host_sidebar::Handoff,
        fallback: Option<String>,
        intent: SwitchIntent,
        launch_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut ws = Self::build_base(
            rt,
            local_server,
            attached.server,
            std::mem::take(&mut sidebar.picker),
            None,
            false,
            window,
            cx,
        );
        ws.launch_window = launch_window;
        ws.remote_control.pin_host(remote_control_host);
        ws.restore_host_sidebar(sidebar, window, cx);
        if let Some(text) = fallback {
            ws.record_held = true;
            ws.toast(text, true);
        }
        ws.finish_attached(
            Attachment {
                quick: None,
                connection: attached.connection,
                instance_id: attached.instance_id,
                ctl: attached.ctl,
                events: attached.events,
                session_id: attached.session_id,
                view: attached.view,
                sessions: attached.sessions,
                seq: attached.seq,
                list_at,
            },
            cx,
        );
        if intent == SwitchIntent::Chosen {
            ws.unread_hold = Default::default();
        }
        ws.take_unseen();
        ws
    }

    #[allow(clippy::too_many_arguments)]
    fn build_base(
        rt: Handle,
        local_server: String,
        server: String,
        host_sessions: crate::switcher::HostSessionCache,
        opening: Option<&Opening>,
        started_via_cli_server: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let role =
            if matches!(opening, Some(Opening::QuickTerminal)) { WorkspaceRole::Quick } else { WorkspaceRole::Normal };
        let first_run = role == WorkspaceRole::Normal && opening.is_some_and(Self::walkthrough_on_open);
        let (terminals, (inbox, data_rx)) = TerminalStreams::new();
        let (msg_tx, msg_rx) = mpsc::unbounded_channel();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.on_blur(&focus, window, |ws, _, _| {
            ws.surface.typed_by = None;
            ws.surface.empty_preedit = EmptyPreedit::Idle;
        }));
        let toolbar_focus = cx.focus_handle();
        subscriptions.push(cx.on_focus_lost(window, |ws, window, cx| {
            if window.focus_lost_restore_target(cx).as_ref() == Some(&ws.toolbar.focus) {
                ws.surface.focus.focus(window, cx);
            }
        }));

        subscriptions.push(cx.on_app_quit(|ws, _| {
            ws.cancel_tiled_drag();
            ws.cancel_geometry_capture();
            std::future::ready(())
        }));

        // A platform resize can be followed by mouse-up before another layout.
        subscriptions.push(cx.observe_window_bounds(window, |ws, window, cx| {
            if !ws.is_quick_terminal() {
                window_state::observe(window, cx, false);
            }
            ws.observe_window_viewport(window, cx);
            if ws.geometry_bounds_changed(window) {
                cx.notify();
            }
        }));

        // Kept current here, not only when drawing: a compositor can hide the
        // window without letting it draw again.
        crate::updates::idle::visibility(window, window.is_visible(), cx);
        subscriptions.push(cx.observe_in(&cx.entity(), window, |ws, _, window, cx| {
            crate::updates::idle::workspace_changed(ws, window, cx);
        }));
        subscriptions.push(cx.observe_window_activation(window, |ws, window, cx| {
            crate::updates::idle::interrupt(cx);
            ws.surface.window_active = window.is_window_active();
            ws.reset_cursor_blink_at(Instant::now());
            ws.badge_front_changed(cx);
            if ws.is_quick_terminal() {
                crate::quick_terminal::activation_changed(window, cx);
            } else {
                crate::activation::focus_changed(window, cx);
                // With several windows, the one used last is the one to reopen.
                if ws.surface.window_active {
                    if let Some(route) = &mut ws.restored_ssh {
                        route.revealed = true;
                    }
                    window_state::observe(window, cx, true);
                    crate::global_shortcut::focused(window, cx);
                    ws.remember_shown();
                } else {
                    window_state::blur(window, cx);
                }
            }
            if !ws.surface.window_active {
                // Ctrl can be released while another window has the keyboard.
                ws.surface.link_ctrl = false;
                ws.sidebar_swipe = Default::default();
                ws.surface.typed_by = None;
                ws.surface.empty_preedit = EmptyPreedit::Idle;
                ws.surface.held_terminal_keys.clear();
                if let Some(pending) = &mut ws.pending_attach {
                    pending.quick_keys.clear();
                }
                ws.sidebar_resize = None;
                ws.surface.header_press = None;
                ws.sidebar_top_press = None;
                // A platform grab can deliver the release after deactivation.
                #[cfg(feature = "terminal-bench")]
                crate::terminal_bench::tab_drag::while_held(window, "activation-loss");
                ws.cancel_shelf_press();
                ws.cancel_tiled_drag();
                ws.cancel_geometry_capture();
                ws.close_resume_card(window, cx);
                ws.tab_reorder.cancel();
            }
            cx.notify();
        }));
        subscriptions.push(cx.observe_window_visibility(window, |ws, visibility, window, cx| {
            crate::updates::idle::visibility(window, visibility.is_visible(), cx);
            // Wayland starts visible until the compositor reports suspension.
            if visibility.is_visible()
                && !ws.sidebar_window_visible
                && let Some(route) = &mut ws.restored_ssh
            {
                route.revealed = true;
            }
            ws.sidebar_window_visible = visibility.is_visible();
            ws.reset_cursor_blink_at(Instant::now());
            ws.reconcile_sidebar_hosts();
            cx.notify();
        }));
        subscriptions.push(cx.observe_window_appearance(window, |ws, window, cx| {
            ws.system_appearance_changed(is_dark(window.appearance()), cx);
        }));

        let settings = crate::settings::Settings::load();
        use_ssh_agent(&settings);
        Self::read_terminal_faces(terminal_family(&settings), cx);
        let message_pump = Self::pump_msgs(window.window_handle(), msg_rx, cx);
        Self::pump_data(inbox, data_rx, cx);
        // Settings > Remote Hosts connects to and disconnects from hosts the
        // window observes or shows, so a change there reaches every window.
        let host_links = {
            let mut links = crate::host_link::changes();
            let tx = msg_tx.clone();
            cx.spawn(async move |_, _| {
                while links.changed().await.is_ok() {
                    if tx.send(Msg::HostLinks).is_err() {
                        return;
                    }
                }
            })
        };
        cx.on_release(|ws, cx| ws.retire_presenters(cx)).detach();
        let window_id = window.window_handle().window_id();
        let workspace = cx.weak_entity();
        subscriptions.push(cx.on_window_closed(move |cx, closed| {
            if closed == window_id {
                crate::tooltip::forget_window(closed.as_u64());
                if role == WorkspaceRole::Quick {
                    crate::quick_terminal::closed(closed, cx);
                }
                presenter_window::retire_closed_workspace(workspace.clone(), cx);
                let _ = workspace.update(cx, |ws, _| {
                    ws.cancel_geometry_capture();
                    ws.connection_receipt.clear();
                    ws.file_choice = None;
                    if let Some(input) = ws.input.take() {
                        input.close();
                    }
                    ws.surface.held_terminal_keys.clear();
                });
            }
        }));

        // Port forwards belong to the window. A configured SSH transport may
        // still be serving sidebars in other windows.
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |ws, cx| {
                if ws.defer_transfer_close(window, cx) {
                    return false;
                }
                ws.stop_all_forwards();
                ws.prune_after_close(cx);
                true
            })
            .unwrap_or(true)
        });

        window.set_rem_size(px(14.0));
        crate::settings_window::kit::set_icon_style(settings.icon_style, cx);
        let motion = motion::configured(settings.animation_style, cx);
        crate::scrollbars::follow_motion(settings.animation_style, cx);
        subscriptions.push(cx.observe_global::<SystemMotion>(|ws, cx| {
            if ws.refresh_motion(cx) {
                cx.notify();
            }
        }));
        match settings.host_name(&server) {
            None => window.set_window_title(crate::DESKTOP_APP_NAME),
            Some(name) => window.set_window_title(&format!("{} — {name}", crate::DESKTOP_APP_NAME)),
        }
        subscriptions.push(cx.observe_global::<SystemContrast>(|ws, cx| {
            ws.high_contrast = SystemContrast::enabled(cx);
            cx.notify();
        }));
        let appearance = settings.color_scheme.as_appearance();
        let dark = settings.effective_dark(is_dark(window.appearance()));
        let slot = settings.extended_palette_enabled(dark);
        let saved_theme = settings.themes().theme(dark);
        let theme = EditorThemePreview::get(cx).unwrap_or(&saved_theme).clone();
        let saved_defaults = TerminalDefaults::new(&saved_theme, slot);
        let display_defaults = TerminalDefaults::new(&theme, slot);
        subscriptions.push(cx.observe_global::<crate::desktop_theme::DesktopTheme>(Self::desktop_theme_changed));
        subscriptions.push(cx.observe_global::<EditorThemePreview>(Self::refresh_display_theme));
        subscriptions.push(cx.observe_global::<crate::desktop_text::DesktopTextSize>(|ws, cx| {
            if ws.settings.toolbar_layout.has_sidebar()
                && ws.settings.sidebar_text_size == crate::settings::SidebarTextSize::System
            {
                cx.notify();
            }
        }));
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, Self::sync_window_theme);
        });
        let above = !settings.toolbar_layout.has_sidebar();
        let sidebar_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let _sidebar_filter_sub = Self::subscribe_sidebar_filter(&sidebar_filter, window, cx);
        let attention = crate::attention::Store::open(&server);
        let remote_control = remote_control::State::new(&settings, &local_server, &server);
        Self {
            rt,
            local_server,
            restart_probe: Default::default(),
            file_transfer: Default::default(),
            image_paste: Default::default(),
            file_choice: None,
            released_drop: None,
            inspecting_drops: Vec::new(),
            attachments: None,
            clipboard_binding: None,
            sidebar_control_since: None,
            displayed: Displayed::default(),
            presenters: Default::default(),
            presenter_windows: presenter_window::Windows::new(cx),
            presenter_closes: presenter_closes::CloseGuards::default(),
            remote_control,
            pane_drop_methods: None,
            pane_drop_pending: Default::default(),
            float_tab: Default::default(),
            diagnostics_destination_epoch: 0,
            connection_receipt: Default::default(),
            control_state: ControlState::opening(server),
            tab_transfers: Default::default(),
            local_pane_focus: None,
            badge_list_at: None,
            badge_views: HashMap::new(),
            sessions: Default::default(),
            repairs: Default::default(),
            session_rows: HashMap::new(),
            session_folds: HashMap::new(),
            leaving: Vec::new(),
            pending_create_notices: Vec::new(),
            ending: HashSet::new(),
            ends: Default::default(),
            implicit_end: crate::closing::ImplicitEnd::new(settings.last_tab_closing),
            #[cfg(test)]
            test_writes: Default::default(),
            terminals,
            theme_delivery: ThemeDelivery::default(),
            pane_availability: Default::default(),
            pane_availability_incarnation: 0,
            msg_tx,
            ordered_tx: None,
            focus_order: FocusOrder::default(),
            presenter_focus_order: FocusOrder::default(),
            post_restore: None,
            input: None,
            _subscriptions: subscriptions,
            _message_pump: message_pump,
            _host_links: host_links,
            theme,
            saved_theme,
            saved_defaults,
            display_defaults,
            picker_theme: None,
            motion,
            clock: Instant::now(),
            surface: crate::stage::Surface::new(focus, window),
            autobalance: Default::default(),
            hover_tip: None,
            tip_dismissed: None,
            resume_card: None,
            pending_resume_focus: None,
            resume_request_id: 0,
            host_filter_menu: false,
            sidebar_open: true,
            was_narrow: false,
            sidebar_before_narrow: true,
            sidebar: Spring::pixels(settings.sidebar_target_width(true), crate::motion::SIDEBAR_SHOW),
            sidebar_resize: None,
            sidebar_share: None,
            sidebar_state: Default::default(),
            host_sidebar: Default::default(),
            sidebar_window_visible: window.is_visible(),
            sidebar_scroll: ScrollHandle::new(),
            sidebar_shown_tab: None,
            sidebar_reveal_pending: false,
            sidebar_reveal_layout: None,
            sidebar_filter,
            sidebar_filter_button: cx.focus_handle(),
            _sidebar_filter_sub,
            shine: None,
            chip: None,
            feedback_expiry: None,
            toast: None,
            plain_http_warning: None,
            pane_sizing: Default::default(),
            link_pulse: Instant::now(),
            sidebar_swipe: Default::default(),
            row_springs: HashMap::new(),
            tab_highlight: None,
            title_press: false,
            sidebar_top_press: None,
            palette: None,
            favorite_tabs: Vec::new(),
            palette_snapshot: None,
            palette_flash: None,
            close_policy_pending: false,
            bulk_batch: 0,
            pending_action: None,
            pending_transfer_input: None,
            palette_tab_move_time: None,
            script_questions: script_questions::ScriptQuestions::new(window, cx),
            question_notices: Default::default(),
            appearance,
            rename: None,
            history: Default::default(),
            focus_navigation: Default::default(),
            renamed: None,
            leader: None,
            key_hints: None,
            activity: Default::default(),
            session_context: Default::default(),
            outcomes: HashMap::new(),
            session_outcomes: HashMap::new(),
            attention,
            unread_hold: Default::default(),
            ambient: false,
            stage_ambient: false,
            status_interval: None,
            ambient_tick: None,
            ghostty_migration_task: None,
            font_size: Spring::new(settings.font_size.unwrap_or(crate::stage::FONT_SIZE), Feel::Move),
            keys: crate::keybind::Keymap::new(&settings.shortcuts),
            actions: crate::actions::ClientActions::new(),
            server_keymap: None,
            keymap_request: 0,
            keymap_stamp: None,
            keymap_in_flight: None,
            keymap_changed_pending: None,
            creators: rex_core::refresh::CreatorCache::new(),
            key_state: Default::default(),
            key_repeat: None,
            queued: Vec::new(),
            settings_base: settings.clone(),
            settings,
            font_moving: false,
            parked_surfaces: HashMap::new(),
            close_guard: Default::default(),
            navigation: 0,
            system_dark: is_dark(window.appearance()),
            high_contrast: SystemContrast::enabled(cx),
            toolbar: crate::toolbar::Toolbar::new(above, toolbar_focus),
            tab_reorder: Default::default(),
            switcher: None,
            host_sessions,
            switches: SwitchState::default(),
            home_sync: crate::home_sync::HomeSyncState::default(),
            home_sync_seq: 0,
            home_sync_repair: Default::default(),
            started_via_cli_server,
            activity_panel: None,
            activity_sidebar: false,
            sidebar_activity: Default::default(),
            activity_focus: cx.focus_handle(),
            activity_sidebar_labels: false,
            forwards: Vec::new(),
            retired_open_forwards: Vec::new(),
            forward_cleanup_connection: None,
            forward_gate: Default::default(),
            ssh_ask: None,
            restored_ssh: None,
            pending_terminal_link: None,
            consent_seq: 0,
            activity_grouping: Default::default(),
            tab_menu: None,
            _tab_menu_keys: Self::intercept_tab_menu_keys(window, cx),
            _list_row_keys: Self::intercept_list_row_keys(window, cx),
            settings_window: None,
            server_version: None,
            onboarding_steps: HashMap::new(),
            onboarding_migration: HashMap::new(),
            onboarding_themes: Default::default(),
            onboarding_footer_focus: None,
            onboarding_return: None,
            onboarding_done: None,
            role,
            quick_generation: None,
            first_run,
            falls_back: false,
            closes_with_session: ClosesWith::Never,
            launch_window: false,
            pending_attach: None,
            record_held: false,
            onboarding_agents: None,
            onboarding_agy: None,
            onboarding_agents_probing: false,
            onboarding_agents_installing: false,
        }
    }

    fn pump_msgs(
        window: AnyWindowHandle,
        mut rx: mpsc::UnboundedReceiver<Msg>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Task<()> {
        let origin = cx.entity_id();
        cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.recv().await {
                let is_keymap =
                    matches!(&msg, Msg::Keymap { .. }) || matches!(&msg, Msg::Repaired(reply) if reply.is_keymap());
                let apply = |ws: &mut Self, cx: &mut Context<Self>| {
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
                    ws.on_msg(msg, cx);
                    if front_changed {
                        ws.badge_front_changed(cx);
                    } else if inventory_changed {
                        crate::badge::refresh_badge(cx);
                    }
                    if let Some(p) = ws.palette.as_mut() {
                        p.stale = true;
                    }
                };
                let handled = if is_keymap {
                    cx.update_window(window, |_, window, cx| {
                        if let Some(root) = window.root::<Self>().flatten().filter(|root| root.entity_id() == origin) {
                            root.update(cx, apply);
                        }
                    })
                } else {
                    this.update(cx, apply)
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

    fn pump_events(&self, mut events: mpsc::UnboundedReceiver<control::Event>, cx: &mut Context<Self>) {
        let window = self.surface.window_handle;
        let origin = cx.entity_id();
        let incarnation = self.incarnation();
        cx.spawn(async move |_, cx| {
            while let Some(ev) = events.recv().await {
                let gone = matches!(ev, control::Event::Gone(_));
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
                            let relevant = badge_sources::badge_event(&ev);
                            ws.on_event(ev, window, cx);
                            if relevant {
                                ws.badge_front_changed(cx);
                            }
                            true
                        })
                    }),
                    Ok(true)
                ) || gone
                {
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
        self.sync_pane_availability_control();
        self.bind_clipboard(instance_id.as_deref().unwrap_or_default(), connection, cx);
        self.fetch_pane_drop_methods();
        self.observe_creators();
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
        if self.first_run {
            self.first_run = false;
            if !self.settings.onboarded && !self.has_chosen_host_switch() {
                self.start_onboarding();
            }
        }
        installed
    }

    fn on_front_view(&mut self, view: Value, cx: &mut Context<Self>) {
        self.on_view(view);
        self.badge_front_changed(cx);
    }

    fn on_msg(&mut self, msg: Msg, cx: &mut Context<Self>) {
        match msg {
            Msg::ReconcilePresenters(retire) => self.reconcile_presenter_windows(retire, cx),
            Msg::SubmitPresenterSplit(split) => split.submit(self),
            Msg::PresenterLayout(layout) => layout.submit(self),
            Msg::SubmitSurface(submit) => submit(self),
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
                if choice.is_some() {
                    // An explicit destination takes precedence over the walkthrough.
                    self.first_run = false;
                }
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
                self.continue_session_switch(true);
                self.check_shown();
                self.badge_front_changed(cx);
            }
            Msg::NavigateFinished(stamp, update) => self.navigation_finished(stamp, update, cx),
            Msg::UndoFinished { connection, navigation, outcome, settled: _settled } => {
                if !self.current_control(connection) {
                    return;
                }
                self.finish_undo_close(navigation, outcome, cx);
            }
            Msg::SwitchFailed { control_id, connection, seq, target, error, attach_outcome } => {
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
            Msg::SessionEnding { connection, session } => {
                if self.current_control(connection) {
                    self.ending.insert(session);
                }
            }
            Msg::SessionKept { connection, session } => {
                if self.current_control(connection) {
                    self.ending.remove(&session);
                }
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
                if self.switches.exact_host_disconnected(seq, || {
                    attached.ctl.is_up() && attached.ctl.connection() == attached.connection
                }) {
                    attached.ctl.close();
                    self.on_msg(
                        Msg::HostSwitchFailed {
                            seq,
                            canonical: rex_core::server::canonical_address(&attached.server),
                            host_name,
                            error: session::HostSwitchError::Connect(control::ProbeError::Unavailable),
                            attach_outcome,
                        },
                        cx,
                    );
                    return;
                }
                let Some(mut pending) = self.switches.take_host(seq) else {
                    attached.ctl.close();
                    return;
                };
                if self.transfer_exit_pending(cx) {
                    self.connection_receipt.fail_attempt(AttemptKey::Host(seq), attach_outcome, false);
                    attached.ctl.close();
                    return;
                }
                let intent = pending.intent;
                let notification_raise = pending.notification_raise;
                let sidebar_close = pending.sidebar_close.take();
                let fallback = self.switches.finish_host_fallback(|f| f.seq == seq);
                let paused = self.settings.is_host_paused(&attached.server);
                // A disconnect during preflight reaches the current workspace before the new one subscribes.
                let disconnected = crate::host_link::is_disconnected(&attached.server);
                let remote_control_host = pending.remote_control_host.take();
                let same_host_identity = remote_control::read_settings().is_some_and(|settings| {
                    settings.remote_control_source(&self.local_server, &attached.server) == remote_control_host
                });
                let stale_cycle = self.switches.cycle_host == Some(seq)
                    && (!rex_core::server::same_server(&pending.address, &attached.server)
                        || !matches!(&pending.target, session::HostTarget::ExactSession { id, .. } if *id == attached.session_id)
                        || !self.cycle_target_available(
                            &rex_core::server::canonical_address(&attached.server),
                            &attached.session_id,
                        ));
                if !self.is_configured_target(&attached.server)
                    || stale_cycle
                    || !same_host_identity
                    || paused
                    || disconnected
                    || (notification_raise.is_some() && self.file_transfer.needs_host_change_confirmation())
                {
                    self.connection_receipt.fail_attempt(AttemptKey::Host(seq), attach_outcome, false);
                    attached.ctl.close();
                    match notification_raise {
                        Some(NotificationRaise::OnFinish) => self.defer_notification_activation(cx),
                        Some(NotificationRaise::Requested) => self.badge_front_changed(cx),
                        None => self.toast(
                            if paused {
                                format!("Host “{host_name}” is paused")
                            } else if disconnected {
                                format!("Host “{host_name}” is disconnected")
                            } else if !same_host_identity {
                                format!("Host “{host_name}” changed while connecting")
                            } else if stale_cycle {
                                format!("That session on {host_name} is no longer available.")
                            } else {
                                format!("Host “{host_name}” was removed")
                            },
                            true,
                        ),
                    }
                    if let Some(f) = fallback {
                        self.control_state.startup_failed(f.failure.fallback_failed());
                    }
                    self.reconcile_switcher_hosts(cx);
                    self.prune_unused_ssh_tunnels(cx);
                    cx.notify();
                    return;
                }
                let fallback =
                    fallback.map(|f| format!("Could not connect to {}, so This Computer opened instead", f.host_name));
                let sidebar = self.take_host_sidebar(&attached.server);
                self.stop_transfer(true, cx);
                // Forwards belong to the old host's session.
                self.stop_all_forwards();
                self.drop_script_questions();
                if let Some(ctl) = self.installed_control() {
                    ctl.close();
                }
                let settings = self.settings_window.take();
                let settings_source = cx.entity_id();
                let rt = self.rt.clone();
                let local_server = self.local_server.clone();
                let win_handle = self.surface.window_handle.downcast::<Workspace>().expect("workspace window");
                let source = cx.entity_id();
                let mut attached = Some(attached);
                cx.defer(move |cx| {
                    let _ = win_handle.update(cx, |ws, window, cx| {
                        if cx.entity_id() == source
                            && let Some(att) = attached.take()
                        {
                            let transfer_notice = ws.take_transfer_notice(cx);
                            let me = window.window_handle().window_id();
                            prune_ssh_tunnels(
                                &rt,
                                Some(me),
                                [att.server.trim().to_owned()],
                                ws.settings.toolbar_layout.has_sidebar(),
                                &ws.settings,
                                cx,
                            );
                            // Remember a committed host switch even if Diagnostics did not sample it.
                            let diagnostics_destination_epoch = ws.diagnostics_destination_epoch + 1;
                            let launch_window = ws.launch_window;
                            let image_paste = ws.image_paste.clone();
                            let file_choice = ws.file_choice.take();
                            let released_drop = ws.take_retired_file_drop();
                            let question_notices = std::mem::take(&mut ws.question_notices);
                            ws.connection_receipt.clear();
                            ws.retire_presenters(cx);
                            window.replace_root(cx, move |window, cx| {
                                let mut ws = Workspace::from_attached(
                                    rt,
                                    local_server,
                                    att,
                                    remote_control_host,
                                    list_at,
                                    sidebar,
                                    fallback,
                                    intent,
                                    launch_window,
                                    window,
                                    cx,
                                );
                                ws.image_paste = image_paste;
                                ws.file_choice = file_choice;
                                ws.released_drop = released_drop;
                                ws.question_notices = question_notices;
                                let source = cx.entity();
                                if let Some(handle) = settings
                                    && handle
                                        .update(cx, |sw, settings_window, cx| {
                                            if !sw.shortcut_source_is(settings_source) {
                                                return false;
                                            }
                                            // Edit Host targets a saved host, not the workspace's active server.
                                            if !sw.is_editing_host() && !sw.inspecting_shortcuts() {
                                                settings_window.remove_window();
                                                return false;
                                            }
                                            sw.set_shortcut_source(&source, &ws, cx);
                                            sw.follow_workspace(ws.endpoint(), ws.report(window), cx);
                                            true
                                        })
                                        .unwrap_or(false)
                                {
                                    ws.settings_window = Some(handle);
                                }
                                ws.restore_transfer_notice(transfer_notice, cx);
                                if let Some(notice) = folder_notice {
                                    ws.toast_wrapped(notice, false);
                                }
                                ws.diagnostics_destination_epoch = diagnostics_destination_epoch;
                                if let Some((session, tab)) = sidebar_close
                                    && session == ws.shown_id()
                                {
                                    ws.command(Command::CloseTab(tab), cx);
                                }
                                ws
                            });
                            if notification_raise == Some(NotificationRaise::OnFinish) {
                                activate_notification_window(window, cx);
                            }
                        }
                    });
                    if let Some(att) = attached.take() {
                        att.ctl.close();
                    }
                });
            }
            Msg::HostSwitchFailed { seq, canonical, host_name, error, attach_outcome } => {
                let Some(pending) = self.switches.take_host(seq) else { return };
                self.connection_receipt.fail_attempt(
                    AttemptKey::Host(seq),
                    attach_outcome,
                    matches!(error, session::HostSwitchError::SessionGone { .. }),
                );
                match pending.notification_raise {
                    Some(NotificationRaise::OnFinish) => self.defer_notification_activation(cx),
                    Some(NotificationRaise::Requested) => self.badge_front_changed(cx),
                    None => {}
                }
                if pending.notification_raise.is_some()
                    && matches!(
                        error,
                        session::HostSwitchError::FocusFailed | session::HostSwitchError::SessionGone { .. }
                    )
                {
                    self.prune_unused_ssh_tunnels(cx);
                    return;
                }
                if self.switches.pause_fallback.take() == Some(seq) {
                    return;
                }
                if let Some(f) = self.switches.restore_fallback.take_if(|f| f.seq == seq) {
                    self.control_state.startup_failed(f.failure.fallback_failed());
                    cx.notify();
                    return;
                }
                self.report_host_switch_failure(&pending, &canonical, &host_name, &error, cx);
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

    fn on_event(&mut self, ev: control::Event, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.status(), Link::Paused { .. }) {
            return;
        }
        if matches!(ev, control::Event::Lost(_) | control::Event::Gone(_)) {
            self.invalidate_path_browser(window, cx);
        }
        match ev {
            control::Event::Server { connection, seq, event, received_at } => match event["type"].as_str() {
                Some("client_prompt_requested") => {
                    self.prompt_requested(connection, &event["payload"], received_at, window, cx);
                }
                Some("client_prompt_ended") => self.prompt_ended(connection, &event["payload"], cx),
                Some("client_perform_requested") => self.perform_requested(connection, &event["payload"], cx),
                Some("client_call_requested") => {
                    if let Some(ctl) = self.installed_control()
                        && let Some(reply) = rex_core::prompt::decline_interactive_request(
                            &event,
                            "This client does not support cross-server calls.",
                        )
                    {
                        drop(ctl.request_on_connection(connection, "client.reply", reply));
                    }
                }
                Some("event_dropped") => self.recover_dropped_event(connection, seq, &event, cx),
                _ => {
                    if self.current_control(connection) {
                        self.note_repair_event(seq, &event);
                    }
                    self.forward_port_event(connection, seq, &event);
                    self.on_server_event(seq, &event, (connection, received_at, window), cx);
                }
            },
            control::Event::Lost(why) => {
                self.clear_shortcut_sequence();
                self.note_sidebar_control_lost();
                self.connection_receipt.observe(ReceiptTransition::Lost, cx);
                self.reset_navigation();
                self.drop_script_questions();
                // The socket can already be back before the workspace drains this event.
                let live = self.installed_control().filter(|ctl| ctl.is_up()).map(Control::connection);
                self.retain_key_releases(live);
                self.clear_geometry_drags();
                self.clear_shelf_tabs();
                self.theme_delivery.suspend();
                self.suspend_open_forwards();
                self.control_state.lost(why);
                self.presenters_transition(presenter_window::Transition::Lost, cx);
                self.retire_resume_if_moved();
                self.tab_reorder.disconnect();
                self.tab_transfers.connection_lost();
                self.link_pulse = Instant::now();
            }
            control::Event::Back { resumed, connection } => self.on_back(connection, resumed, cx),
            control::Event::Gone(why) => {
                self.clear_shortcut_sequence();
                self.clipboard_binding = None;
                self.connection_receipt.observe(ReceiptTransition::Gone, cx);
                self.connection_receipt.supersede(AttemptKind::Session);
                self.connection_receipt.supersede(AttemptKind::Recovery);
                self.retire_pane_gestures(|_| true);
                self.clear_geometry_drags();
                self.reset_navigation();
                self.drop_script_questions();
                self.retain_key_releases(None);
                self.clear_shelf_tabs();
                self.theme_delivery.suspend();
                self.suspend_open_forwards();
                self.switches.cancel_session();
                self.control_state.gone(why);
                self.presenters_transition(presenter_window::Transition::Gone, cx);
                self.recover_switch_input(false, cx);
                self.show_pending_create_notices();
                self.retire_resume_if_moved();
                self.tab_reorder.disconnect();
                self.tab_transfers.connection_lost();
                if self.endpoint().trim().starts_with("ssh://") {
                    self.prune_unused_ssh_tunnels(cx);
                }
            }
        }
        cx.notify();
    }

    /// Events from every session arrive here. Only the shown session's
    /// change the tabs and panes; the others' change the list of sessions
    /// and their activity.
    fn on_server_event(&mut self, seq: u64, ev: &Value, source: clipboard::Source<'_>, cx: &mut Context<Self>) {
        // A queued destruction from an old socket cannot close a restored Quick Terminal.
        if self.role == WorkspaceRole::Quick && ev["type"] == "session_destroyed" && !self.current_control(source.0) {
            return;
        }
        let before = self.sessions.entries.clone();
        let sessions_changed = self.sessions.apply(seq, ev);
        if sessions_changed {
            self.badge_list_at = Some(Instant::now());
            self.animate_sessions(&before);
            // A move shows as the row arriving in its new place.
            if ev["type"] == "session_moved"
                && let Some(id) = ev["payload"]["session_id"].as_str()
            {
                let row = self.session_rows.entry(id.to_owned()).or_insert_with(|| Spring::new(1.0, Feel::Move));
                row.snap(0.0);
                row.set(1.0);
            }
        }
        match ev["type"].as_str() {
            Some("keymap_changed") if self.current_control(source.0) => self.on_keymap_changed(ev),
            Some("block_creators_changed") if self.current_control(source.0) => {
                self.on_block_creators_changed(seq, ev, source.0)
            }
            Some("hosts_changed") => self.on_home_hosts_changed(ev, cx),
            Some("tailscale_status_changed") => self.on_tailscale_status(ev, cx),
            Some("session_created") => {
                if let Some(id) = ev["payload"]["session"]["session_id"].as_str() {
                    // Undo Close brings a session back under its old IDs, so
                    // reads and events for its blocks count again.
                    self.activity.reopen_session(id);
                    if id != self.displayed.shown_id() {
                        self.request_session_view(id, u64::MAX);
                    }
                }
            }
            Some("session_destroyed") => {
                let id = ev["payload"]["session_id"].as_str().unwrap_or_default();
                // The shown one is still ending until the window has moved on.
                if self.displayed.mark_destroyed(id) {
                    self.presenters_transition(presenter_window::Transition::Destroyed, cx);
                    self.retire_tab_menu();
                    self.recover_switch_input(false, cx);
                    self.retire_pane_gestures(|_| true);
                    self.cancel_navigation_step();
                    self.clear_geometry_drags();
                    self.retain_key_releases(None);
                    self.retire_file_targets_if_moved();
                    self.retire_resume_if_moved();
                } else {
                    self.ending.remove(id);
                }
                self.activity.forget_session(id);
                self.session_outcomes.remove(id);
                self.tab_reorder.retain_pending(|session| session != id);
                self.attention.forget_session(id);
                self.displayed.forget_announcements(id);
                self.badge_views.remove(id);
                self.sidebar_state.forget_session(id);
                if self.role == WorkspaceRole::Quick && id == self.shown_id() && !id.is_empty() {
                    self.quick_session_destroyed(cx);
                    return;
                }
            }
            Some("session_event") => {
                let session = ev["payload"]["session_id"].as_str().unwrap_or_default();
                let inner = &ev["payload"]["event"];
                if inner["type"] == "creator_changed" && self.current_control(source.0) {
                    self.on_creator_changed(seq, source.0);
                }
                if inner["type"] == "block_closed"
                    && let Some(block) = inner["payload"]["block_id"].as_str()
                {
                    self.forwards.retain(|f| f.tunnel.block != block);
                }
                if inner["type"] == "session_view_changed" && !self.current_control(source.0) {
                    return;
                }
                if inner["type"] == "session_view_changed"
                    && let Some(rev) = inner["payload"]["revision"].as_u64()
                {
                    self.displayed.announce(session, rev);
                }
                if session == self.displayed.shown_id() {
                    self.on_shown_session_event(seq, inner, source, cx);
                } else {
                    self.on_other_session_event(seq, session, inner, cx);
                }
            }
            _ => {}
        }
        if sessions_changed || self.was_destroyed() {
            self.check_shown();
        }
    }

    fn on_shown_session_event(&mut self, seq: u64, ev: &Value, source: clipboard::Source<'_>, cx: &mut Context<Self>) {
        match ev["type"].as_str() {
            Some("session_view_changed") => {
                let rev = ev["payload"]["revision"].as_u64().unwrap_or(u64::MAX);
                if rev > self.displayed.view_floor() {
                    if ev["payload"]["revision"].is_u64() {
                        self.refresh_announced_view();
                    } else {
                        self.refresh_view();
                    }
                }
            }
            Some("block_event") => self.on_block_event(seq, &ev["payload"], source, cx),
            Some("block_availability_changed") => self.on_block_availability(source.0, &ev["payload"], cx),
            Some("block_closed") => {
                if let Some(b) = ev["payload"]["block_id"].as_str() {
                    self.forget_pane_availability(b);
                    self.terminals.control_closed(b);
                    self.retire_file_targets_if_moved();
                    self.retire_resume_if_moved();
                    self.terminals.forget_closed_mirror(b);
                    self.activity.forget(self.displayed.shown_id(), b);
                    for (tab, pending) in &mut self.outcomes {
                        pending.close_pane(b, tab);
                    }
                    self.for_each_surface(|ws| {
                        ws.close_tiled_source(b);
                        ws.surface.note_bounds.remove(b);
                    });
                    self.retire_pane_gestures(|block| block == b);
                    self.terminals.retire_follower(b);
                    self.theme_delivery.forget(b);
                    self.terminals.cancel_size_candidate(b);
                }
            }
            _ => {}
        }
    }

    /// Another session's program news goes to its row in the sidebar.
    /// Its bells and clipboard writes stay with it: they're about a screen
    /// nobody here is looking at.
    fn on_other_session_event(&mut self, seq: u64, session: &str, ev: &Value, cx: &mut Context<Self>) {
        let previous = (ev["type"] == "window_label_changed").then(|| self.cached_title_targets(session));
        if let Some(rev) = self.sidebar_state.apply_other_session_event(session, ev) {
            self.request_session_view(session, rev);
        }
        if let Some(previous) = previous {
            self.load_new_sidebar_titles(session, &previous);
        }
        self.apply_other_session_activity(seq, session, ev, cx);
    }

    /// Notes where the shown session sits in the list, or, if the list
    /// says it's gone, asks the server: a session this window just made
    /// may not be in the list yet.
    fn check_shown(&mut self) {
        if self.role == WorkspaceRole::Quick && self.was_destroyed() {
            return;
        }
        match self.displayed.observe_inventory(&self.sessions) {
            ShownInventory::Listed => return,
            ShownInventory::ListedAfterDestroy => {
                let connection = self.accepted_epoch();
                let receipt = &mut self.connection_receipt;
                if let Some((id, target)) = self.switches.inventory_restore(&self.displayed, connection, || {
                    receipt.supersede(AttemptKind::Session);
                }) {
                    self.show_session(id, target);
                }
                return;
            }
            ShownInventory::Missing => {}
        }
        let switching = self.is_switching();
        let Some(ctl) = self.control_state.installed() else { return };
        let Some(session) = self.displayed.begin_missing_probe(&self.sessions, switching) else { return };
        let (ctl, tx, connection) = (ctl.clone(), self.msg_tx.clone(), self.accepted_epoch());
        self.rt.spawn(async move {
            let r = ctl.call_on_connection(connection, "session.view", json!({"session_id": session})).await;
            let gone = r.is_err_and(|e| e.to_string().starts_with("session_not_found"));
            let _ = tx.send(Msg::Probed { connection, session, gone });
        });
    }

    /// Notes the launch session and the block that runs its first terminal,
    /// whose exit then counts as closing the last tab.
    fn arm_close_with_session(&mut self, session_id: &str, view: &Value) {
        if self.closes_with_session != ClosesWith::Created {
            return;
        }
        let mut tabs = session::windows(view);
        let mut blocks = tabs.next().into_iter().flat_map(session::window_blocks);
        let block = blocks.next().and_then(|b| b["block_id"].as_str()).map(str::to_owned);
        let sole = blocks.next().is_none() && tabs.next().is_none();
        self.closes_with_session = ClosesWith::Session { id: session_id.to_owned(), block: block.filter(|_| sole) };
        self.ends = self.closes_with_session.fresh_ends(session_id);
    }

    pub(crate) fn closes_with(&self, session: &str) -> bool {
        self.closes_with_session.is(session)
    }

    fn quick_session_destroyed(&mut self, cx: &mut Context<Self>) {
        if quick_session::forget_if_current(self.endpoint(), self.shown_id()).is_err() {
            eprintln!("rex-gui: could not clear the Quick Terminal session");
        }
        self.close_with_session(cx);
    }

    /// The command this window was opened for has ended with its session,
    /// so the window closes rather than show another session.
    fn close_with_session(&mut self, cx: &mut Context<Self>) {
        self.closes_with_session = ClosesWith::Never;
        let handle = self.surface.window_handle;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |root, window, cx| {
                if let Ok(ws) = root.downcast::<Self>() {
                    ws.update(cx, |ws, cx| ws.command_in(Command::CloseWindow, window, cx));
                }
            });
        });
    }

    /// The shown session is gone: show the one that took its place in the
    /// list, or the one before it, or a new one, but make at most one.
    fn shown_session_closed(&mut self) {
        if !self.switches.is_handover_from(self.displayed.shown_id()) {
            let warn = !self.ending.contains(self.displayed.shown_id());
            self.toast(format!("{} was closed", self.session_label()), warn);
        }
        let successor = self.displayed.successor(&self.sessions);
        match self.switches.next_after_destroy(self.displayed.shown_id(), successor) {
            Some(DestroyedSuccessor::Switch(id)) => self.request_session_switch(id, None),
            Some(DestroyedSuccessor::Create) => self.replace_last_session(),
            None => return,
        }
        self.switches.record_handover_attempt();
    }

    fn on_block_event(&mut self, seq: u64, ev: &Value, source: clipboard::Source<'_>, cx: &mut Context<Self>) {
        let fields = &ev["payload"];
        match ev["name"].as_str() {
            Some("child_exited") => {
                if let Some(block) = ev["block_id"].as_str() {
                    self.ends.child_exited(block);
                    self.terminals.program_exited(block, fields["error"].as_str());
                    cx.notify();
                }
            }
            Some("clipboard_written") => self.on_clipboard_written(ev, source, cx),
            Some("desktop_notification") => self.on_shown_desktop_notification(ev, fields, cx),
            Some(name @ ("program_status_changed" | "program_status_removed")) => {
                self.on_shown_program_status(seq, ev, fields, name, cx);
            }
            Some("process_changed") => {
                if let Some(block) = ev["block_id"].as_str()
                    && self.activity.apply_front(self.displayed.shown_id(), block, fields, seq)
                {
                    // The saved exit error comes from a control event too, and
                    // control events arrive in order, so a foreground process
                    // reported here came after that exit. The capsule's hit area
                    // follows the painted frame instead, because the exit code
                    // that draws it comes from the data stream.
                    if fields["foreground"]["pid"].is_u64() {
                        self.terminals.program_started(block);
                    }
                    self.invalidate_anything();
                    self.sync_pane_window_title(block, cx);
                }
            }
            Some("title_changed") => {
                if let Some(block) = ev["block_id"].as_str() {
                    let shown = self.shown_id().to_owned();
                    self.note_terminal_title(&shown, block, fields, seq);
                    self.sync_pane_window_title(block, cx);
                }
            }
            Some("step_changed") => self.onboarding_step_changed(ev, cx),
            _ => {}
        }
    }

    /// Events sent while disconnected are lost, so the view is read again.
    /// Requests made while it was down were dropped, so sizes and colors are
    /// asked for again. A new client also has to attach again and take back
    /// the terminals.
    ///
    /// Event numbers start over on a new connection, and the sessions and
    /// what their programs are doing are read again too.
    fn on_back(&mut self, connection: u64, resumed: bool, cx: &mut Context<Self>) {
        let (Some(ctl), Some(attachments)) = (self.installed_control().cloned(), self.attachments.clone()) else {
            return;
        };
        let (admitted, client_since) = match self.control_state.observe_back(connection, resumed) {
            Back::Accepted { admitted, client_since } => (admitted, client_since),
            Back::Skipped => {
                self.connection_receipt.observe(ReceiptTransition::SkippedBack, cx);
                return;
            }
            Back::Duplicate => return,
        };
        let handshake = if resumed { Handshake::Resumed } else { Handshake::Fresh };
        self.connection_receipt.supersede(AttemptKind::Session);
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.connection_receipt.observe_back(connection, handshake, cx);
        self.clear_shortcut_sequence();
        self.retain_key_releases(Some(connection));
        self.clear_geometry_drags();
        self.reset_navigation();
        let back = self.control_state.accept_back(admitted);
        let continuous = back.continuous();
        // The view still on screen is the authority until another arrives.
        self.settle_pane_availability();
        self.sidebar_control_since = Some(Instant::now());
        self.fetch_pane_drop_methods();
        self.observe_creators();
        self.local_pane_focus = None;
        let fresh_display = self.displayed.begin_back(back);
        self.presenters_transition(presenter_window::Transition::AcceptedBack { continuous }, cx);
        self.clear_shelf_tabs();
        self.queue_open_forward_cleanup();
        self.tab_reorder.disconnect();
        self.tab_transfers.connection_lost();
        self.control_state.restored_at(Instant::now());
        self.remote_control.await_view();
        let endpoint = self.endpoint().to_owned();
        cx.defer(move |cx| {
            if let Some(handle) =
                cx.windows().into_iter().find_map(|w| w.downcast::<crate::settings_window::SettingsWindow>())
            {
                let _ = handle.update(cx, |sw, _, cx| sw.server_connection_restored(&endpoint, cx));
            }
        });
        if self.palette.as_ref().is_some_and(|p| p.mode == crate::palette::Mode::Commands) {
            self.probe_server_restart(cx);
            self.probe_transfer_support(cx);
        }
        crate::sidebar_ssh::note_attachment(self.endpoint(), ctl.ssh_attachment(connection));
        self.switches.reconnect();
        let (restoring, restore_cancelled) = self.displayed.restore_on_back(connection);
        let control_id = self.incarnation();
        if !restore_cancelled {
            self.connection_receipt.start_attempt(AttemptKey::Recovery { connection, control_id });
        }
        self.displayed.retire_probe_on_back();
        self.show_pending_create_notices();
        self.ending.clear();
        self.ends = self.closes_with_session.fresh_ends(self.displayed.shown_id());
        if let Some(fresh_display) = fresh_display {
            self.pane_sizing.new_attachment();
            self.retire_pane_gestures(|_| true);
            self.displayed.finish_fresh_back(fresh_display);
            self.sidebar_state.reset_tab_transfer_floors();
            let (inbox, data_rx) = self.terminals.fresh_client();
            Self::pump_data(inbox, data_rx, cx);
        }
        // On an unproven socket, install the keymap's process identity before subscribing.
        let (ready, proof) = (!self.resume_clipboard(&ctl, connection)).then(oneshot::channel).unzip();
        self.fetch_keymap_with_completion(ready);
        self.sync_home_hosts(true, cx);
        self.terminals.reset_requested();
        self.theme_delivery.suspend();
        self.sessions.reset();
        self.badge_list_at = None;
        self.badge_views.clear();
        self.activity.stale();
        self.activity.clear_titles();
        let attached = continuous.then(|| self.shown_id().to_owned());
        let sidebar_epoch = self.sidebar_state.on_reconnect();
        let (tx, epoch) = (self.msg_tx.clone(), self.sessions.epoch());
        self.rt.spawn(async move {
            if let Some(proof) = proof
                && proof.await.is_err()
            {
                return;
            }
            let Ok((mut attach, resumed)) = attachments.reconnect(connection, client_since).await else { return };
            // Other sessions can be read only once this has answered.
            let list_at = Instant::now();
            let sessions = session::attach_all_on_connection(&ctl, connection).await;
            // A replacement client can inherit detached dial blocks, but
            // block.close needs the session subscription restored first.
            if let Ok((list, _)) = &sessions {
                Self::transfer_reconnect_ready(&ctl, connection, list);
                let _ = tx.send(Msg::ForwardCleanupReady(connection));
            }
            if !restore_cancelled {
                let mut attach_outcome = None;
                let view = attach
                    .recover_shown(restoring, resumed, &mut attach_outcome)
                    .await
                    .map_err(|e| format!("reattaching: {e:#}"));
                let (shown, lease) = attach.recovered_attachment();
                let _ = tx.send(Msg::RecoveredView {
                    control_id,
                    connection,
                    session: shown.to_owned(),
                    lease,
                    restoring,
                    view,
                    attach_outcome,
                });
            }
            drop(attach);
            if !ctl.is_up() || ctl.connection() != connection {
                return;
            }
            match sessions {
                Ok((list, seq)) => {
                    let ids = list.iter().map(|e| e.id.clone()).collect();
                    let _ = tx.send(Msg::Sessions(list, seq, epoch, list_at));
                    read_activity(ctl, tx, connection, ids, sidebar_epoch, attached).await;
                }
                Err(e) => {
                    let _ = tx.send(Msg::Status(format!("watching sessions: {e:#}")));
                }
            }
        });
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

    pub(crate) fn note_view_painted(&mut self, focus: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.surface.key;
        let frame = match key {
            SurfaceKey::Main => self.displayed.painted(focus),
            SurfaceKey::Presenter(_) => {
                // A Pane Window or a locally selected pane has its own addressed input route.
                if self.is_layer_stage() || self.surface.presenter_pane_focus.is_some() {
                    return;
                }
                let painted = &mut self.surface.presenter_painted_focus;
                painted.change(focus.as_deref(), false);
                painted.submit(focus)
            }
        };
        let Some(frame) = frame else { return };
        // GPUI can draw synchronously before dispatching a key. The
        // first frame callback can still precede presentation of that draw.
        cx.on_next_frame(window, move |_, window, cx| {
            cx.on_next_frame(window, move |ws, window, _| {
                ws.with_surface_in(key, window, |ws, _| match key {
                    SurfaceKey::Main => ws.displayed.finish_focus_frame(frame),
                    SurfaceKey::Presenter(_) => {
                        ws.surface.presenter_painted_focus.finish(frame);
                    }
                });
            });
        });
    }

    fn refresh_announced_view(&mut self) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let Some(read) = self.displayed.begin_refresh() else { return };
        if let Some(input) = &self.input {
            input.invalidate_unaddressed_keys();
        }
        let (tx, session, connection) = (self.msg_tx.clone(), self.shown_id().to_owned(), self.accepted_epoch());
        let control_id = self.incarnation();
        self.rt.spawn(async move {
            let reply = read.run(&ctl, connection, &session).await;
            let _ = tx.send(Msg::Refreshed { control_id, connection, session, reply });
        });
    }

    pub(crate) fn refresh_view(&self) {
        self.read_shown_view(None);
    }

    fn read_shown_view(&self, drag: Option<DragUpdate>) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let (tx, session, connection) =
            (self.msg_tx.clone(), self.displayed.shown_id().to_owned(), self.accepted_epoch());
        let control_id = self.incarnation();
        self.rt.spawn(async move {
            let result = ctl.call_on_connection(connection, "session.view", json!({"session_id": session})).await;
            let msg = match (drag, result) {
                (Some(update), result) => Msg::DragViewResult { control_id, update, result },
                (None, Ok(view)) => Msg::View { control_id, connection, session, view },
                (None, Err(_)) => return,
            };
            let _ = tx.send(msg);
        });
    }

    pub(crate) fn on_view(&mut self, v: Value) {
        self.apply_view(v);
    }

    fn apply_view(&mut self, v: Value) -> bool {
        let Some(admitted) = self.displayed.admit(v, &self.sidebar_state) else { return false };
        let arriving = admitted.snapshot();
        if matches!(arriving.raw().get("windows"), Some(Value::Array(_) | Value::Null)) {
            self.remote_control.accepted_view();
            if self.role == WorkspaceRole::Quick {
                self.resolve_quick_tab(arriving);
            }
        }
        // An ordinary read can install a peer's new focus before the
        // matching announcement arrives on the event channel.
        let next_focus = self.stage_focus_in(arriving);
        let local = self.local_pane_focus.as_ref().is_some_and(|focus| focus.confirmed_at(arriving, next_focus));
        if self.displayed.fence_changed_focus(next_focus, local)
            && let Some(input) = &self.input
        {
            input.invalidate_unaddressed_keys();
        }
        if self.displayed.awaiting_view_paint()
            && next_focus != self.stage_focused_block()
            && matches!(self.key_repeat, Some((_, KeyRepeat::Terminal { .. } | KeyRepeat::Forward { .. })))
        {
            // A held key cannot start repeating into the new pane.
            self.clear_key_repeat();
        }
        let rev = arriving.revision();
        self.reconcile_ordinary_pane_focus(rev);
        crate::attention::reassign_pending_tabs(&mut self.outcomes, arriving);
        let cleanup = self.ends.cleanup_revision(
            &self.implicit_end,
            self.displayed.shown_id(),
            arriving.raw(),
            self.displayed.snapshot().raw(),
            Instant::now(),
        );
        self.for_each_surface(|ws| {
            if ws.surface.marked_text.is_none()
                && ws.surface.typed_by.is_none()
                && ws.surface.empty_preedit == EmptyPreedit::Idle
            {
                return;
            }
            // A commit already carries its captured target while the main tab is pinned.
            let focus_moved = (matches!(ws.surface.key, SurfaceKey::Presenter(_)) || !ws.main_stage_requires_address())
                && ws.stage_focus_in(arriving) != ws.stage_focused_block();
            if focus_moved {
                ws.retire_session_composition();
            }
        });
        let reset_swipe = self.surface.selected_tab_in(arriving) != self.main_tab_id();
        self.displayed.install(admitted, |shown| {
            self.badge_views.insert(shown.to_owned(), Instant::now());
            if reset_swipe {
                self.sidebar_swipe.reset();
            }
        });
        self.settle_pane_availability();
        self.reconcile_post_restore();
        self.presenters_view_installed();
        self.reconcile_main_focus();
        self.reconcile_main_tab_creation();
        self.note_pending_resume_view();
        self.retire_file_targets_if_moved();
        self.for_each_surface(Self::reconcile_surface_view);
        self.retire_resume_if_moved();
        let shown = self.displayed.shown_id().to_owned();
        self.observe_tab_order(&shown);
        if let Some(revision) = cleanup {
            let shown = self.displayed.shown_id().to_owned();
            self.close_if_emptied(shown, crate::closing::EmptyAfter::Shown(revision));
        }
        self.autobalance_view();
        self.observe_pane_drop_view();
        self.note_recent_view();
        // Changes announced while switching here, before this view was
        // shown, came in as another session's events.
        if self.announced_after(self.shown_id(), rev) {
            self.refresh_announced_view();
        }
        // Every pane's output is followed from the start, so switching to a
        // tab shows its text at once instead of an empty card that fills in.
        let terminals: Vec<String> = session::blocks(self.displayed.snapshot().raw())
            .filter(|b| session::is_terminal(b))
            .filter_map(|b| b["block_id"].as_str().map(str::to_owned))
            .collect();
        let alive: HashSet<&str> = terminals.iter().map(String::as_str).collect();
        self.attention.keep_terminals(self.displayed.shown_id(), &alive);
        let tabs: HashSet<&str> = self.displayed.snapshot().windows().filter_map(|w| w.id()).collect();
        self.attention.keep_tabs(self.displayed.shown_id(), &tabs);
        self.retire_pane_gestures(|b| !alive.contains(b));
        self.terminals.retain_in_view(&alive);
        self.theme_delivery.retain(&alive);
        self.terminals.retain_size_candidates(&alive);
        for block in &terminals {
            self.ensure_stream(block);
        }
        self.observe_pane_sizes();
        self.refresh_parked_frames();
        self.send_theme();
        self.read_onboarding_steps();
        true
    }

    fn reconcile_surface_view(&mut self) {
        let view = self.displayed.snapshot();
        let tab = self.stage_tab_entry_in(view).filter(|_| !self.is_layer_stage()).and_then(|(_, window)| {
            let tab = crate::float_shelf::Tab::new(
                self.control_state.accepted_epoch(),
                self.control_state.endpoint(),
                self.displayed.shown_id(),
                window.id()?,
            );
            self.surface.float_shelf.note_focus(&tab, window.raw());
            Some(tab)
        });
        self.surface.float_shelf.accept_tab(tab);
        self.validate_tiled_drag();
        self.reconcile_geometry_previews();
        if matches!(&self.surface.drag, Some(Drag::MinimizedFloat(press)) if !self.valid_shelf_press(press)) {
            self.cancel_shelf_press();
        }
    }

    fn clear_shelf_tabs(&mut self) {
        self.for_each_surface(|ws| {
            ws.surface.float_shelf.accept_tab(None);
            ws.cancel_shelf_press();
        });
    }

    /// Drops this window's connection to its host, leaving nothing to draw
    /// until something connects again.
    fn drop_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.presenters_transition(presenter_window::Transition::Gone, cx);
        if !self.has_chosen_host_switch() {
            self.connection_receipt.supersede(AttemptKind::Host);
            self.switches.cancel_host_with_restore_fallback();
        }
        self.connection_receipt.supersede(AttemptKind::Startup);
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.connection_receipt.supersede(AttemptKind::Session);
        self.switches.pause_fallback = None;
        self.switches.deferred_reopen = None;
        if let Some(pending) = &mut self.pending_attach {
            pending.suspend();
        }
        self.host_sessions.cancel_in_flight();
        self.drop_script_questions();
        self.close_resume_card(window, cx);
        self.close_switcher(window, cx);
        self.dismiss_palette(window, cx);
        self.close_tab_menu(cx);
        self.tab_reorder.disconnect();
        self.tab_transfers = Default::default();
        self.clear_geometry_drags();
        self.clear_shelf_tabs();
        self.sidebar_control_since = None;
        self.clipboard_binding = None;
        if let Some(ctl) = self.control_state.take_for_disconnect() {
            ctl.close();
        }
        self.clear_shortcut_sequence();
        self.connection_receipt.observe(ReceiptTransition::Disconnected, cx);
        self.ordered_tx = None;
        self.pane_drop_methods = None;
        self.pane_drop_pending = Default::default();
        self.for_each_surface(|ws| ws.surface.tiled_drop_presentation = tiled_drag::Presentation::default());
        self.reset_navigation();
        self.focus_order = FocusOrder::default();
        self.attachments = None;
        self.input = None;
        self.switches.attempt = None;
        self.recover_switch_input(false, cx);
        self.switches.choose();
        self.retain_key_releases(None);
        self.retire_pane_gestures(|_| true);
        self.terminals.disconnect_here();
        self.theme_delivery.suspend();
    }

    fn reopen_host(&mut self, opening: Opening, window: &mut Window, cx: &mut Context<Self>) {
        if self.transfer_exit_pending(cx)
            || self.confirm_transfer_host_change(file_transfer::HostChange::Reopen(opening.clone()), window, cx)
        {
            return;
        }
        let paused = matches!(self.status(), Link::Paused { .. });
        let disconnected = matches!(self.status(), Link::Disconnected { .. });
        if !paused && !disconnected {
            return;
        }
        self.choose_switch_target();
        // Claim the reopen before saving: adopting a merged host edit can also try to resume it.
        self.control_state.begin_retry();
        if paused && self.settings.set_host_paused(self.control_state.endpoint(), false) {
            self.save_settings(window, cx);
            if !matches!(self.status(), Link::Connecting) {
                return;
            }
        }
        if disconnected {
            crate::host_link::reconnect(self.endpoint());
        }
        use attach_failure::{PendingAttach, RetryTarget};
        if let Some(target) = self.pending_attach.as_ref().and_then(PendingAttach::target) {
            if matches!(opening, Opening::Exact(_)) {
                self.resume_initial_attach(RetryTarget::Original(opening), cx);
                return;
            }
            if !matches!(target, RetryTarget::Original(Opening::Exact(_))) {
                self.resume_initial_attach(target, cx);
                return;
            }
            // An ordinary reopen must not replay an explicit focus interrupted by disconnect.
            self.pending_attach = None;
        }
        let old_root = cx.entity();
        let (rt, local_server, server, cli) =
            (self.rt.clone(), self.local_server.clone(), self.endpoint().to_owned(), self.started_via_cli_server);
        let reopen = self.navigation;
        self.switches.deferred_reopen = Some(reopen);
        let launch_window = self.launch_window;
        let diagnostics_destination_epoch = self.diagnostics_destination_epoch;
        let image_paste = self.image_paste.clone();
        window.defer(cx, move |window, cx| {
            let handoff = old_root.update(cx, |ws, cx| {
                if ws.switches.deferred_reopen != Some(reopen) || !matches!(ws.status(), Link::Connecting) {
                    return None;
                }
                ws.switches.deferred_reopen = None;
                ws.drop_script_questions();
                ws.connection_receipt.clear();
                ws.retire_presenters(cx);
                Some((
                    ws.take_transfer_notice(cx),
                    std::mem::take(&mut ws.question_notices),
                    ws.file_choice.take(),
                    ws.take_retired_file_drop(),
                    ws.switches.take_startup_exact(None),
                    ws.surface.float_shelf.take_presentation(),
                ))
            });
            let Some((transfer_notice, question_notices, file_choice, released_drop, choice, presentation)) = handoff
            else {
                return;
            };
            window.replace_root(cx, move |window, cx| {
                let mut ws =
                    Self::build_base(rt, local_server, server, Default::default(), Some(&opening), cli, window, cx);
                ws.launch_window = launch_window;
                ws.start_opening(opening);
                if let Some(choice) = choice
                    && let Some(id) = ws.pending_attach.as_ref().and_then(PendingAttach::active_id)
                {
                    ws.switches.hold_startup_exact(Some(id), choice);
                }
                ws.image_paste = image_paste;
                ws.file_choice = file_choice;
                ws.released_drop = released_drop;
                ws.question_notices = question_notices;
                ws.diagnostics_destination_epoch = diagnostics_destination_epoch;
                ws.surface.float_shelf = presentation;
                ws.restore_transfer_notice(transfer_notice, cx);
                ws
            });
        });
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

    fn reset_surface_for_switch(&mut self, different_session: bool) {
        let surface = &mut self.surface;
        if different_session {
            // Tab order only applies within one session.
            surface.stage_window = None;
            surface.tab_shift.snap(0.0);
            surface.tab_fade.snap(1.0);
        }
        surface.find = None;
        surface.copy = None;
        surface.note_bounds.clear();
        surface.held_terminal_keys.clear();
        surface.mouse_reports.forget(|_| true);
        surface.pane_motion.clear();
        surface.tiled_drop_presentation = tiled_drag::Presentation::default();
        surface.dim.clear();
        surface.progress.clear();
        surface.drag = None;
        surface.hovered_divider = None;
        surface.ring.clear();
        surface.last_click = None;
        self.retire_session_composition();
    }

    fn install_switched_view(
        &mut self,
        session_id: String,
        view: Value,
        cx: &mut Context<Self>,
    ) -> Option<(Option<String>, bool)> {
        let different_session = self.shown_id() != session_id;
        let landing = self.displayed.begin_switch(session_id, self.accepted_epoch())?;
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.record_held = false;
        let onboarding_done = self.onboarding_done.take_if(|done| done != landing.destination());
        let shown = self.displayed.shown_id();
        if self.sessions.lost(shown, false) || self.switches.is_handover_from(shown) {
            self.ending.remove(shown);
        }
        self.ends = self.closes_with_session.fresh_ends(landing.destination());
        let outgoing = (!shown.is_empty() && self.sessions.position(shown).is_some()).then(|| shown.to_owned());
        let stale = outgoing.as_ref().is_some_and(|id| self.older_than_tab_transfer(id, self.snapshot().raw()));
        if let Some(id) = &outgoing {
            self.sidebar_state.snapshot_view(id, self.displayed.snapshot().raw());
        }
        self.sidebar_state.clear_refresh_needed(landing.destination());
        self.leave_outcomes();
        self.preview_theme(None, cx);
        self.clear_geometry_drags();
        self.switches.finish_attachment();
        if different_session {
            self.pane_sizing.new_attachment();
            self.recover_switch_input(false, cx);
            self.switcher.take_if(|s| s.reveal.closing);
        }
        self.sidebar_swipe.reset();
        let shown = self.displayed.show_switch(landing);
        self.presenters_transition(presenter_window::Transition::Switched { different_session }, cx);
        if let Some(id) = outgoing.filter(|_| stale) {
            self.request_session_view(&id, u64::MAX);
        }
        self.local_pane_focus = None;
        let confirmed = self.displayed.confirm_switch(shown, self.control_state.accepted_epoch());
        self.for_each_surface(|ws| ws.reset_surface_for_switch(different_session));
        self.terminals.retire_for_switch();
        self.theme_delivery.attached();
        // Activity is kept: it covers every session, and the
        // events for this one kept coming while it wasn't shown.
        self.outcomes.clear();
        self.rename = None;
        // A question follows the attachment, not the session being shown.
        if !self.has_script_question_card() {
            self.leave_palette_sessions();
            self.palette = None;
        }
        self.palette_snapshot = None;
        self.tab_menu.take_if(|menu| menu.session.is_some() || menu.reveal.closing);
        self.finish_session_shortcuts();
        self.terminals.clear_size_candidates();
        self.tab_reorder.cancel();
        self.displayed.finish_switch(confirmed);
        // Lifts the closed blocks too, so a same-ID restore can follow them again.
        let (inbox, data_rx) = self.terminals.renew_for_switch();
        Self::pump_data(inbox, data_rx, cx);
        let installed = self.apply_view(view);
        self.take_outcomes();
        self.remember_shown();
        Some((onboarding_done, installed))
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
