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
    view::SessionView,
};
use serde_json::{Value, json};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
};

use crate::{
    activity::StatusSample,
    attachments::{Attachments, ShownLease},
    commands::Fold,
    drag_resize::DragUpdate,
    motion::{BoundsSpring, Feel, Spring, Style},
    split::Placement,
    term::Term,
    theme::{Theme, alpha, color},
};

mod appearance;
pub(crate) use appearance::{EditorThemePreview, set_editor_theme_preview};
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
mod copy_feedback;
pub use copy_feedback::{Chip, Shine};
mod copy_mode;
mod directory;
pub(crate) use directory::PathBrowserConnection;
mod drag_geometry;
pub(crate) use drag_geometry::GeometryCapture;
pub(crate) mod file_transfer;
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
mod pane_focus;
mod pane_gestures;
pub use pane_gestures::{Drag, SelectionDrag};
mod pane_layout;
mod pane_write;
mod remote_control;
pub(crate) mod resume_card;
mod script_actions;
pub(crate) use script_actions::ActionOrigin;
pub(crate) mod script_questions;
mod session_activity;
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
mod switching;
mod tab_attention;
pub(crate) use tab_attention::{MarkToggle, mark_toggle};
mod tab_reorder;
mod tab_shortcut_hints;
mod terminal_keys;
mod terminal_streams;
pub(crate) mod tiled_drag;
mod transfer_tab;
mod undo_close;
pub use undo_close::UndoOutcome;
mod window_resize;
mod window_state;
pub(crate) use move_tab::{pending_ssh_tunnels, quit_if_idle};
use ordered_queue::{Ordered, OrderedTx, focus_target_gone, run_ordered};
use pane_focus::{FocusCompletion, FocusOrder, FocusView, LocalPaneFocus};
use switching::{
    HANDOVER_TRIES, Handover, NotificationRaise, RestoreAttach, SessionCompletion, SessionTarget, SwitchIntent,
    SwitchReply, SwitchState,
};

/// Results of work done on the network runtime.
pub enum Msg {
    Attached {
        id: u64,
        attachment: Attachment,
        warning: Option<String>,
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
    ThemeAttachmentChecked {
        connection: u64,
        session: String,
        view: Option<Value>,
    },
    /// Every session, as read at an event `seq` on the connection of a
    /// `SessionList` epoch.
    Sessions(Vec<SessionEntry>, u64, u64, Instant),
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
    /// A held block's stream ended, but the server still has the pane.
    RepairClosedStream {
        block: String,
        stream: watch::Sender<()>,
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
    /// The ports the target pane's programs listen on, for Forward Port.
    PortHints(crate::forward::Stamp, crate::forward::PortList, Option<u64>),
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
    pub rt: Handle,
    pub local_server: String,
    pub server: String,
    pub ctl: Option<Control>,
    pub(crate) restart_probe: crate::server_restart::Probe,
    pub(crate) file_transfer: file_transfer::Transfers,
    image_paste: image_paste::UploadSlot,
    file_choice: Option<std::rc::Rc<insert_file::FileChoice>>,
    pub(crate) attachments: Option<Attachments>,
    /// The socket whose state the UI has accepted.
    control_connection: u64,
    clipboard_binding: Option<clipboard::Binding>,
    sidebar_control_since: Option<Instant>,
    /// The socket for which attachment setup or recovery has completed.
    attachment_connection: u64,
    /// Distinguishes successive controls, whose handshake epochs start over.
    pub(crate) control_incarnation: u64,
    remote_control: remote_control::State,
    pane_drop_methods: Option<tiled_drag::protocol::MethodCache>,
    pane_drop_pending: tiled_drag::protocol::PendingDrops,
    diagnostics_destination_epoch: u64,
    connection_receipt: WorkspaceReceipt,
    /// The first socket of the current server-side client, even if it is gone.
    control_client_since: u64,
    /// Keys, mouse reports and pastes for the terminals, in order.
    input: Option<TerminalInput>,
    _close_window_sub: Subscription,
    _quit_sub: Subscription,
    pub link: Link,
    pub session_id: String,
    pub view: Value,
    revision: u64,
    /// The newest revision each session has announced, which a view read
    /// while switching may already be behind.
    view_revisions: rex_core::view::Announced,
    tab_transfers: transfer_tab::Transfers,
    local_pane_focus: Option<LocalPaneFocus>,
    paste_view: watch::Sender<u64>,
    badge_list_at: Option<Instant>,
    badge_views: HashMap<String, Instant>,
    pub sessions: session::SessionList,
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
    /// Where the shown session was last in the list, for picking the one
    /// that takes its place when it's gone; a snapshot may already lack it.
    shown_at: usize,
    /// A shown session missing from the list, being checked with the server.
    probing: Option<String>,
    /// A destroyed session loses its direct attachment even if Undo brings its ID back.
    pub(crate) shown_destroyed: bool,
    pending_create_notices: Vec<String>,
    /// Sessions this window is closing, which leave without a warning and
    /// without first showing that they have no tabs.
    pub ending: HashSet<String>,
    /// What this window did lately that can empty the shown session.
    pub ends: crate::closing::Ends,
    pub terms: HashMap<String, Term>,
    /// The textures of each drawn pane's kitty graphics images. They live in
    /// the window's atlas, so they are released through the window when a
    /// pane stops showing them.
    pub images: HashMap<String, crate::images::Textures>,
    /// When the redraw that advances image animations is due, while one is
    /// waiting.
    pub images_due: Option<Instant>,
    /// When a resize preview next needs a paint without input.
    pub resize_preview_due: Option<Instant>,
    /// Bytes `write` was given, for tests of what reaches a program.
    #[cfg(test)]
    pub(crate) test_writes: std::cell::RefCell<Vec<(String, Vec<u8>)>>,
    /// Errors for blocks whose stream ended or never started.
    pub term_errors: HashMap<String, String>,
    streams: HashMap<String, terminal_streams::InstalledStream>,
    theme_delivery: ThemeDelivery,
    data_tx: mpsc::UnboundedSender<DataMsg>,
    pub(crate) msg_tx: mpsc::UnboundedSender<Msg>,
    /// Calls whose order matters, such as theme changes and a divider
    /// being dragged, go through one task: the server may run requests sent
    /// together at the same time, and the last one sent must win.
    ordered_tx: Option<OrderedTx>,
    focus_order: FocusOrder,
    /// Blocks the server closed, which must not get a new stream from a
    /// frame drawn before the view without them arrives.
    closed: HashSet<String>,
    /// The colors drawn in this window, including any active preview.
    pub theme: Theme,
    /// The only theme sent to Rex; previews are local to the app.
    saved_theme: Theme,
    saved_defaults: TerminalDefaults,
    display_defaults: TerminalDefaults,
    picker_theme: Option<Theme>,
    _editor_theme_sub: Subscription,
    _desktop_text_sub: Subscription,
    pub motion: Style,
    pub focus: FocusHandle,
    pub clock: Instant,

    pub placement: Placement,
    pub pane_motion: HashMap<String, BoundsSpring>,
    pub dim: HashMap<String, Spring>,
    pub ring: crate::pane_decor::FocusRing,
    pub drag: Option<Drag>,
    mouse_reports: mouse_reports::MouseReports,
    tiled_release_pending: Option<tiled_drag::ReleaseSuppression>,
    tiled_focus_gate: Option<tiled_drag::hover::Gate>,
    pub(crate) tiled_drop_presentation: tiled_drag::Presentation,
    drag_previews: drag_geometry::Previews,
    pub hover_focus: crate::hover_focus::HoverFocus,
    pub autobalance: crate::autobalance::Autobalance,
    /// The divider last hovered with no drag in progress, so a pointer that
    /// stays in one place doesn't redraw every frame.
    pub hovered_divider: Option<(String, String)>,
    /// The header button under the pointer, by the bar's key, and since when.
    pub hovered_btn: Option<(String, crate::header::HeaderBtn)>,
    pub btn_hover_at: Instant,
    /// The toolbar, sidebar or find bar control whose tooltip is due.
    pub hover_tip: Option<crate::tooltip::Shown>,
    /// A tab's card that a press or a key took down, which stays down until
    /// the pointer leaves the tab.
    pub tip_dismissed: Option<String>,
    /// How far each tiled pane's header bar has come in, 0 to 1.
    pub header_shown: HashMap<String, Spring>,
    /// The tiled pane whose top edge the pointer is near.
    pub header_hover: Option<String>,
    /// A bar brought up by Reveal Pane Header, and when.
    pub header_reveal: Option<(String, Instant)>,
    pub menu: Option<crate::contextmenu::ContextMenu>,
    resume_card: Option<resume_card::Card>,
    pending_resume_focus: Option<resume_card::PendingResumeFocus>,
    resume_request_id: u64,
    /// The filter menu replaced the sidebar's filter button with its field.
    pub host_filter_menu: bool,
    /// The pane a command from a header button or a context menu acts on,
    /// over the focused one, while that command runs.
    target: Option<String>,
    /// The link under the pointer while ctrl is held.
    pub hovered_link: Option<crate::links::Hover>,
    pub link_pointer: Option<Point<Pixels>>,
    pub link_ctrl: bool,
    pub(crate) link_hover_key: Option<crate::stage::LinkHoverCell>,
    /// A link just opened, for the flash on its text.
    pub opened_link: Option<crate::links::Hover>,
    /// Where the pointer last was over the stage, so pressing ctrl can light
    /// the link under a pointer that hasn't moved.
    pub pointer: Option<Point<Pixels>>,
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
    pub toast: Option<Toast>,
    pub marked_text: Option<String>,
    empty_preedit: EmptyPreedit,
    /// Pending resize requests per block, sent once a size holds still.
    pub settling: HashMap<String, ((u16, u16), Instant)>,
    pub link_pulse: Instant,
    pub metrics: Option<crate::stage::Metrics>,
    /// Wheel movement not yet a whole row, per pane.
    pub scroll_rows: HashMap<String, crate::stage::ScrollRows>,
    pub scroll_geometry: Option<(Pixels, Pixels, f32)>,
    pub scroll_focus: Option<String>,
    pub(crate) pinch_zoom: crate::stage::PinchZoom,
    pub(crate) sidebar_swipe: crate::stage::SidebarSwipe,
    pub hovers: HashMap<String, Spring>,
    pub row_springs: HashMap<String, (Instant, Spring)>,
    pub tab_highlight: Option<Spring>,
    /// The tab the stage last drew, to tell a tab switch from a pane change.
    pub stage_window: Option<String>,
    pub(crate) float_shelf: crate::float_shelf::FloatShelf,
    pub ghosts: Vec<crate::stage::Ghost>,
    pub tab_shift: Spring,
    pub tab_fade: Spring,
    pub window_fade: Spring,
    /// Panes where they were last drawn.
    pub painted: Vec<(String, Bounds<Pixels>)>,
    pub painted_grids: HashMap<String, crate::stage::GridView>,
    pub autoscrolling: bool,
    /// The titlebar was pressed and a drag would move the window.
    pub title_press: bool,
    /// A press on a pane header's empty space, which a drag turns into a
    /// window move in the sidebar layouts.
    pub header_press: Option<Point<Pixels>>,
    /// A press on the empty part of the sidebar's top row, which a drag
    /// turns into a window move there too.
    pub sidebar_top_press: Option<Point<Pixels>>,
    pub palette: Option<crate::palette::Palette>,
    pub palette_closed: Option<Instant>,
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
    pub activity: crate::activity::Activity,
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
    pub window_active: bool,
    /// Something on screen moves for as long as a state lasts, and redraws
    /// on a slow timer.
    pub ambient: bool,
    pub stage_ambient: bool,
    pub(crate) status_interval: Option<Duration>,
    pub(crate) ambient_tick: Option<(Duration, gpui_kit::Task<()>)>,
    /// The Ghostty config migration reading and writing its themes off the UI
    /// thread.
    ghostty_migration_task: Option<gpui_kit::Task<()>>,
    /// How full each pane's progress bar is drawn, 0 to 1.
    pub progress: HashMap<String, Spring>,
    pub settings: crate::settings::Settings,
    /// The settings as this window last read or wrote them, so a save
    /// writes only what changed here since.
    settings_base: crate::settings::Settings,
    /// The terminal font size, which eases to a new size.
    pub font_size: Spring,
    pub font_moving: bool,
    pub find: Option<crate::find::Find>,
    /// Where the focused pane's cursor was last drawn, and the smear from
    /// its previous place while it fades.
    pub cursor_at: Option<(String, (u16, u16), Bounds<Pixels>)>,
    pub trail: Option<crate::stage::Trail>,
    pub cursor_blink_at: Instant,
    pub cursor_blink_gen: u64,
    pub cursor_blink_armed: Option<u64>,
    /// Where panes are laid out, inside the stage's margin.
    pub stage_area: Bounds<Pixels>,
    stage_frame: Option<drag_geometry::StageFrame>,
    window_resize_sample: Option<window_resize::WindowSample>,
    /// The pane the shown tab has zoomed, as last laid out, so a zoom or a
    /// restore takes its own span.
    pub stage_zoom: Option<String>,
    pub copy: Option<crate::copymode::CopyMode>,
    /// The key-down whose input method commit is still pending.
    typed_by: Option<TypedBy>,
    held_terminal_keys: terminal_keys::HeldKeys,
    /// The sidebar row last clicked, and when.
    pub last_click: Option<(String, Instant)>,
    /// A tab whose close button was clicked once, and when.
    pub armed_close: Option<(String, Instant)>,
    /// Explicit choices, including same-session tabs and cross-host preflights.
    navigation: u64,
    stream_gen: u64,
    /// The last thing searched for, offered again when find reopens.
    pub last_find: String,
    /// The desktop's appearance, which the app follows unless told otherwise.
    pub system_dark: bool,
    pub find_busy: bool,
    pub toolbar: crate::toolbar::Toolbar,
    pub(crate) tab_reorder: crate::chrome::tab_drag::TabReorder,
    pub switcher: Option<crate::switcher::Switcher>,
    pub host_sessions: crate::switcher::HostSessionCache,
    // On drop, cancel sidebar probes before aborting the pending host attach.
    switches: SwitchState,
    pub home_sync: crate::home_sync::HomeSyncState,
    home_sync_seq: u64,
    pub started_via_cli_server: bool,
    pub activity_panel: Option<crate::activity_panel::ActivityPanel>,
    /// The sidebar shows the Activity list in the place of its sessions.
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
    /// The prompt a click on a link to an app opened, waiting for an answer.
    pub(crate) pending_terminal_link: Option<link_consent::PendingTerminalLink>,
    consent_seq: u64,
    /// How the Activity popover groups its rows, kept between openings.
    pub activity_grouping: crate::activity::Grouping,
    pub tab_menu: Option<crate::tab_menu::TabMenu>,
    _tab_menu_keys: Subscription,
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
    /// A pause before the first attachment must not turn a move into a best-effort restore.
    pending_attach: Option<attach_failure::PendingAttach>,
    /// This window shows This Computer only because the reopened host was
    /// unreachable, so it leaves the record alone until a session is chosen:
    /// the next launch tries that host again.
    record_held: bool,
    /// What `rex skill status` said, once it has been asked.
    pub(crate) onboarding_agents: Option<Result<crate::agents::SkillStatus, String>>,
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
    pub key_state: crate::server_keymap::KeyState,
    key_repeat: Option<(RepeatKey, KeyRepeat)>,
    /// Commands a script's action asked for. They run at the next frame,
    /// which has the window some of them need.
    pub queued: Vec<Command>,
    pub window_handle: AnyWindowHandle,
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
/// chunks costs far less. A message for anything else is left in `held`,
/// which must be empty on entry.
fn join_chunks(m: DataMsg, rx: &mut mpsc::UnboundedReceiver<DataMsg>, held: &mut Option<DataMsg>) -> DataMsg {
    let DataMsg::Chunk { block, mut bytes } = m else { return m };
    while bytes.len() < MAX_JOINED {
        match rx.try_recv() {
            Ok(DataMsg::Chunk { block: b, bytes: more }) if b == block => bytes.extend_from_slice(&more),
            Ok(other) => {
                *held = Some(other);
                break;
            }
            Err(_) => break,
        }
    }
    DataMsg::Chunk { block, bytes }
}

/// How long one turn of feeding terminal output may hold the main thread
/// before it lets the window draw and take input. Time rather than bytes,
/// because a chunk's cost varies: one that doesn't finish a snapshot decodes
/// the whole snapshot so far again.
const DRAIN_BUDGET: Duration = Duration::from_millis(8);
/// Bounds one joined chunk, and so the time one call to feed a pane takes.
const MAX_JOINED: usize = 1 << 20;

pub struct Attachment {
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

/// Which session a workspace window opens on.
#[derive(Clone, Debug, PartialEq)]
pub enum Opening {
    /// An explicit session query, or with no query, the first session or a new main.
    Pick(Option<String>),
    /// The session with this ID, else the first one, else a new one named
    /// main. A session from an earlier run may be gone, which isn't a
    /// failure.
    Restore(String),
    /// A new session the server names. A server shows one tab per session
    /// at a time, so a second window on the same session would only mirror
    /// the first.
    NewSession,
    /// Exact ID: a missing destination must not open a different session.
    Transferred { id: String, tab: String, name: String },
}

#[derive(Debug, PartialEq)]
enum InitialSession<'a> {
    Resolve(&'a str),
    Attach(&'a str),
    Transfer { id: &'a str, tab: &'a str, name: &'a str },
    Create(Option<&'static str>),
}

impl Opening {
    fn initial_session<'a>(&'a self, sessions: &'a [session::SessionEntry]) -> anyhow::Result<InitialSession<'a>> {
        let existing = match self {
            Self::NewSession => return Ok(InitialSession::Create(None)),
            Self::Transferred { id, tab, name } => return Ok(InitialSession::Transfer { id, tab, name }),
            Self::Pick(Some(query)) => return Ok(InitialSession::Resolve(query)),
            Self::Pick(None) => sessions.first(),
            Self::Restore(id) => crate::last_session::pick(sessions, id),
        };
        Ok(existing.map_or(InitialSession::Create(Some("main")), |s| InitialSession::Attach(&s.id)))
    }
}

fn window_options(cx: &App) -> (WindowOptions, window_state::Launch) {
    let shadow = if cx.compositor_name() == "X11" { 2.0 * crate::chrome::WINDOW_SHADOW } else { 0.0 };
    // X11 measures the minimum against the CSD buffer; reserve the shared shadow on both sides
    // so its visible frame matches Wayland's 720 × 524 minimum.
    let minimum = size(px(720. + shadow), px(524. + shadow));
    let launch = window_state::Launch::new(cx, minimum);
    let options = WindowOptions {
        window_bounds: Some(launch.bounds),
        window_min_size: Some(minimum),
        app_id: Some(crate::DESKTOP_APP_ID.into()),
        icon: crate::icons::window_icon(cx.compositor_name()),
        window_decorations: Some(WindowDecorations::Client),
        // Required for client-side rounded corners and drop shadows on Linux.
        window_background: WindowBackgroundAppearance::Transparent,
        ..gpui_kit::component::TitleBar::window_options()
    };
    (options, launch)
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
    // Only a launch falls back; a host resumed or switched to on purpose
    // shows why it failed.
    let falls_back = crate::last_session::falls_back(&opening, &server, &local_server, started_via_cli_server);
    let activation_runtime = rt.clone();
    let transferred = matches!(opening, Opening::Transferred { .. });
    let first_run = Workspace::walkthrough_on_open(&opening);
    window_state::install(cx);
    let (options, launch) = window_options(cx);
    let handle = cx.open_window(options, |window, cx| {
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
            launch.apply(window, cx);
            Workspace::build_base(
                rt,
                local_server,
                server,
                Default::default(),
                first_run,
                started_via_cli_server,
                window,
                cx,
            )
        })
    })?;
    // A bare starter must publish before it can attach or create a session.
    let warning = match crate::activation::publish(handle, &activation_runtime, cx) {
        Ok(()) => false,
        Err(error) if matches!(publication, crate::activation::Publication::Required) => {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return Err(error.context(crate::activation::Unpublished));
        }
        Err(error) => {
            eprintln!("rex-gui: {}: {error:#}", crate::activation::Unpublished);
            true
        }
    };
    handle.update(cx, |ws, _, cx| {
        ws.start_opening(opening);
        ws.falls_back = falls_back && !matches!(ws.link, Link::Paused { .. });
        if warning {
            ws.toast("Desktop relaunch is unavailable for this window.", true);
            cx.notify();
        }
    })
}

pub(crate) use notifications::raise_window;

/// Every workspace window, to apply a change of settings to all of them.
pub fn workspace_windows(cx: &App) -> Vec<WindowHandle<Workspace>> {
    cx.windows().into_iter().filter_map(|w| w.downcast::<Workspace>()).collect()
}

impl Workspace {
    fn walkthrough_on_open(opening: &Opening) -> bool {
        // The walkthrough must not take over a window opened on an explicit session.
        !matches!(opening, Opening::Pick(Some(_))) && !crate::settings::Settings::file_exists()
    }

    fn start_opening(&mut self, opening: Opening) {
        use attach_failure::{PendingAttach, RetryTarget};
        if self.settings.is_host_paused(&self.server) {
            let host_name = self.settings.host_name(&self.server).unwrap_or_else(|| "Remote Host".to_owned());
            let resume_session = match &opening {
                Opening::Restore(id) | Opening::Transferred { id, .. } => Some(id.clone()),
                _ => None,
            };
            self.link = Link::Paused { host_name, resume_session };
            self.pending_attach = Some(PendingAttach::new(RetryTarget::Original(opening)));
            return;
        }
        // A window opened on a host the user disconnected from waits to be
        // told to connect, as one on a paused host does.
        if crate::host_link::is_disconnected(&self.server) {
            let host_name = self.settings.host_name(&self.server).unwrap_or_else(|| "Remote Host".to_owned());
            let resume_session = match &opening {
                Opening::Restore(id) | Opening::Transferred { id, .. } => Some(id.clone()),
                _ => None,
            };
            self.link = Link::Disconnected { host_name, resume_session };
            self.pending_attach = Some(PendingAttach::new(RetryTarget::Original(opening)));
            return;
        }
        self.start_attach(RetryTarget::Original(opening));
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut ws = Self::build_base(
            rt,
            local_server,
            attached.server,
            std::mem::take(&mut sidebar.picker),
            false,
            false,
            window,
            cx,
        );
        ws.remote_control.pin_host(remote_control_host);
        ws.restore_host_sidebar(sidebar, window, cx);
        if let Some(text) = fallback {
            ws.record_held = true;
            ws.toast(text, true);
        }
        ws.finish_attached(
            Attachment {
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
        first_run: bool,
        started_via_cli_server: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (data_tx, data_rx) = mpsc::unbounded_channel();
        let (msg_tx, msg_rx) = mpsc::unbounded_channel();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.on_blur(&focus, window, |ws, _, _| {
            ws.typed_by = None;
            ws.empty_preedit = EmptyPreedit::Idle;
        })
        .detach();
        let toolbar_focus = cx.focus_handle();
        cx.on_focus_lost(window, |ws, window, cx| {
            if window.focus_lost_restore_target(cx).as_ref() == Some(&ws.toolbar.focus) {
                ws.focus.focus(window, cx);
            }
        })
        .detach();

        let quit_sub = cx.on_app_quit(|ws, _| {
            ws.cancel_tiled_drag();
            ws.cancel_geometry_capture();
            std::future::ready(())
        });

        // A platform resize can be followed by mouse-up before another layout.
        cx.observe_window_bounds(window, |ws, window, cx| {
            window_state::observe(window, cx, false);
            if ws.geometry_bounds_changed(window) {
                cx.notify();
            }
        })
        .detach();

        // Kept current here, not only when drawing: a compositor can hide the
        // window without letting it draw again.
        cx.observe_window_activation(window, |ws, window, cx| {
            ws.window_active = window.is_window_active();
            ws.badge_front_changed(cx);
            crate::activation::focus_changed(window, cx);
            // With several windows, the one used last is the one to reopen.
            if ws.window_active {
                window_state::observe(window, cx, true);
                crate::global_shortcut::focused(window, cx);
                ws.remember_shown();
            } else {
                window_state::blur(window, cx);
                // Ctrl can be released while another window has the keyboard.
                ws.link_ctrl = false;
                ws.sidebar_swipe = Default::default();
                ws.typed_by = None;
                ws.empty_preedit = EmptyPreedit::Idle;
                ws.held_terminal_keys.clear();
                ws.sidebar_resize = None;
                ws.header_press = None;
                ws.sidebar_top_press = None;
                // A platform grab can deliver the release after deactivation.
                ws.cancel_shelf_press();
                ws.cancel_tiled_drag();
                ws.cancel_geometry_capture();
                ws.close_resume_card(window, cx);
                ws.tab_reorder.cancel();
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_visibility(window, |ws, visibility, _, cx| {
            ws.sidebar_window_visible = visibility.is_visible();
            ws.reconcile_sidebar_hosts();
            cx.notify();
        })
        .detach();
        cx.observe_window_appearance(window, |ws, window, cx| {
            ws.system_appearance_changed(is_dark(window.appearance()), cx);
        })
        .detach();

        let settings = crate::settings::Settings::load();
        use_ssh_agent(&settings);
        Self::read_terminal_faces(terminal_family(&settings), cx);
        Self::pump_msgs(window.window_handle(), msg_rx, cx);
        Self::pump_data(0, data_rx, cx);
        // Settings > Remote Hosts connects to and disconnects from hosts the
        // window observes or shows, so a change there reaches every window.
        {
            let mut links = crate::host_link::changes();
            let tx = msg_tx.clone();
            rt.spawn(async move {
                while links.changed().await.is_ok() {
                    if tx.send(Msg::HostLinks).is_err() {
                        return;
                    }
                }
            });
        }
        let window_id = window.window_handle().window_id();
        let workspace = cx.weak_entity();
        let close_window_sub = cx.on_window_closed(move |cx, closed| {
            if closed == window_id {
                let _ = workspace.update(cx, |ws, _| {
                    ws.cancel_geometry_capture();
                    ws.connection_receipt.clear();
                    ws.file_choice = None;
                    if let Some(input) = ws.input.take() {
                        input.close();
                    }
                    ws.held_terminal_keys.clear();
                });
            }
        });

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
        let motion = crate::motion::chosen(
            Style::system(),
            std::env::var("REX_GUI_MOTION").ok().as_deref(),
            settings.animation_style,
        );
        match settings.host_name(&server) {
            None => window.set_window_title("Rex"),
            Some(name) => window.set_window_title(&format!("Rex — {name}")),
        }
        let appearance = settings.color_scheme.as_appearance();
        let dark = settings.effective_dark(is_dark(window.appearance()));
        let slot = settings.extended_palette_enabled(dark);
        let saved_theme = settings.themes().theme(dark);
        let theme = EditorThemePreview::get(cx).unwrap_or(&saved_theme).clone();
        let saved_defaults = TerminalDefaults::new(&saved_theme, slot);
        let display_defaults = TerminalDefaults::new(&theme, slot);
        cx.observe_global::<crate::desktop_theme::DesktopTheme>(Self::desktop_theme_changed).detach();
        let editor_theme_sub = cx.observe_global::<EditorThemePreview>(Self::refresh_display_theme);
        let desktop_text_sub = cx.observe_global::<crate::desktop_text::DesktopTextSize>(|ws, cx| {
            if ws.settings.toolbar_layout.has_sidebar()
                && ws.settings.sidebar_text_size == crate::settings::SidebarTextSize::System
            {
                cx.notify();
            }
        });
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
            server,
            ctl: None,
            restart_probe: Default::default(),
            file_transfer: Default::default(),
            image_paste: Default::default(),
            file_choice: None,
            attachments: None,
            control_connection: 0,
            clipboard_binding: None,
            sidebar_control_since: None,
            attachment_connection: 0,
            control_incarnation: 0,
            remote_control,
            pane_drop_methods: None,
            pane_drop_pending: Default::default(),
            diagnostics_destination_epoch: 0,
            connection_receipt: Default::default(),
            control_client_since: 0,
            link: Link::Connecting,
            session_id: String::new(),
            view: Value::Null,
            revision: 0,
            view_revisions: Default::default(),
            tab_transfers: Default::default(),
            local_pane_focus: None,
            paste_view: watch::Sender::new(0),
            badge_list_at: None,
            badge_views: HashMap::new(),
            sessions: Default::default(),
            session_rows: HashMap::new(),
            session_folds: HashMap::new(),
            leaving: Vec::new(),
            shown_at: 0,
            probing: None,
            shown_destroyed: false,
            pending_create_notices: Vec::new(),
            ending: HashSet::new(),
            ends: Default::default(),
            terms: HashMap::new(),
            images: HashMap::new(),
            images_due: None,
            resize_preview_due: None,
            #[cfg(test)]
            test_writes: Default::default(),
            term_errors: HashMap::new(),
            streams: HashMap::new(),
            theme_delivery: ThemeDelivery::default(),
            data_tx,
            msg_tx,
            ordered_tx: None,
            focus_order: FocusOrder::default(),
            input: None,
            _close_window_sub: close_window_sub,
            _quit_sub: quit_sub,
            closed: HashSet::new(),
            theme,
            saved_theme,
            saved_defaults,
            display_defaults,
            picker_theme: None,
            _editor_theme_sub: editor_theme_sub,
            _desktop_text_sub: desktop_text_sub,
            motion,
            focus,
            clock: Instant::now(),
            placement: Placement::default(),
            pane_motion: HashMap::new(),
            dim: HashMap::new(),
            ring: Default::default(),
            drag: None,
            tiled_release_pending: None,
            tiled_focus_gate: None,
            tiled_drop_presentation: tiled_drag::Presentation::default(),
            drag_previews: Default::default(),
            hover_focus: Default::default(),
            autobalance: Default::default(),
            hovered_divider: None,
            hovered_btn: None,
            btn_hover_at: Instant::now(),
            hover_tip: None,
            tip_dismissed: None,
            header_shown: HashMap::new(),
            header_hover: None,
            header_reveal: None,
            menu: None,
            resume_card: None,
            pending_resume_focus: None,
            resume_request_id: 0,
            host_filter_menu: false,
            target: None,
            hovered_link: None,
            link_pointer: None,
            link_ctrl: false,
            link_hover_key: None,
            opened_link: None,
            pointer: None,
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
            toast: None,
            marked_text: None,
            empty_preedit: EmptyPreedit::Idle,
            settling: HashMap::new(),
            link_pulse: Instant::now(),
            metrics: None,
            pinch_zoom: Default::default(),
            sidebar_swipe: Default::default(),
            scroll_rows: HashMap::new(),
            scroll_geometry: None,
            scroll_focus: None,
            hovers: HashMap::new(),
            row_springs: HashMap::new(),
            tab_highlight: None,
            stage_window: None,
            float_shelf: Default::default(),
            ghosts: Vec::new(),
            tab_shift: Spring::pixels(0.0, Feel::Quick),
            tab_fade: Spring::new(1.0, Feel::Quick),
            window_fade: Spring::new(0.0, Feel::Quick),
            painted: Vec::new(),
            painted_grids: HashMap::new(),
            autoscrolling: false,
            title_press: false,
            header_press: None,
            sidebar_top_press: None,
            palette: None,
            palette_closed: None,
            palette_snapshot: None,
            palette_flash: None,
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
            activity: Default::default(),
            outcomes: HashMap::new(),
            session_outcomes: HashMap::new(),
            attention,
            unread_hold: Default::default(),
            window_active: window.is_window_active(),
            ambient: false,
            stage_ambient: false,
            status_interval: None,
            ambient_tick: None,
            ghostty_migration_task: None,
            progress: HashMap::new(),
            font_size: Spring::new(settings.font_size.unwrap_or(crate::stage::FONT_SIZE), Feel::Move),
            keys: crate::keybind::Keymap::new(&settings.shortcuts),
            actions: crate::actions::ClientActions::new(),
            server_keymap: None,
            keymap_request: 0,
            keymap_stamp: None,
            key_state: Default::default(),
            key_repeat: None,
            queued: Vec::new(),
            settings_base: settings.clone(),
            settings,
            font_moving: false,
            find: None,
            cursor_at: None,
            trail: None,
            cursor_blink_at: Instant::now(),
            cursor_blink_gen: 0,
            cursor_blink_armed: None,
            stage_area: Bounds::default(),
            stage_frame: None,
            window_resize_sample: None,
            stage_zoom: None,
            copy: None,
            typed_by: None,
            held_terminal_keys: terminal_keys::HeldKeys::default(),
            mouse_reports: Default::default(),
            last_click: None,
            armed_close: None,
            navigation: 0,
            stream_gen: 0,
            last_find: String::new(),
            system_dark: is_dark(window.appearance()),
            find_busy: false,
            toolbar: crate::toolbar::Toolbar::new(above, toolbar_focus),
            tab_reorder: Default::default(),
            switcher: None,
            host_sessions,
            switches: SwitchState::default(),
            home_sync: crate::home_sync::HomeSyncState::default(),
            home_sync_seq: 0,
            started_via_cli_server,
            activity_panel: None,
            activity_sidebar: false,
            activity_focus: cx.focus_handle(),
            activity_sidebar_labels: false,
            forwards: Vec::new(),
            retired_open_forwards: Vec::new(),
            forward_cleanup_connection: None,
            forward_gate: Default::default(),
            ssh_ask: None,
            pending_terminal_link: None,
            consent_seq: 0,
            activity_grouping: Default::default(),
            tab_menu: None,
            _tab_menu_keys: Self::intercept_tab_menu_keys(window, cx),
            settings_window: None,
            server_version: None,
            onboarding_steps: HashMap::new(),
            onboarding_migration: HashMap::new(),
            onboarding_themes: Default::default(),
            onboarding_footer_focus: None,
            onboarding_return: None,
            onboarding_done: None,
            first_run,
            falls_back: false,
            pending_attach: None,
            record_held: false,
            onboarding_agents: None,
            onboarding_agy: None,
            onboarding_agents_probing: false,
            onboarding_agents_installing: false,
            window_handle: window.window_handle(),
        }
    }

    fn pump_msgs(window: AnyWindowHandle, mut rx: mpsc::UnboundedReceiver<Msg>, cx: &mut Context<Self>) {
        let origin = cx.entity_id();
        cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.recv().await {
                let is_keymap = matches!(msg, Msg::Keymap { .. });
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
        .detach();
    }

    /// Output can arrive faster than frames, so whatever is waiting is fed
    /// in one go, up to `DRAIN_BUDGET`. What's left stays queued, in order,
    /// for the next turn.
    fn pump_data(generation: u64, mut rx: mpsc::UnboundedReceiver<DataMsg>, cx: &mut Context<Self>) {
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
                    if ws.stream_gen != generation {
                        return None;
                    }
                    let deadline = Instant::now() + DRAIN_BUDGET;
                    let mut next = Some(first);
                    let mut spent = false;
                    while let Some(m) = next.take() {
                        ws.on_data(join_chunks(m, &mut rx, &mut held));
                        spent = Instant::now() >= deadline;
                        if spent {
                            break;
                        }
                        next = held.take().or_else(|| rx.try_recv().ok());
                    }
                    cx.notify();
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
        let window = self.window_handle;
        let origin = cx.entity_id();
        let incarnation = self.control_incarnation;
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
                            if ws.ctl.is_none() || ws.control_incarnation != incarnation {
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
        let Attachment { connection, ctl, events, session_id, view, sessions, seq, list_at, instance_id } = att;
        self.control_connection = connection;
        self.sidebar_control_since = Some(Instant::now());
        self.attachment_connection = connection;
        self.control_client_since = self.control_connection;
        let attachments = Attachments::new(ctl.clone(), self.control_connection, session_id.clone());
        self.attachments = Some(attachments.clone());
        let (tx, rx) = ordered_queue::channel();
        self.control_incarnation += 1;
        self.switches.handover = None;
        self.shown_destroyed = false;
        self.switches.restore = RestoreAttach::Idle;
        self.pending_create_notices.clear();
        self.tab_transfers = Default::default();
        self.rt.spawn(run_ordered(rx, ctl.clone(), attachments, self.msg_tx.clone(), self.control_incarnation));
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
        crate::sidebar_ssh::note_attachment(&self.server, ctl.ssh_attachment(self.control_connection));
        self.ctl = Some(ctl);
        self.bind_clipboard(instance_id.as_deref().unwrap_or_default(), connection, cx);
        self.fetch_pane_drop_methods();
        if self.palette.as_ref().is_some_and(|p| p.mode == crate::palette::Mode::Commands) {
            self.probe_server_restart(cx);
            self.probe_transfer_support(cx);
        }
        self.fetch_keymap();
        self.sync_home_hosts(true, cx);
        // The bootstrap call has gone out already, so this asks
        // nothing before it.
        if let Some(ctl) = self.ctl.clone() {
            let tx = self.msg_tx.clone();
            self.rt.spawn(async move {
                if let Ok(v) = session::server_version(&ctl).await {
                    let _ = tx.send(Msg::ServerVersion(v));
                }
            });
        }
        self.link = Link::Up;
        self.connection_receipt.observe_back(connection, Handshake::Fresh, cx);
        self.sidebar_swipe.reset();
        self.session_id = session_id;
        self.remote_control.await_view();
        self.local_pane_focus = None;
        self.paste_view = watch::Sender::new(0);
        self.revision = 0;
        self.theme_delivery.attached();
        self.remember_shown();
        self.attention.attached();
        self.pump_events(events, cx);
        let installed = self.apply_view(view);
        if let Some(w) =
            SessionView::of(&self.view).active_window_id().filter(|w| self.attention.tab(&self.session_id, w).unread)
        {
            self.unread_hold.hold(w);
        }
        let others: Vec<String> = sessions.iter().map(|s| s.id.clone()).filter(|id| *id != self.session_id).collect();
        self.set_sessions(sessions, seq, self.sessions.epoch(), list_at);
        self.badge_front_changed(cx);
        self.sidebar_state.mark_loading(&others);
        if let Some(ctl) = self.ctl.clone() {
            self.rt.spawn(read_activity(
                ctl,
                self.msg_tx.clone(),
                self.control_connection,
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
            Msg::Attached { id, attachment, warning, attach_outcome } => {
                if !self.pending_attach.as_ref().is_some_and(|p| p.accepts(id)) {
                    attachment.ctl.close();
                    return;
                }
                let installed = self.finish_attached(attachment, cx);
                self.connection_receipt.finish_attempt(
                    AttemptKey::Startup(id),
                    attach_outcome,
                    &[AttachmentPhase::view(installed)],
                );
                if let Some(warning) = warning {
                    self.toast(warning, true);
                }
            }
            Msg::Failed { id, failure, attach_outcome } => {
                if self.pending_attach.as_ref().is_some_and(|p| p.accepts(id)) {
                    self.connection_receipt.fail_attempt(AttemptKey::Startup(id), attach_outcome, false);
                    self.connection_receipt.observe(ReceiptTransition::Disconnected, cx);
                    self.on_initial_failure(failure);
                }
            }
            Msg::View { control_id, connection, session, view } => {
                if control_id == self.control_incarnation
                    && self.current_control(connection)
                    && self.session_id == session
                {
                    self.on_front_view(view, cx);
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
            Msg::ThemeAttachmentChecked { connection, session, view } => {
                if self.current_control(connection)
                    && self.session_id == session
                    && !self.shown_destroyed
                    && self.theme_delivery.checked(view.is_some())
                {
                    if let Some(view) = view {
                        self.attachment_connection = connection;
                        self.on_view(view);
                    }
                    self.send_theme();
                }
            }
            Msg::PaneDrop(update) => self.on_pane_drop_update(update),
            Msg::TiledHover(request, result) => self.on_tiled_hover(request, result),
            Msg::RecoveredView { control_id, connection, session, lease, restoring, view, attach_outcome } => {
                let observed = control_id == self.control_incarnation
                    && self.control_connection == connection
                    && self.session_id == session;
                let key = AttemptKey::Recovery { connection, control_id };
                let current = observed && self.current_control(connection);
                // A dropped socket can still report how its attach ended.
                if observed && !current && attach_outcome.is_some() {
                    self.connection_receipt.finish_attempt(key, attach_outcome, &[AttachmentPhase::ViewUnavailable]);
                    return;
                }
                let lease_phase = if matches!(lease, ShownLease::Confirmed | ShownLease::NeedsOwnership) {
                    AttachmentPhase::LeaseConfirmed
                } else {
                    AttachmentPhase::LeaseUnconfirmed
                };
                let Some(attached) = self.switches.recovered_view(
                    connection,
                    current,
                    restoring,
                    self.shown_destroyed,
                    lease,
                    view.is_ok(),
                ) else {
                    if current && restoring && self.switches.restore == RestoreAttach::Recovery(connection) {
                        // When a restored session is still missing, an old lease can
                        // survive a failed direct client-list check.
                        let phases: &[_] = if matches!(lease_phase, AttachmentPhase::LeaseUnconfirmed) {
                            &[AttachmentPhase::LeaseUnconfirmed, AttachmentPhase::ViewUnavailable]
                        } else {
                            &[AttachmentPhase::ViewUnavailable]
                        };
                        self.connection_receipt.finish_attempt(key, attach_outcome, phases);
                    }
                    return;
                };
                if self.shown_destroyed {
                    self.shown_destroyed = false;
                    self.switches.finish_recovery();
                    self.probing = None;
                }
                if attached {
                    self.attachment_connection = connection;
                }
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
                self.recover_switch_input(attached, cx);
                if check_defaults {
                    self.send_theme();
                }
            }
            Msg::RepairClosedStream { block, stream } => {
                self.repair_closed_stream(block, stream);
            }
            Msg::Sessions(list, seq, epoch, list_at) => self.set_sessions(list, seq, epoch, list_at),
            Msg::TabTransferred { stamp, outcome } => self.tab_transferred(stamp, outcome, cx),
            Msg::DirectTabReorderSettled => {}
            Msg::TabReordered { control_id, connection, session, token, result } => {
                let live = control_id == self.control_incarnation && self.current_control(connection);
                self.finish_tab_reorder(live, session, token, result);
            }
            Msg::TabOrderView { control_id, connection, session, token, view } => {
                let live = control_id == self.control_incarnation && self.current_control(connection);
                self.finish_tab_order_view(live, session, token, view);
            }
            Msg::Switched { control_id, connection, seq, session_id, view, exact, shown, attach_outcome } => {
                let key = AttemptKey::Session { seq, control_id };
                let reply = SwitchReply {
                    seq,
                    // Sample liveness only for the current attempt; a superseded reply must not read the socket.
                    live: self.switches.attempt == Some(seq)
                        && control_id == self.control_incarnation
                        && self.current_control(connection),
                    navigation: self.navigation,
                    session: &session_id,
                    view: &view,
                    exact: exact.as_ref(),
                };
                match self.switches.complete_session(reply, &self.sessions, &self.sidebar_state, &self.view_revisions) {
                    SessionCompletion::Stale => return,
                    SessionCompletion::Superseded => {
                        self.connection_receipt.finish_attempt(key, None, &[AttachmentPhase::Superseded]);
                        self.finish_session_switch_failed(None);
                        return;
                    }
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
                    SessionCompletion::Install => {}
                }
                let (done, installed) = self.install_switched_view(session_id, view, cx);
                self.connection_receipt.finish_attempt(key, attach_outcome, &[AttachmentPhase::view(installed)]);
                let _ = shown.send(SwitchHandoff::Shown(done));
                self.continue_session_switch(true);
                self.check_shown();
                self.badge_front_changed(cx);
            }
            Msg::NavigateFinished(stamp, update) => self.navigation_finished(stamp, update, cx),
            Msg::UndoFinished { connection, navigation, outcome, settled: _settled } => {
                if !self.current_control(connection) {
                    return;
                }
                self.finish_undo_close(navigation, outcome);
            }
            Msg::SwitchFailed { control_id, connection, seq, target, error, attach_outcome } => {
                let matching = control_id == self.control_incarnation && self.switches.attempt == Some(seq);
                let live = matching && self.current_control(connection);
                // The socket can close before the worker reports the missing reply.
                let lost_reply = matching
                    && attach_outcome == Some(session::AttachOutcome::ConnectionLost)
                    && self.control_connection == connection
                    && self.ctl.as_ref().is_some_and(|ctl| ctl.connection() == connection);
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
            Msg::NewTabIn { control_id, connection, navigation, session, result } => {
                if self.control_incarnation != control_id {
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
                if self.server == server
                    && self.current_control(connection)
                    && navigation.is_none_or(|ticket| ticket == self.navigation)
                {
                    self.finish_other_tab_action(session, window, item, result, cx);
                }
            }
            Msg::SessionActivity { client, connection, session, revision, terminals } => {
                if !self.current_control(connection) || self.ctl.as_ref().is_none_or(|ctl| ctl.client_id != client) {
                    return;
                }
                let current_revision = if session == self.session_id {
                    self.revision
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
                if incarnation != self.control_incarnation
                    || !self.current_control(connection)
                    || self.ctl.as_ref().is_none_or(|ctl| ctl.client_id != client)
                {
                    return;
                }
                if let Some(value) = value {
                    // The connection's instance proof is independent of shortcut freshness.
                    if let Some(id) = value["config"]["instance_id"].as_str() {
                        self.bind_clipboard(id, connection, cx);
                    }
                    if request == self.keymap_request {
                        self.apply_current_keymap(request, value, cx);
                    }
                }
                if let Some(ready) = ready {
                    let _ = ready.send(());
                }
            }
            Msg::PortHints(request, list, seq) => self.receive_forward_hints(request, list, seq),
            Msg::ForwardCleanupReady(connection) => self.close_retired_open_forwards(connection),
            Msg::ClientActions(list) => self.client_actions(list, cx),
            Msg::ServerVersion(v) => self.publish_server_version(v, cx),
            Msg::Probed { connection, session, gone } => {
                if self.current_control(connection) && self.probing.as_deref() == Some(session.as_str()) {
                    self.probing = None;
                    if gone && session == self.session_id && !self.is_switching() {
                        if !self.shown_destroyed {
                            self.shown_destroyed = true;
                            self.retire_tab_menu();
                            self.cancel_navigation_step();
                        }
                        self.shown_session_closed();
                    }
                }
            }
            Msg::Status(s) => self.toast(s, true),
            Msg::Note(s) => self.toast(s, false),
            Msg::BadgeObserversChanged => cx.defer(crate::diagnostics_window::receipt_changed),
            Msg::Activity { connection, session, block, sample } => {
                if !self.current_control(connection) || !self.has_terminal(&session, &block) {
                    return;
                }
                self.apply_block_activity(session, block, sample);
            }
            Msg::TerminalSample(sample) => {
                if let Some(ctl) = &self.ctl
                    && self.current_control(self.control_connection)
                    && self.has_terminal(&sample.session, &sample.block)
                {
                    sample.apply(&ctl.client_id, self.control_connection, &mut self.activity);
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
            Msg::HostSwitchReady { seq, host_name, attached, list_at, attach_outcome } => {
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
                let remote_control_host = pending.remote_control_host.take();
                let same_host_identity = remote_control::read_settings().is_some_and(|settings| {
                    settings.remote_control_source(&self.local_server, &attached.server) == remote_control_host
                });
                if !self.is_configured_target(&attached.server)
                    || !same_host_identity
                    || paused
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
                            } else if !same_host_identity {
                                format!("Host “{host_name}” changed while connecting")
                            } else {
                                format!("Host “{host_name}” was removed")
                            },
                            true,
                        ),
                    }
                    if let Some(f) = fallback {
                        self.link = Link::StartupFailed(f.failure.fallback_failed());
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
                if let Some(ctl) = &self.ctl {
                    ctl.close();
                }
                let settings = self.settings_window.take();
                let settings_source = cx.entity_id();
                let rt = self.rt.clone();
                let local_server = self.local_server.clone();
                let win_handle = self.window_handle.downcast::<Workspace>().expect("workspace window");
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
                            let image_paste = ws.image_paste.clone();
                            let file_choice = ws.file_choice.take();
                            let question_notices = std::mem::take(&mut ws.question_notices);
                            ws.connection_receipt.clear();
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
                                    window,
                                    cx,
                                );
                                ws.image_paste = image_paste;
                                ws.file_choice = file_choice;
                                ws.question_notices = question_notices;
                                let source = cx.entity();
                                if let Some(handle) = settings
                                    && handle
                                        .update(cx, |sw, settings_window, cx| {
                                            if !sw.shortcut_source_is(settings_source) {
                                                return false;
                                            }
                                            // Edit Host targets a saved host, not the workspace's active server.
                                            if !sw.is_editing_host() {
                                                settings_window.remove_window();
                                                return false;
                                            }
                                            sw.set_shortcut_source(&source, ws.current_shortcut_map(), cx);
                                            sw.follow_workspace(&ws.server, ws.report(window), cx);
                                            true
                                        })
                                        .unwrap_or(false)
                                {
                                    ws.settings_window = Some(handle);
                                }
                                ws.restore_transfer_notice(transfer_notice, cx);
                                ws.diagnostics_destination_epoch = diagnostics_destination_epoch;
                                if let Some((session, tab)) = sidebar_close
                                    && session == ws.session_id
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
                    self.link = Link::StartupFailed(f.failure.fallback_failed());
                    cx.notify();
                    return;
                }
                self.report_host_switch_failure(&pending, &canonical, &host_name, &error, cx);
            }
            Msg::PassiveHomeResolved { seq, resolution } => {
                self.on_passive_home_resolved(seq, resolution);
            }
            Msg::HomeSynced { seq, report } => {
                if seq != self.home_sync_seq {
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
        if matches!(self.link, Link::Paused { .. }) {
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
                _ => {
                    self.forward_port_event(connection, seq, &event);
                    self.on_server_event(seq, &event, (connection, received_at, window), cx);
                }
            },
            control::Event::Lost(why) => {
                self.note_sidebar_control_lost();
                self.connection_receipt.observe(ReceiptTransition::Lost, cx);
                self.reset_navigation();
                self.drop_script_questions();
                // The socket can already be back before the workspace drains this event.
                let live = self.ctl.as_ref().filter(|ctl| ctl.is_up()).map(Control::connection);
                self.retain_key_releases(live);
                self.clear_geometry_drags();
                self.float_shelf.accept_tab(None);
                self.cancel_shelf_press();
                self.theme_delivery.suspend();
                self.suspend_open_forwards();
                self.link = Link::Lost(why);
                self.retire_resume_if_moved();
                self.tab_reorder.disconnect();
                self.tab_transfers.connection_lost();
                self.link_pulse = Instant::now();
            }
            control::Event::Back { resumed, connection } => self.on_back(connection, resumed, cx),
            control::Event::Gone(why) => {
                self.clipboard_binding = None;
                self.connection_receipt.observe(ReceiptTransition::Gone, cx);
                self.connection_receipt.supersede(AttemptKind::Session);
                self.connection_receipt.supersede(AttemptKind::Recovery);
                self.retire_pane_gestures(|_| true);
                self.clear_geometry_drags();
                self.reset_navigation();
                self.drop_script_questions();
                self.held_terminal_keys.clear();
                self.float_shelf.accept_tab(None);
                self.cancel_shelf_press();
                self.theme_delivery.suspend();
                self.suspend_open_forwards();
                self.switches.cancel_session();
                self.link = Link::Failed(why);
                self.recover_switch_input(false, cx);
                self.show_pending_create_notices();
                self.retire_resume_if_moved();
                self.tab_reorder.disconnect();
                self.tab_transfers.connection_lost();
                if self.server.trim().starts_with("ssh://") {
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
            Some("keymap_changed") => self.on_keymap_changed(ev),
            Some("hosts_changed") => self.on_home_hosts_changed(ev, cx),
            Some("tailscale_status_changed") => self.on_tailscale_status(ev, cx),
            Some("session_created") => {
                if let Some(id) = ev["payload"]["session"]["session_id"].as_str()
                    && id != self.session_id
                {
                    self.request_session_view(id, u64::MAX);
                }
            }
            Some("session_destroyed") => {
                let id = ev["payload"]["session_id"].as_str().unwrap_or_default();
                // The shown one is still ending until the window has moved on.
                if id == self.session_id {
                    self.shown_destroyed = true;
                    self.retire_tab_menu();
                    self.recover_switch_input(false, cx);
                    if self.switches.restore != RestoreAttach::Idle {
                        self.switches.restore = RestoreAttach::Destroyed;
                    }
                    self.retire_pane_gestures(|_| true);
                    self.cancel_navigation_step();
                    self.clear_geometry_drags();
                    self.held_terminal_keys.clear();
                    self.retire_file_choice_if_moved();
                    self.retire_resume_if_moved();
                } else {
                    self.ending.remove(id);
                }
                self.activity.forget_session(id);
                self.session_outcomes.remove(id);
                self.tab_reorder.retain_pending(|session| session != id);
                self.attention.forget_session(id);
                self.view_revisions.forget(id);
                self.badge_views.remove(id);
                self.sidebar_state.forget_session(id);
            }
            Some("session_event") => {
                let session = ev["payload"]["session_id"].as_str().unwrap_or_default();
                let inner = &ev["payload"]["event"];
                if inner["type"] == "block_closed"
                    && let Some(block) = inner["payload"]["block_id"].as_str()
                {
                    self.forwards.retain(|f| f.tunnel.block != block);
                }
                if inner["type"] == "session_view_changed"
                    && let Some(rev) = inner["payload"]["revision"].as_u64()
                {
                    self.view_revisions.note(session, rev);
                }
                if session == self.session_id {
                    self.on_shown_session_event(seq, inner, source, cx);
                } else {
                    self.on_other_session_event(seq, session, inner, cx);
                }
            }
            _ => {}
        }
        if sessions_changed || self.shown_destroyed {
            self.check_shown();
        }
    }

    fn on_shown_session_event(&mut self, seq: u64, ev: &Value, source: clipboard::Source<'_>, cx: &mut Context<Self>) {
        match ev["type"].as_str() {
            Some("session_view_changed") => {
                let rev = ev["payload"]["revision"].as_u64().unwrap_or(u64::MAX);
                if rev > self.revision {
                    self.refresh_view();
                }
            }
            Some("block_event") => self.on_block_event(seq, &ev["payload"], source, cx),
            Some("block_closed") => {
                if let Some(b) = ev["payload"]["block_id"].as_str() {
                    self.closed.insert(b.to_owned());
                    self.retire_file_choice_if_moved();
                    self.retire_resume_if_moved();
                    self.terms.remove(b);
                    self.term_errors.remove(b);
                    self.activity.forget(b);
                    for (tab, pending) in &mut self.outcomes {
                        pending.close_pane(b, tab);
                    }
                    self.close_tiled_source(b);
                    self.retire_pane_gestures(|block| block == b);
                    self.streams.remove(b);
                    self.theme_delivery.forget(b);
                    self.settling.remove(b);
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
        if let Some(at) = self.sessions.position(&self.session_id) {
            self.shown_at = at;
            if self.shown_destroyed && self.sessions.is_loaded() {
                self.probing = None;
                if matches!(self.switches.restore, RestoreAttach::Destroyed)
                    || matches!(self.switches.restore, RestoreAttach::Switch(c) | RestoreAttach::Recovery(c) if c == self.control_connection)
                {
                    return;
                }
                // A restored ID can keep this window here until the handover's
                // view is accepted. Never invalidate an explicit switch.
                if self
                    .switches
                    .handover
                    .as_ref()
                    .is_some_and(|h| h.from == self.session_id && h.switch == self.switches.attempt)
                {
                    self.connection_receipt.supersede(AttemptKind::Session);
                    self.switches.attempt = None;
                }
                if !self.is_switching() {
                    let (id, target) =
                        self.switches.next.take().unwrap_or_else(|| (self.session_id.clone(), SessionTarget::Restored));
                    self.show_session(id, target);
                }
            }
            return;
        }
        if !self.sessions.lost(&self.session_id, self.is_switching())
            || self.probing.as_deref() == Some(self.session_id.as_str())
        {
            return;
        }
        let Some(ctl) = self.ctl.clone() else { return };
        let (tx, session, connection) = (self.msg_tx.clone(), self.session_id.clone(), self.control_connection);
        self.probing = Some(session.clone());
        self.rt.spawn(async move {
            let r = ctl.call_on_connection(connection, "session.view", json!({"session_id": session})).await;
            let gone = r.is_err_and(|e| e.to_string().starts_with("session_not_found"));
            let _ = tx.send(Msg::Probed { connection, session, gone });
        });
    }

    /// The shown session is gone: show the one that took its place in the
    /// list, or the one before it, or a new one, but make at most one.
    fn shown_session_closed(&mut self) {
        let h = match &mut self.switches.handover {
            Some(h) if h.from == self.session_id => h,
            _ => {
                let warn = !self.ending.contains(&self.session_id);
                self.toast(format!("{} was closed", self.session_label()), warn);
                self.switches.handover.insert(Handover {
                    from: self.session_id.clone(),
                    tries: 0,
                    created: false,
                    attempted: HashSet::new(),
                    switch: None,
                })
            }
        };
        let next = self.sessions.successor(self.shown_at);
        if h.tries >= HANDOVER_TRIES || (h.created && next.is_none()) {
            return;
        }
        match next {
            Some(next) => {
                let next = next.id.clone();
                if !h.attempted.insert(next.clone()) {
                    return;
                }
                h.tries += 1;
                self.request_session_switch(next, None);
            }
            None => {
                h.tries += 1;
                h.created = true;
                self.replace_last_session();
            }
        }
        if let Some(h) = &mut self.switches.handover {
            h.switch = self.switches.attempt;
        }
    }

    fn on_block_event(&mut self, seq: u64, ev: &Value, source: clipboard::Source<'_>, cx: &mut Context<Self>) {
        let fields = &ev["payload"];
        match ev["name"].as_str() {
            Some("child_exited") => {
                if let Some(block) = ev["block_id"].as_str() {
                    self.ends.child_exited(block);
                }
            }
            Some("clipboard_written") => self.on_clipboard_written(ev, source, cx),
            Some("desktop_notification") => self.on_shown_desktop_notification(ev, fields, cx),
            Some(name @ ("program_status_changed" | "program_status_removed")) => {
                self.on_shown_program_status(seq, ev, fields, name, cx);
            }
            Some("process_changed") => {
                if let Some(block) = ev["block_id"].as_str() {
                    self.activity.apply_front(&self.session_id, block, fields, seq);
                }
            }
            Some("title_changed") => {
                if let Some(block) = ev["block_id"].as_str() {
                    self.note_terminal_title(&self.session_id.clone(), block, fields, seq);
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
        let (Some(ctl), Some(attachments)) = (self.ctl.clone(), self.attachments.clone()) else { return };
        if !resumed {
            self.control_client_since = connection;
        }
        if !ctl.is_up() || ctl.connection() != connection || self.control_connection == connection {
            if self.control_connection != connection {
                self.connection_receipt.observe(ReceiptTransition::SkippedBack, cx);
            }
            return;
        }
        let handshake = if resumed { Handshake::Resumed } else { Handshake::Fresh };
        self.connection_receipt.supersede(AttemptKind::Session);
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.connection_receipt.observe_back(connection, handshake, cx);
        let client_since = self.control_client_since;
        let resumed = (client_since..connection).contains(&self.control_connection);
        self.retain_key_releases(Some(connection));
        self.clear_geometry_drags();
        self.reset_navigation();
        self.control_connection = connection;
        self.sidebar_control_since = Some(Instant::now());
        self.fetch_pane_drop_methods();
        self.local_pane_focus = None;
        self.paste_view = watch::Sender::new(if resumed { self.revision } else { 0 });
        self.float_shelf.accept_tab(None);
        self.cancel_shelf_press();
        self.queue_open_forward_cleanup();
        self.tab_reorder.disconnect();
        self.tab_transfers.connection_lost();
        self.link = Link::Restored(Instant::now());
        self.remote_control.await_view();
        let endpoint = self.server.clone();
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
        crate::sidebar_ssh::note_attachment(&self.server, ctl.ssh_attachment(connection));
        let (restoring, restore_cancelled) = self.switches.reconnect(connection, self.shown_destroyed);
        let control_id = self.control_incarnation;
        if !restore_cancelled {
            self.connection_receipt.start_attempt(AttemptKey::Recovery { connection, control_id });
        }
        self.probing = None;
        self.show_pending_create_notices();
        self.ending.clear();
        self.ends = Default::default();
        if !resumed {
            self.retire_pane_gestures(|_| true);
            self.revision = 0;
            self.view_revisions = Default::default();
            self.sidebar_state.reset_tab_transfer_floors();
            self.closed.clear();
            self.streams.clear();
            self.term_errors.clear();
            self.stream_gen += 1;
            let (data_tx, data_rx) = mpsc::unbounded_channel();
            self.data_tx = data_tx;
            Self::pump_data(self.stream_gen, data_rx, cx);
        }
        // On an unproven socket, install the keymap's process identity before subscribing.
        let (ready, proof) = (!self.resume_clipboard(&ctl, connection)).then(oneshot::channel).unzip();
        self.fetch_keymap_with_completion(ready);
        self.sync_home_hosts(true, cx);
        for t in self.terms.values_mut() {
            t.requested = None;
        }
        self.theme_delivery.suspend();
        self.sessions.reset();
        self.badge_list_at = None;
        self.badge_views.clear();
        self.activity.stale();
        self.activity.clear_titles();
        let attached = resumed.then(|| self.session_id.clone());
        let sidebar_epoch = self.sidebar_state.on_reconnect();
        let (tx, epoch) = (self.msg_tx.clone(), self.sessions.epoch());
        self.rt.spawn(async move {
            if let Some(proof) = proof
                && proof.await.is_err()
            {
                return;
            }
            let Ok(mut attach) = attachments.reconnect(connection, client_since).await else { return };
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
                    .recover_shown(restoring, client_since < connection, &mut attach_outcome)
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

    pub fn is_connected(&self) -> bool {
        self.ctl.as_ref().is_some_and(Control::is_up)
    }

    /// The supervisor can reconnect before the workspace has processed Back.
    pub(crate) fn forward_connection_ready(&self) -> bool {
        self.forward_connection().is_some()
    }

    pub(crate) fn forward_connection(&self) -> Option<u64> {
        self.current_control(self.control_connection).then_some(self.control_connection)
    }

    pub(crate) fn current_control(&self, connection: u64) -> bool {
        self.control_connection == connection
            && self.ctl.as_ref().is_some_and(|ctl| ctl.is_up() && ctl.connection() == connection)
    }

    pub(crate) fn current_control_revision(&self) -> Option<u64> {
        let info = self.ctl.as_ref()?.connection_info()?;
        // The supervisor can publish a new welcome before the GUI sees Back.
        self.current_control(self.control_connection).then_some(info.revision)
    }

    #[cfg(feature = "terminal-a11y-viewport-lab")]
    pub(crate) fn fixture_pane_confirmed(&self, block: &str) -> bool {
        self.current_control(self.attachment_connection)
            && !self.is_switching()
            && !self.has_chosen_host_switch()
            && !self.shown_destroyed
            && !self.view_revisions.newer_than(&self.session_id, self.revision)
            && self.local_pane_focus.as_ref().is_none_or(|focus| !focus.unanswered())
            && self.pending_pane_focus().is_none()
            && SessionView::of(&self.view).active_window().and_then(|tab| tab.focused_block_id()) == Some(block)
            && self.is_terminal_block(block)
            && self.streams.contains_key(block)
            && !self.closed.contains(block)
            && !self.term_errors.contains_key(block)
            && self.resume_card.is_none()
    }

    pub(crate) fn refresh_view(&self) {
        self.read_shown_view(None);
    }

    fn read_shown_view(&self, drag: Option<DragUpdate>) {
        let Some(ctl) = self.ctl.clone() else { return };
        let (tx, session, connection) = (self.msg_tx.clone(), self.session_id.clone(), self.control_connection);
        let control_id = self.control_incarnation;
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
        let v = session::unwrap_view(v);
        let arriving = SessionView::of(&v);
        if !arriving.supersedes(&self.session_id, self.revision) || self.older_than_tab_transfer(&self.session_id, &v) {
            return false;
        }
        if matches!(v.get("windows"), Some(Value::Array(_) | Value::Null)) {
            self.remote_control.accepted_view();
        }
        let rev = arriving.revision();
        if self
            .local_pane_focus
            .as_ref()
            .is_some_and(|focus| !focus.unanswered() && !self.pane_focus_pending_at(focus, rev))
        {
            self.local_pane_focus = None;
        }
        crate::attention::reassign_pending_tabs(&mut self.outcomes, arriving);
        let cleanup = self.ends.cleanup_revision(&self.session_id, &v, &self.view, Instant::now());
        self.revision = rev;
        self.paste_view.send_replace(rev);
        self.badge_views.insert(self.session_id.clone(), Instant::now());
        if (self.typed_by.is_some() || self.empty_preedit != EmptyPreedit::Idle)
            && session::focused_block(&v) != self.focused_block()
        {
            self.typed_by = None;
            self.empty_preedit = EmptyPreedit::Idle;
        }
        if arriving.active_window_id() != SessionView::of(&self.view).active_window_id() {
            self.sidebar_swipe.reset();
        }
        self.view = v;
        self.note_pending_resume_view();
        self.retire_file_choice_if_moved();
        let tab = SessionView::of(&self.view).active_window().and_then(|window| {
            let tab =
                crate::float_shelf::Tab::new(self.control_connection, &self.server, &self.session_id, window.id()?);
            self.float_shelf.note_focus(&tab, window.raw());
            Some(tab)
        });
        self.float_shelf.accept_tab(tab);
        self.validate_tiled_drag();
        self.reconcile_geometry_previews();
        if matches!(&self.drag, Some(Drag::MinimizedFloat(press)) if !self.valid_shelf_press(press)) {
            self.cancel_shelf_press();
        }
        self.retire_resume_if_moved();
        let shown = self.session_id.clone();
        self.observe_tab_order(&shown);
        if let Some(revision) = cleanup {
            self.close_if_emptied(self.session_id.clone(), crate::closing::EmptyAfter::Shown(revision));
        }
        self.autobalance_view();
        self.observe_pane_drop_view();
        self.note_recent_view();
        // Changes announced while switching here, before this view was
        // shown, came in as another session's events.
        if self.view_revisions.newer_than(&self.session_id, rev) {
            self.refresh_view();
        }
        // Every pane's output is followed from the start, so switching to a
        // tab shows its text at once instead of an empty card that fills in.
        let terminals: Vec<String> = session::blocks(&self.view)
            .filter(|b| session::is_terminal(b))
            .filter_map(|b| b["block_id"].as_str().map(str::to_owned))
            .collect();
        let alive: HashSet<&str> = terminals.iter().map(String::as_str).collect();
        self.attention.keep_terminals(&self.session_id, &alive);
        let tabs: HashSet<&str> = SessionView::of(&self.view).windows().filter_map(|w| w.id()).collect();
        self.attention.keep_tabs(&self.session_id, &tabs);
        self.retire_pane_gestures(|b| !alive.contains(b));
        self.streams.retain(|b, _| alive.contains(b.as_str()));
        self.terms.retain(|b, _| alive.contains(b.as_str()));
        self.term_errors.retain(|b, _| alive.contains(b.as_str()));
        self.theme_delivery.retain(&alive);
        self.settling.retain(|b, _| alive.contains(b.as_str()));
        for block in &terminals {
            self.ensure_stream(block);
        }
        let unowned = session::unowned_blocks(&self.view);
        if !unowned.is_empty()
            && let Some(ctl) = &self.ctl
        {
            ctl.send("session.own_block", json!({"session_id": self.session_id, "block_ids": unowned, "mode": "take"}));
        }
        self.send_theme();
        self.read_onboarding_steps();
        true
    }

    /// Drops this window's connection to its host, leaving nothing to draw
    /// until something connects again.
    fn drop_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_chosen_host_switch() {
            self.connection_receipt.supersede(AttemptKind::Host);
            self.switches.cancel_host_with_restore_fallback();
        }
        self.connection_receipt.supersede(AttemptKind::Startup);
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.connection_receipt.supersede(AttemptKind::Session);
        self.switches.pause_fallback = None;
        if let Some(pending) = &mut self.pending_attach {
            pending.suspend();
        }
        self.host_sessions.cancel_in_flight();
        self.drop_script_questions();
        self.close_resume_card(window, cx);
        self.close_switcher(window, cx);
        self.close_palette(window, cx);
        self.close_tab_menu(cx);
        self.tab_reorder.disconnect();
        self.tab_transfers = Default::default();
        self.clear_geometry_drags();
        self.float_shelf.accept_tab(None);
        self.cancel_shelf_press();
        self.sidebar_control_since = None;
        self.clipboard_binding = None;
        if let Some(ctl) = self.ctl.take() {
            ctl.close();
        }
        self.connection_receipt.observe(ReceiptTransition::Disconnected, cx);
        self.ordered_tx = None;
        self.pane_drop_methods = None;
        self.pane_drop_pending = Default::default();
        self.tiled_drop_presentation = tiled_drag::Presentation::default();
        self.reset_navigation();
        self.focus_order = FocusOrder::default();
        self.attachments = None;
        self.input = None;
        self.switches.attempt = None;
        self.recover_switch_input(false, cx);
        self.switches.choose();
        self.held_terminal_keys.clear();
        self.retire_pane_gestures(|_| true);
        self.streams.clear();
        self.terms.clear();
        self.term_errors.clear();
        self.theme_delivery.suspend();
    }

    fn reopen_host(&mut self, opening: Opening, window: &mut Window, cx: &mut Context<Self>) {
        if self.transfer_exit_pending(cx)
            || self.confirm_transfer_host_change(file_transfer::HostChange::Reopen(opening.clone()), window, cx)
        {
            return;
        }
        let paused = matches!(self.link, Link::Paused { .. });
        let disconnected = matches!(self.link, Link::Disconnected { .. });
        if !paused && !disconnected {
            return;
        }
        self.choose_switch_target();
        // Claim the reopen before saving: adopting a merged host edit can also try to resume it.
        self.link = Link::Connecting;
        if paused && self.settings.set_host_paused(&self.server, false) {
            self.save_settings(window, cx);
            if !matches!(self.link, Link::Connecting) {
                return;
            }
        }
        if disconnected {
            crate::host_link::reconnect(&self.server);
        }
        if let Some(target) = self.pending_attach.as_ref().and_then(attach_failure::PendingAttach::target) {
            self.resume_initial_attach(target, cx);
            return;
        }
        let old_root = cx.entity();
        let (rt, local_server, server, cli) =
            (self.rt.clone(), self.local_server.clone(), self.server.clone(), self.started_via_cli_server);
        let presentation = self.float_shelf.take_presentation();
        let diagnostics_destination_epoch = self.diagnostics_destination_epoch;
        let image_paste = self.image_paste.clone();
        window.defer(cx, move |window, cx| {
            let (transfer_notice, question_notices, file_choice) = old_root.update(cx, |ws, cx| {
                ws.drop_script_questions();
                ws.connection_receipt.clear();
                (ws.take_transfer_notice(cx), std::mem::take(&mut ws.question_notices), ws.file_choice.take())
            });
            window.replace_root(cx, move |window, cx| {
                let first_run = Self::walkthrough_on_open(&opening);
                let mut ws = Self::build_base(rt, local_server, server, Default::default(), first_run, cli, window, cx);
                ws.start_opening(opening);
                ws.image_paste = image_paste;
                ws.file_choice = file_choice;
                ws.question_notices = question_notices;
                ws.diagnostics_destination_epoch = diagnostics_destination_epoch;
                ws.float_shelf = presentation;
                ws.restore_transfer_notice(transfer_notice, cx);
                ws
            });
        });
    }

    /// Records the shown session as the one to reopen on the next launch.
    fn remember_shown(&self) {
        if self.record_held || matches!(self.link, Link::Paused { .. } | Link::Failed(_) | Link::StartupFailed(_)) {
            return;
        }
        crate::last_session::remember(&self.server, &self.session_id, &self.settings.remote_hosts);
    }

    fn install_switched_view(
        &mut self,
        session_id: String,
        view: Value,
        cx: &mut Context<Self>,
    ) -> (Option<String>, bool) {
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.record_held = false;
        let onboarding_done = self.onboarding_done.take_if(|done| *done != session_id);
        if self.sessions.lost(&self.session_id, false)
            || self.switches.handover.as_ref().is_some_and(|h| h.from == self.session_id)
        {
            self.ending.remove(&self.session_id);
        }
        self.ends = Default::default();
        let outgoing = (!self.session_id.is_empty() && self.sessions.position(&self.session_id).is_some())
            .then(|| self.session_id.clone());
        let stale = outgoing.as_ref().is_some_and(|id| self.older_than_tab_transfer(id, &self.view));
        if let Some(id) = &outgoing {
            self.sidebar_state.snapshot_view(id, &self.view);
        }
        self.sidebar_state.clear_refresh_needed(&session_id);
        self.leave_outcomes();
        self.preview_theme(None, cx);
        self.find = None;
        self.copy = None;
        self.clear_geometry_drags();
        self.switches.handover = None;
        self.shown_destroyed = false;
        self.switches.restore = RestoreAttach::Idle;
        if self.session_id != session_id {
            self.recover_switch_input(false, cx);
            self.switcher.take_if(|s| s.reveal.closing);
            self.paste_view = watch::Sender::new(0);
            // Tab order only applies within one session.
            self.stage_window = None;
            self.tab_shift.snap(0.0);
            self.tab_fade.snap(1.0);
        }
        self.sidebar_swipe.reset();
        self.session_id = session_id;
        if let Some(id) = outgoing.filter(|_| stale) {
            self.request_session_view(&id, u64::MAX);
        }
        self.local_pane_focus = None;
        self.attachment_connection = self.control_connection;
        self.held_terminal_keys.clear();
        self.mouse_reports.forget(|_| true);
        self.streams.clear();
        self.terms.clear();
        self.term_errors.clear();
        self.theme_delivery.attached();
        // Activity is kept: it covers every session, and the
        // events for this one kept coming while it wasn't shown.
        self.outcomes.clear();
        self.progress.clear();
        self.rename = None;
        // A question follows the attachment, not the session being shown.
        if !self.has_script_question_card() {
            self.leave_palette_sessions();
            self.palette = None;
        }
        self.palette_closed = None;
        self.palette_snapshot = None;
        self.tab_menu.take_if(|menu| menu.session.is_some() || menu.reveal.closing);
        self.leader = None;
        self.pane_motion.clear();
        self.tiled_drop_presentation = tiled_drag::Presentation::default();
        self.dim.clear();
        self.settling.clear();
        self.closed.clear();
        self.drag = None;
        self.tab_reorder.cancel();
        self.hovered_divider = None;
        self.ring.clear();
        self.armed_close = None;
        self.last_click = None;
        self.typed_by = None;
        self.empty_preedit = EmptyPreedit::Idle;
        self.revision = 0;
        self.stream_gen += 1;
        let (data_tx, data_rx) = mpsc::unbounded_channel();
        self.data_tx = data_tx;
        Self::pump_data(self.stream_gen, data_rx, cx);
        let installed = self.apply_view(view);
        self.take_outcomes();
        self.remember_shown();
        (onboarding_done, installed)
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
