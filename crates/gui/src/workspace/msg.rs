//! The results that runtime tasks send back to the window's UI thread.

use std::time::Instant;

use rex_core::{
    session::{self, SessionEntry},
    view::refresh,
};
use serde_json::Value;
use tokio::sync::{oneshot, watch};

use super::{
    Attachment, CloseTicket, ExactSwitch, PresenterToken, SurfaceTarget, SwitchHandoff, TerminalSample, UndoOutcome,
    attach_failure, dropped_events, float_tab, image_paste, mouse_reports, navigation,
    pane_focus::CancelledPresenterFocus, presenter_layout, presenter_window, presenters, shell_creation,
    terminal_streams::FollowerHandle, tiled_drag, transfer_tab,
};
use crate::{
    activity::StatusSample,
    attachments::{ShownCheck, ShownLease},
    drag_resize::DragUpdate,
};

/// Results of work done on the network runtime.
pub enum Msg {
    ClosePolicyPrompt(Vec<crate::closing::UndoableClose>),
    ReconcilePresenters(Vec<presenters::Token>),
    SubmitPresenterSplit(shell_creation::PresenterSplit),
    PresenterLayout(presenter_layout::Ready),
    SubmitSurface(presenter_window::surface_target::SurfaceSubmission),
    PresenterFocusCancelled(CancelledPresenterFocus),
    /// A reply, view or paint that can settle a directional key hold.
    DirectionalHold,
    /// A relative move's reply revision, which raises its surface's revision floor.
    DirectionalReply(super::directional_hold::FloorReply),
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
    PaneHosts(super::pane_hosts::ReadBack),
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
        control_id: u64,
        connection: u64,
        navigation: u64,
        outcome: UndoOutcome,
        keys_discarded: bool,
        settled: watch::Sender<()>,
    },
    /// The server-side last-tab checks passed; treat handover as a local close.
    SessionEnding {
        connection: u64,
        session: String,
        after_move: bool,
        handover: Option<crate::closing::MoveHandover>,
    },
    /// A session this window set out to close stays, or may: the close
    /// failed or went unanswered, or the session was the host's only one or
    /// had a tab again.
    SessionKept {
        connection: u64,
        session: String,
        outcome_unknown: bool,
    },
    /// A confirmed tab move left this session with no tabs at `revision`.
    MoveEmptied {
        stamp: transfer_tab::Stamp,
        session: String,
        revision: u64,
        /// Taken at confirmation, so a later choice can't widen it.
        permit: crate::closing::ImplicitEnd,
        handover: Option<crate::closing::MoveHandover>,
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
