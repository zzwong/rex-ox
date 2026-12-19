//! The attach client: shows one Rex session in the host terminal and sends
//! typing back to it.

use std::{
    collections::{HashMap, HashSet},
    io::{Write, stdout},
    mem::Discriminant,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use crossterm::{
    cursor::SetCursorStyle,
    event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    style::Color,
};
use serde_json::{Value, json};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{mpsc, watch},
    task::JoinSet,
};
use unicode_width::UnicodeWidthStr as _;

use rex_core::{
    control::{self, Control},
    copy_mode::Outcome,
    input::{KEY_NOT_SENT, KEY_UNCONFIRMED, KeyHold, TerminalInput},
    pane::{Pane, PanePoint, Wheel},
    program_resume::{Inspection, Record, Refusal, Source, State},
    prompt::Answer,
    session::{
        self, LaunchTarget, attach_on_connection, checked_list_sessions_on_connection,
        create::{CreateAction, CreateSession, NewWindow, ShellCreate, is_create_unconfirmed},
        create_session_on_connection, list_sessions, pick_launch_target, pick_session_on_connection,
    },
    stream::{self, DataMsg, QueuedData},
    view::{SessionView, refresh},
};

use crate::{
    activity::{self, Activity},
    activity_picker::{Choice, Picker as ActivityPicker},
    command_menu::Menu,
    commands::{Bindings, Command},
    copy_mode::{self, CopySession},
    draw::draw_window,
    frame::{self, Cell, CursorState, Frame},
    host::{self, HostTerminal, Termination},
    host_picker::{Destination, HostPicker, RetiredControls, Step},
    input::{self, Input, InputTarget, KeyInfo, Received},
    keys,
    layout::{Border, Placement, Rect, place_window},
    server_info,
    status_line::{StatusTabs, Tab, columns},
    text_edit, ui,
};

mod attach_attempts;
mod attachment;
mod clipboard;
mod closing;
mod display_fence;
mod display_text;
mod dropped_events;
mod floats;
mod forwarding;
mod navigation;
mod open_offer;
mod pane_availability;
mod pane_resize;
mod pane_split;
mod pane_surface;
mod pending_create;
mod pointer;
mod rearrange;
mod script_questions;
mod session_picker;
mod terminals;
mod transfer;

use attach_attempts::{AttachAttempts, Checked, CleanupRequest, DetachState, Detached, LeftShown};
use attachment::{AcceptedAttachment, Recovery};
use display_fence::DisplayFence;
use open_offer::Offer;
use pending_create::{COMMANDS_NOT_RUN, ShellCreates, ShellKind};
use script_questions::ScriptQuestions;
use session_picker::Picker as SessionPicker;
use terminals::Terminals;

/// The host's colors are asked for at most this often on focus.
const THEME_RECHECK: Duration = Duration::from_secs(1);
/// How long a color query waits for its answer.
const THEME_ANSWER: Duration = Duration::from_secs(5);

const BARE_HTTP_NOTICE: &str = "Connected over plain HTTP on port 7297. Rex does not encrypt this connection.";

fn bare_http_notice(fallback: Option<rex_core::server::BareHostFallback>) -> Option<String> {
    matches!(fallback, Some(rex_core::server::BareHostFallback::Http { .. })).then(|| BARE_HTTP_NOTICE.to_owned())
}
const CONNECTION_CHANGED: &str = "Connection changed; check the session and try again";
const SESSION_NOT_REOPENED: &str = "Could not reopen the session.";
const KEY_SESSION_NOT_REOPENED: &str = "Key not sent. Session unavailable.";
const KEY_INPUT_RESTORED: &str = "Key not sent. You can type again.";
const PASTE_NOT_SENT: &str = "Paste not sent. The connection changed. Paste again.";
const KEY_UNCONFIRMED_SHORT: &str = "Key outcome uncertain. Check the pane.";
const SESSION_NOT_OPENED: &str = "Could not open the session. Check the session list.";
const TARGET_NOT_OPENED: &str = "Could not confirm the target. Reopen the picker to check.";
const ACTIVITY_NOT_OPENED: &str = "Could not confirm the activity pane. Reopen Activity to check.";
const SESSION_CREATED_NOT_OPENED: &str = "Session created, but it couldn't be opened. Check the session list.";
const DETACH_UNRESOLVED: &str = "Previous detach unconfirmed. Reopen rex-tui to switch now.";
const ATTACHMENT_UNCONFIRMED: &str = "An extra session may still be attached.";

/// Results of work done off the main task.
enum AppMsg {
    CloseFinished {
        connection: u64,
        action: closing::Action,
        reply: Result<Value>,
    },
    FloatDone(floats::Reply),
    Navigation(navigation::Reply),
    Rearranged(rearrange::Completion),
    Resume {
        id: u64,
        records: Option<Vec<Record>>,
    },
    View {
        connection: u64,
        session_id: String,
        view: Option<Value>,
    },
    Refreshed {
        connection: u64,
        session_id: String,
        reply: refresh::Reply,
    },
    Repaired(dropped_events::Repaired),
    ClosedStreamView {
        connection: u64,
        block: String,
        stream: u64,
        view: Value,
    },
    PaneResized {
        connection: u64,
        epoch: u64,
        result: Result<Value>,
    },
    SplitDone(pane_split::Reply),
    ShellCreated(pending_create::Reply),
    ProgramStatus {
        connection: u64,
        block: String,
        read: u64,
        sample: Option<(Value, u64)>,
    },
    PointerFocus(pointer::FocusReply),
    FocusFailed {
        connection: u64,
        session_id: String,
        request: u64,
    },
    PointerPasteFinished(u64),
    MouseMode(pointer::ModeReply),
    OpenStaged {
        id: u64,
        result: Result<rex_core::open_request::file::StagedFile>,
    },
    OpenForwardPrepared {
        id: u64,
        result: Result<rex_core::tunnel::PreparedForward>,
    },
    OpenAccepted {
        id: u64,
        accepted: bool,
    },
    Ports(forwarding::Reply),
    SessionCreated {
        connection: u64,
        seq: u64,
        session_id: String,
    },
    /// The result of opening an existing or newly created session.
    SessionOpened {
        connection: u64,
        seq: u64,
        session_id: String,
        created: bool,
        view: Result<Value>,
    },
    SwitchFailed {
        seq: u64,
        status: String,
        report_if_stale: bool,
    },
    SwitchAfterDetachCheck {
        connection: u64,
        seq: u64,
        session_id: String,
        attached: Option<bool>,
        choice: Option<OpenTarget>,
    },
    AttachmentChecked {
        connection: u64,
        seq: u64,
        session_id: String,
        attached: Option<bool>,
    },
    AttachmentDetached {
        connection: u64,
        seq: u64,
        session_id: String,
        result: Result<Value>,
    },
    ScriptQuestionReplyFailed(u64),
    ServerVersion {
        connection: u64,
        reply: server_info::Reply,
    },
    Status(String),
}

enum Overlay {
    CloseSession(closing::ConfirmSession),
    ConfirmPaste(pointer::ConfirmPaste),
    Float(floats::Adjust),
    Commands { menu: Menu, context: CommandContext },
    PanePicker(rearrange::Picker),
    Prompt { kind: PromptKind, text: String },
    Sessions(Box<SessionPicker>),
    Activity(ActivityPicker),
    TargetOpening { seq: u64, kind: OpeningKind },
    Ports(forwarding::Picker),
    Resume(ResumeView),
    Transfer(transfer::Panel),
    Open,
}

enum OpenTarget {
    Activity(Choice),
    Search { choice: session_picker::Choice, picker: u64 },
}

#[derive(Clone, Copy)]
enum OpeningKind {
    Activity,
    Search(u64),
}

impl OpeningKind {
    fn failure(self) -> &'static str {
        match self {
            Self::Activity => ACTIVITY_NOT_OPENED,
            Self::Search(_) => TARGET_NOT_OPENED,
        }
    }
}

struct ResumeView {
    id: u64,
    connection: u64,
    session: String,
    block: String,
    inspection: Option<Inspection>,
    lines: Vec<String>,
    scroll: usize,
}

enum PromptKind {
    Rename { connection: u64, workspace: u64, session: String, window: Option<String> },
    NewSession { picker: u64, connection: u64 },
}

#[derive(Clone, Copy)]
struct CommandContext {
    connection: Option<u64>,
    layout_epoch: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalKeyTarget {
    ScriptQuestion(u64),
    SessionPicker(u64),
    NewSessionPrompt(u64),
    PanePicker(u64),
    Ports(u64),
    HostPicker,
    Overlay(Discriminant<Overlay>),
    CopyMode,
    Scrollback,
}

enum KeyPress {
    Local(LocalKeyTarget),
    Terminal { hold: KeyHold, block: String, name: String, unshifted: u32 },
}

impl PromptKind {
    fn rename(app: &App, connection: u64, window: Option<String>) -> Self {
        Self::Rename {
            connection,
            workspace: app.display.workspace(),
            session: app.attachment.session().to_owned(),
            window,
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Rename { window: Some(_), .. } => "name window",
            Self::Rename { window: None, .. } => "name session",
            PromptKind::NewSession { .. } => "new session",
        }
    }
}

enum Drag {
    /// Moving a split border. `sent` is the last position sent, so motion
    /// within one cell sends nothing.
    Border { border: Border, sent: Option<u16> },
    /// Selecting text in `block`. `at` is where the pointer last was, which
    /// the autoscroll timer keeps extending the selection to.
    Select { block: String, at: PanePoint },
}

struct PendingFocus {
    request: u64,
    connection: u64,
    session: String,
    block: String,
}

struct App {
    launch_server: String,
    host_name: Option<String>,
    host_picker: Option<HostPicker>,
    repairs: dropped_events::Repairs,
    retired: RetiredControls,
    tasks: JoinSet<()>,
    attachment: AcceptedAttachment,
    input: TerminalInput,
    display: DisplayFence,
    resize_pending: Option<u64>,
    split_pending: Option<pane_split::Pending>,
    shell_creates: ShellCreates,
    rearrangement_serial: u64,
    rearrangement: Option<(u64, tokio::task::AbortHandle)>,
    attach_attempts: AttachAttempts,
    closing: closing::Closing,
    navigation: navigation::Navigation,
    terminals: Terminals,
    pane_availability: rex_core::availability::Reported,
    pending_focus: Option<PendingFocus>,
    focus_requests: u64,
    pane_sizing: session::PaneSizing,
    /// The host terminal's colors, which programs in the session's
    /// terminals see as theirs while this client owns them.
    theme: Option<Value>,
    startup_background_until: Option<Instant>,
    /// Color replies so far to a refresh that's still out.
    theme_replies: Option<Vec<String>>,
    /// The host reported a theme change while a query was out, whose
    /// replies may describe the theme before it.
    theme_again: bool,
    theme_checked: Instant,
    paste_refused_until: Option<Instant>,
    data_tx: mpsc::Sender<QueuedData>,
    msg_tx: mpsc::UnboundedSender<AppMsg>,
    /// Where the last frame put each pane and border, for mouse hit tests.
    placement: Placement,
    painted_tabs: StatusTabs,
    drag: Option<Drag>,
    pointer: pointer::Pointer,
    /// The pane holding a selection. The selection itself lives in the
    /// pane's terminal, which keeps it on the same text as output arrives.
    selection: Option<String>,
    overlay: Option<Overlay>,
    float_pending: bool,
    open_offer: Option<Offer>,
    open_preparation: Option<open_offer::OpenWork>,
    open_offer_id: u64,
    open_reply: Option<open_offer::OpenReply>,
    open_tunnel: Option<open_offer::OpenTunnel>,
    resume_id: u64,
    forwarding: forwarding::Forwarding,
    picker_request: u64,
    script_questions: ScriptQuestions,
    clipboard: clipboard::Clipboard,
    transfer: transfer::Transfer,
    /// Windows, other than the active one, where a program rang the bell.
    bells: HashSet<String>,
    notify_throttle: host::NotifyThrottle,
    activity: Activity,
    host_key_events: bool,
    held_keys: HashMap<u32, KeyPress>,
    bindings: Bindings,
    prefix: Option<CommandContext>,
    copy_leader: bool,
    copy_mode: Option<CopySession>,
    server_version: Option<(u64, server_info::Version)>,
    status: Option<String>,
    /// The clock that click times are measured on, for double clicks.
    clock: Instant,
    size: (u16, u16),
    prev: Option<Frame>,
    dirty: bool,
}

pub enum Launch<'a> {
    Default(Option<&'a str>),
    Attach(&'a str),
    Create(&'a str),
}

/// The pane that sent a `desktop_notification` block event, and the text to
/// show. The pane keys the notification limit, and an event without one
/// shares the empty key's limit.
fn desktop_notification(ev: &Value) -> (&str, &str, &str) {
    let fields = &ev["payload"];
    (
        ev["block_id"].as_str().unwrap_or_default(),
        fields["title"].as_str().unwrap_or_default(),
        fields["body"].as_str().unwrap_or_default(),
    )
}

async fn launch_session(ctl: &Control, connection: u64, launch: Launch<'_>) -> Result<(String, &'static str)> {
    match launch {
        Launch::Default(target) => Ok((pick_session_on_connection(ctl, connection, target).await?, SESSION_NOT_OPENED)),
        Launch::Attach(target) => {
            let sessions =
                checked_list_sessions_on_connection(ctl, connection).await.context("Could not list sessions")?;
            match pick_launch_target(&sessions, target) {
                LaunchTarget::Session(id) => Ok((id.to_owned(), SESSION_NOT_OPENED)),
                LaunchTarget::Missing => anyhow::bail!("no session matches {target:?}"),
                LaunchTarget::Ambiguous => anyhow::bail!("multiple sessions match {target:?}. Use a full session ID."),
            }
        }
        Launch::Create(label) => {
            Ok((create_session_on_connection(ctl, connection, Some(label)).await?, SESSION_CREATED_NOT_OPENED))
        }
    }
}

pub async fn run(server: String, launch: Launch<'_>) -> Result<()> {
    let bindings = Bindings::load()?;
    let (ctl, mut events) = Control::connect_as(&server, "rex-tui").await.context("connecting to the Rex server")?;
    let connection = ctl.connection();
    let (session_id, open_error) = launch_session(&ctl, connection, launch).await?;
    let view = attach_on_connection(&ctl, connection, &session_id).await.context(open_error)?;
    anyhow::ensure!(view.is_object(), "{open_error}");

    let terminal = HostTerminal::new().context(open_error)?;
    let mut termination = Termination::listen()?;
    let size = crossterm::terminal::size().context(open_error)?;
    let (mut app, mut inbox) = workspace(server, ctl, session_id, (connection, view), size);
    app.bindings = bindings;
    let outcome = tokio::select! {
        biased;
        number = termination.recv() => Err(number),
        result = drive(&mut app, &mut inbox, &mut events, &terminal, open_error) => Ok(result),
    };
    let restored = terminal.restore();
    drop(terminal);
    let transfer_at_exit = tokio::select! {
        biased;
        number = termination.recv() => Termination::exit(number),
        report = async {
            // A slow transfer close must not delay replies to pending Rex requests.
            let mut transfer = std::mem::take(&mut app.transfer);
            let (report, ()) = tokio::join!(transfer.shutdown(), async {
                app.cancel_open();
                app.cancel_script_question_before_close().await;
                app.terminals.stop_streams();
                app.close_forwards().await;
            });
            let retired = app.retired.clone();
            drop(app);
            retired.wait().await;
            rex_core::ssh::close_others(&[]).await;
            report
        } => report,
    };
    if let Some(report) = transfer_at_exit {
        println!("{}", report.text());
    }
    let outcome = outcome.unwrap_or_else(|number| Termination::exit(number));
    let reason = outcome?;
    restored?;
    println!("[detached: {reason}]");
    Ok(())
}

async fn drive(
    app: &mut App,
    inbox: &mut Inbox,
    events: &mut mpsc::UnboundedReceiver<control::Event>,
    terminal: &HostTerminal,
    open_error: &'static str,
) -> Result<String> {
    let mut winch = signal(SignalKind::window_change())?;
    let mut suspend = signal(SignalKind::from_raw(libc::SIGTSTP))?;
    let mut continued = signal(SignalKind::from_raw(libc::SIGCONT))?;
    let host = terminal.activate().context(open_error)?;
    let mut synchronized = host.synchronized;
    let rich_output = host.rich_output;
    app.theme = host.theme;
    app.startup_background_until = host.background_pending_until;
    app.host_key_events = host.key_events;
    app.send_theme();
    app.sync_activity(app.attachment.generation(), false);
    let mut input = app.start_input(terminal, host.typeahead, rich_output, synchronized)?;
    let initial_session = app.attachment.session().to_owned();
    let initial_connection = app.attachment.generation();
    let initial_focus = app.focused_block();
    let mut first_snapshot = true;
    let mut tick = tokio::time::interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Rows per second a selection scrolls when dragged past a pane's edge.
    let mut autoscroll = tokio::time::interval(Duration::from_millis(50));
    autoscroll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    'run: loop {
        if app.attachment.session() != initial_session
            || app.attachment.generation() != initial_connection
            || app.focused_block() != initial_focus
            || app.overlay.is_some()
            || app.host_picker.is_some()
        {
            first_snapshot = false;
        }
        tokio::select! {
            ev = input.recv() => {
                let Some(ev) = ev else { break Ok("host terminal input closed".into()) };
                // A focus announcement and host input can wake different select
                // arms. Check changes already delivered to this client first.
                if (matches!(ev.input, Input::Key(..) | Input::Event(Event::Paste(_)))
                    || matches!(ev.target, InputTarget::ScriptQuestion(_) | InputTarget::Ports { .. } | InputTarget::OpenReview { .. }))
                    && let Some(reason) = app.drain_control(events)
                {
                    break Ok(reason);
                }
                let before = app.pending_host().map(str::to_owned);
                if let Some(reason) = app.on_input(ev) { break Ok(reason) }
                if before.as_deref().is_some_and(|address| Some(address) != app.pending_host()) {
                    app.close_unused_ssh().await;
                }
            }
            reply = HostPicker::next(&mut app.host_picker) => {
                if let Some(mut destination) = app.host_picker.as_mut().unwrap().complete(reply) {
                    let early_events = std::mem::take(&mut destination.early_events);
                    app.cancel_script_question_before_close().await;
                    app.close_forwards().await;
                    let (next, next_inbox, next_events) = app.switch_host(destination);
                    *app = next;
                    *inbox = next_inbox;
                    *events = next_events;
                    for event in early_events {
                        if let Some(reason) = app.on_control(event) { break 'run Ok(reason) }
                    }
                    app.send_theme();
                    app.render(rich_output, synchronized)?;
                }
                app.dirty = true;
                app.close_unused_ssh().await;
            }
            _ = winch.recv() => {
                if let Ok((w, h)) = crossterm::terminal::size() {
                    app.on_resize(w, h);
                }
            }
            _ = suspend.recv() => {
                drop(input);
                app.clipboard.clear_view();
                let host = terminal.suspend(&mut continued).await?;
                synchronized = host.synchronized;
                app.host_key_events = host.key_events;
                if !host.key_events {
                    app.held_keys.clear();
                }
                if let Some(reason) = app.drain_control(events) {
                    break Ok(reason);
                }
                let connection = app.attachment.generation();
                if app.attachment.accepted_on(connection) && app.accepts(connection) {
                    // Input after resume must use the current pane, even if the
                    // server's view changes took effect while we were stopped.
                    let view = read_view(app.attachment.control(), connection, app.attachment.session()).await;
                    if let Some(reason) = app.drain_control(events) {
                        break Ok(reason);
                    }
                    if app.accepts(connection) {
                        let view = session::unwrap_view(view.context("refreshing the Rex session after resume")?);
                        anyhow::ensure!(
                            view.is_object() && SessionView::of(&view).supersedes(app.attachment.session(), app.attachment.revision()),
                            "Could not refresh the Rex session after resume."
                        );
                        app.on_view(connection, view);
                    }
                }
                app.theme_replies = None;
                app.theme_again = false;
                app.startup_background_until = host.background_pending_until;
                app.update_theme(host.theme);
                let (w, h) = crossterm::terminal::size()?;
                app.on_resize(w, h);
                input = app.start_input(terminal, host.typeahead, rich_output, synchronized)?;
            }
            event = events.recv() => {
                let Some(event) = event else { break Ok("the Rex server closed the connection".into()) };
                if let Some(reason) = app.on_control(event) { break Ok(reason) }
            }
            Some(msg) = inbox.data.recv() => {
                app.on_data(msg);
                if first_snapshot {
                    for _ in 0..inbox.data.len() {
                        if let Ok(data) = inbox.data.try_recv() { app.on_data(data); }
                    }
                    if let Some(reason) = app.drain_control(events) { break Ok(reason) }
                    if app.attachment.session() != initial_session || app.attachment.generation() != initial_connection
                        || app.focused_block() != initial_focus
                        || app.overlay.is_some() || app.host_picker.is_some()
                    {
                        first_snapshot = false;
                    } else if app.first_snapshot_ready() {
                        first_snapshot = false;
                        app.render(rich_output, synchronized)?;
                    }
                }
            },
            result = app.forwarding.next() => {
                let ended = app.drain_control(events);
                if ended.is_some() {
                    app.overlay = None;
                }
                app.forward_started(result);
                if let Some(reason) = ended { break Ok(reason) }
            }
            result = open_offer::OpenTunnel::next(&mut app.open_tunnel) => {
                let ended = app.drain_control(events);
                if ended.is_some() {
                    app.cancel_open_for_context_change();
                }
                app.open_tunnel_started(result);
                if let Some(reason) = ended { break Ok(reason) }
            }
            Some(msg) = inbox.messages.recv() => {
                // A snapshot may invalidate the stream a queued reply refers to.
                if matches!(msg, AppMsg::PointerFocus(_) | AppMsg::MouseMode(_)) {
                    for _ in 0..inbox.data.len() {
                        if let Ok(data) = inbox.data.try_recv() {
                            app.on_data(data);
                        }
                    }
                }
                if let Some(reason) = app.deliver_msg(msg, events) { break Ok(reason) }
            }
            (copy, reply) = app.clipboard.next() => {
                if let Some(reason) = app.drain_control(events) { break Ok(reason) }
                if let Some(text) = app.on_clipboard_chunk(copy, reply) {
                    app.copy(&text);
                }
            }
            _ = autoscroll.tick() => app.autoscroll(),
            _ = tick.tick() => {
                app.check_resume();
                app.dirty |= app.display.refresh_notice_due();
                app.expire_script_question();
                app.check_open_offer();
                if app.paste_refused_until.is_some_and(|until| Instant::now() >= until) {
                    app.paste_refused_until = None;
                    app.dirty = true;
                }
                while app.tasks.try_join_next().is_some() {}
                app.forwarding.reap_cleanup();
                if let Some(Overlay::Activity(picker)) = &mut app.overlay {
                    app.dirty |= picker.changed();
                }
                app.poll_session_picker();
                app.poll_transfer().await;
                if first_snapshot && app.first_snapshot_ready() {
                    first_snapshot = false;
                }
                app.expire_shell_create(Instant::now());
                if app.dirty && let Err(error) = app.render(rich_output, synchronized) {
                    break Err(error);
                }
                if let Some(reason) = app.replay_shell_commands() { break Ok(reason) }
            }
        }
    }
}

struct Inbox {
    data: mpsc::Receiver<QueuedData>,
    messages: mpsc::UnboundedReceiver<AppMsg>,
}

fn workspace(server: String, ctl: Control, session_id: String, view: (u64, Value), size: (u16, u16)) -> (App, Inbox) {
    let (data_tx, data) = stream::bounded_channel();
    let (msg_tx, messages) = mpsc::unbounded_channel();
    let mut app = App::new(server, ctl, session_id, view, size, data_tx, msg_tx);
    app.script_questions = ScriptQuestions::load(app.attachment.endpoint());
    (app, Inbox { data, messages })
}

fn terminal_start<'a>(
    attachment: &'a AcceptedAttachment,
    data_tx: &'a mpsc::Sender<QueuedData>,
    block: &'a str,
) -> impl FnOnce(u64) -> watch::Sender<()> + 'a {
    move |generation| {
        stream::spawn_bounded(
            attachment.control().clone(),
            attachment.endpoint().to_owned(),
            attachment.session().to_owned(),
            block.to_owned(),
            generation,
            data_tx.clone(),
        )
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.cancel_open();
        self.retire_active_forwards();
        self.clean_retired_forwards();
        self.tasks.abort_all();
        self.input.close();
        self.terminals.stop_streams();
        self.retired.close(self.attachment.control().clone());
    }
}

fn connection_status(ctl: &Control, connection: u64, failed: &'static str) -> String {
    if ctl.connection() != connection || !ctl.is_up() { CONNECTION_CHANGED } else { failed }.into()
}

fn create_failure(ctl: &Control, connection: u64, failed: &'static str, error: &anyhow::Error) -> String {
    match control::creation_refusal(error) {
        Some((code, reason)) => format!("{code}: {}", reason.replace(char::is_control, " ")),
        None => connection_status(ctl, connection, failed),
    }
}

async fn read_view(ctl: &Control, connection: u64, session_id: &str) -> Result<Value> {
    ctl.call_on_connection(connection, "session.view", json!({"session_id": session_id})).await
}

async fn focus_activity_pane(ctl: &Control, connection: u64, choice: Choice, attach: bool) -> Result<Value> {
    let target = choice.target.clone();
    let fresh = choice.resolve().await.map_err(|_| anyhow::anyhow!("activity pane unavailable"))?;
    let view = if attach { attach_on_connection(ctl, connection, &target.session).await? } else { fresh };
    let confirmed = async {
        anyhow::ensure!(
            session::select_attached_pane(ctl, connection, &target.session, &target.block, &view).await?,
            "activity pane closed"
        );
        session::confirmed_pane_view(ctl, connection, &target.session, &target.block)
            .await?
            .context("activity pane was not focused")
    };
    // A focus failure can leave an attachment to reconcile, but only an
    // unanswered attach can still join after the inventory is read.
    confirmed.await.map_err(|_| anyhow::anyhow!("activity focus unconfirmed"))
}

async fn client_has_session(ctl: &Control, connection: u64, session_id: &str) -> Option<bool> {
    let client_id = ctl.client_on_connection(connection)?;
    let list = ctl.call_on_connection(connection, "client.list", json!({})).await.ok()?;
    let client = list["clients"].as_array()?.iter().find(|client| client["client_id"] == client_id)?;
    match client.get("session_ids") {
        // Rex omits the field for a client that isn't attached anywhere.
        None => Some(false),
        Some(ids) => {
            let mut found = false;
            for id in ids.as_array()? {
                found |= id.as_str()? == session_id;
            }
            Some(found)
        }
    }
}

async fn check_attachment(ctl: &Control, connection: u64, session_id: &str) -> Option<bool> {
    if let Some(attached) = client_has_session(ctl, connection, session_id).await {
        return Some(attached);
    }
    // An unanswered inventory read says nothing about the attachment. Retry
    // just the read, on the same connection, and don't keep polling forever.
    tokio::time::sleep(Duration::from_millis(250)).await;
    client_has_session(ctl, connection, session_id).await
}

fn draw_status_message(f: &mut Frame, y: u16, tabs_end: u16, text: &str, fg: Color, bg: Color) {
    let x = usize::from(f.cols).saturating_sub(columns(text));
    if x > usize::from(tabs_end) {
        f.put_clipped(x as u16, y, f.cols - x as u16, text, &Cell { fg, bg, ..Cell::default() });
    }
}

impl App {
    fn first_snapshot_ready(&self) -> bool {
        let Some(block) = self.focused_block() else { return false };
        self.display.displayed() == Some(self.attachment.generation())
            && !self.attachment.shown_has_newer_announcement()
            && !self.navigation.pending()
            && self.overlay.is_none()
            && self.host_picker.is_none()
            && self.placement.panes().any(|(id, _)| id == &block)
            && self.terminals.pane(&block).is_some_and(Pane::ready)
            && self.placement.panes().all(|(id, _)| {
                self.terminals
                    .pane(id)
                    .and_then(Pane::terminal)
                    .is_none_or(|term| !term.mode(ghostty_vt::terminal::Mode::SYNC_OUTPUT).unwrap_or(true))
            })
    }

    fn start_input(
        &mut self,
        terminal: &HostTerminal,
        typeahead: input::StartupInput,
        rich_output: bool,
        synchronized: bool,
    ) -> Result<input::Reader> {
        self.display.prepare_reader(terminal.input()?, typeahead, self.current_input_view())?;
        self.render(rich_output, synchronized)?;
        Ok(self.display.spawn_reader()?)
    }

    fn new(
        server: String,
        ctl: Control,
        session_id: String,
        (connection, view): (u64, Value),
        size: (u16, u16),
        data_tx: mpsc::Sender<QueuedData>,
        msg_tx: mpsc::UnboundedSender<AppMsg>,
    ) -> Self {
        let dropped = msg_tx.clone();
        let input = TerminalInput::new(ctl.clone(), tokio::runtime::Handle::current(), move |why| {
            let _ = dropped.send(AppMsg::Status(why));
        });
        let attachment = AcceptedAttachment::from_attached(server, ctl, session_id, (connection, view));
        let status = bare_http_notice(attachment.control().resolved_fallback());
        let client = attachment.control().client_on_connection(connection);
        let mut pane_sizing = session::PaneSizing::default();
        pane_sizing.observe_view(client.as_deref(), attachment.view());
        let mut app = Self {
            launch_server: attachment.endpoint().to_owned(),
            host_name: None,
            host_picker: None,
            repairs: Default::default(),
            retired: RetiredControls::default(),
            tasks: JoinSet::new(),
            attachment,
            input,
            display: DisplayFence::default(),
            resize_pending: None,
            split_pending: None,
            shell_creates: ShellCreates::default(),
            rearrangement_serial: 0,
            rearrangement: None,
            attach_attempts: AttachAttempts::default(),
            closing: closing::Closing::default(),
            navigation: navigation::Navigation::default(),
            terminals: Terminals::default(),
            pane_availability: Default::default(),
            pending_focus: None,
            focus_requests: 0,
            pane_sizing,
            theme: None,
            startup_background_until: None,
            theme_replies: None,
            paste_refused_until: None,
            theme_again: false,
            theme_checked: Instant::now(),
            data_tx,
            msg_tx,
            placement: Placement::default(),
            painted_tabs: StatusTabs::default(),
            drag: None,
            pointer: pointer::Pointer::default(),
            selection: None,
            overlay: None,
            float_pending: false,
            open_offer: None,
            open_preparation: None,
            open_offer_id: 0,
            open_reply: None,
            open_tunnel: None,
            resume_id: 0,
            forwarding: forwarding::Forwarding::default(),
            picker_request: 0,
            script_questions: ScriptQuestions::default(),
            clipboard: clipboard::Clipboard::default(),
            transfer: transfer::Transfer::default(),
            bells: HashSet::new(),
            notify_throttle: host::NotifyThrottle::default(),
            activity: Activity::default(),
            host_key_events: false,
            held_keys: HashMap::new(),
            bindings: Bindings::default(),
            prefix: None,
            copy_leader: false,
            copy_mode: None,
            server_version: None,
            status,
            clock: Instant::now(),
            size,
            prev: None,
            dirty: true,
        };
        // A pane can be unavailable from the first view on.
        app.settle_pane_availability(connection);
        app
    }

    fn ensure_server_version(&mut self) {
        let connection = self.attachment.generation();
        if !self.accepts(connection) {
            return;
        }
        if self.server_version.as_ref().is_some_and(|(cached, _)| *cached == connection) {
            return;
        }
        self.server_version = Some((connection, server_info::Version::Loading));
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        self.tasks.spawn(async move {
            let reply = ctl
                .call_on_connection(connection, "server.version", json!({}))
                .await
                .map(|reply| session::ServerVersion::parse(&reply))
                .map_err(|_| ());
            let _ = tx.send(AppMsg::ServerVersion { connection, reply });
        });
    }

    fn server_info_line(&self) -> String {
        let connection = self
            .attachment
            .live_view_connection()
            .filter(|&c| self.accepts(c))
            .or_else(|| self.accepts(self.attachment.generation()).then_some(self.attachment.generation()));
        let revision = connection.and_then(|_| self.attachment.control().connection_info()).map(|info| info.revision);
        let version = match &self.server_version {
            Some((_, version)) => version.clone(),
            None => server_info::Version::Loading,
        };
        server_info::line(&version, revision)
    }

    fn pending_host(&self) -> Option<&str> {
        self.host_picker.as_ref().and_then(HostPicker::pending_address)
    }

    async fn close_unused_ssh(&self) {
        self.retired.wait().await;
        let keep = std::iter::once(self.attachment.endpoint())
            .chain(self.pending_host())
            .map(|address| address.trim().to_owned())
            .collect::<Vec<_>>();
        rex_core::ssh::close_others(&keep).await;
    }

    fn open_hosts(&mut self) {
        if self.transfer.running() {
            self.transfer_details();
            return;
        }
        self.cancel_open_for_context_change();
        self.overlay = None;
        self.host_picker =
            Some(HostPicker::open(&self.launch_server, self.attachment.endpoint(), self.retired.clone()));
        self.modal_opened();
    }

    fn switch_host(&mut self, destination: Destination) -> (Self, Inbox, mpsc::UnboundedReceiver<control::Event>) {
        let Destination { host, candidate, session_id, view, .. } = destination;
        let (ctl, events, connection) = candidate.take();
        // Separate channels keep queued pane bytes and task replies from
        // following a session into a different server with the same IDs.
        let (mut next, inbox) = workspace(host.address, ctl, session_id, (connection, view), self.size);
        next.launch_server = self.launch_server.clone();
        next.retired = self.retired.clone();
        next.transfer.cleanups = std::mem::take(&mut self.transfer.cleanups);
        next.host_name = Some(host.name);
        next.display = self.display.for_replacement_host();
        next.bindings.clone_from(&self.bindings);
        next.theme.clone_from(&self.theme);
        next.startup_background_until = self.startup_background_until;
        next.host_key_events = self.host_key_events;
        next.sync_activity(connection, false);
        (next, inbox, events)
    }

    fn active_window(&self) -> Option<&Value> {
        session::active_window(self.attachment.raw_view())
    }

    fn focused_block(&self) -> Option<String> {
        session::focused_block(self.attachment.raw_view())
    }

    fn pane_area(&self) -> Rect {
        // A one-row terminal has room for the layout or the status line, not both.
        let (w, h) = self.size;
        Rect { x: 0, y: 0, w, h: h - u16::from(h > 1) }
    }

    fn on_resize(&mut self, w: u16, h: u16) {
        if let Some(Overlay::Commands { menu, .. }) = &mut self.overlay {
            menu.invalidate();
        }
        if matches!(&self.overlay, Some(Overlay::Transfer(panel)) if panel.can_confirm()) {
            self.display.clear_pane_target();
        }
        if self.size != (w, h) {
            self.display.layout_changed();
            if let Some(Overlay::PanePicker(picker)) = &mut self.overlay {
                picker.invalidate(&mut self.rearrangement_serial);
            }
        }
        self.size = (w, h);
        if let Some(Overlay::Sessions(picker)) = &mut self.overlay {
            picker.unpaint();
        }
        let area = self.pane_area();
        if let Some(Overlay::Resume(view)) = &mut self.overlay
            && view.scroll != 0
            && let Some(limit) = view.scroll_limit(area)
        {
            view.scroll = view.scroll.min(limit);
        }
        self.prev = None;
        self.dirty = true;
    }

    fn on_input(&mut self, received: Received) -> Option<String> {
        // Focus and color reports describe the outer terminal, not the
        // workspace or modal that owned the keyboard when they arrived.
        match received.input {
            Input::Event(Event::FocusLost) => {
                self.cancel_ineligible_clipboard();
                return None;
            }
            Input::Event(Event::FocusGained) => {
                self.ask_theme(false);
                return None;
            }
            Input::Osc(body) => {
                if let Some(replies) = self.theme_replies.as_mut() {
                    if replies.len() < host::MAX_COLOR_REPLIES {
                        replies.push(body);
                    }
                } else {
                    self.accept_startup_background(&body);
                }
                return None;
            }
            Input::Attributes => {
                if let Some(replies) = self.theme_replies.take() {
                    let theme = host::theme_from(replies.iter().map(String::as_str));
                    // A completed refresh with a background supersedes startup.
                    if theme.as_ref().is_some_and(|theme| theme["background"] != "") {
                        self.startup_background_until = None;
                    }
                    self.update_theme(theme);
                    if std::mem::take(&mut self.theme_again) {
                        self.ask_theme(true);
                    }
                }
                return None;
            }
            Input::SchemeChanged => {
                self.ask_theme(true);
                return None;
            }
            _ => {}
        }
        let result = self.on_workspace_input(received);
        self.cancel_ineligible_clipboard();
        result
    }

    fn on_workspace_input(&mut self, received: Received) -> Option<String> {
        if received.workspace != self.display.reader_generation() {
            // A release still belongs to the original press. Never dispatch a
            // fresh command or a press from before the new pane was painted.
            if self.display.earlier_frame(received.workspace)
                && received.target.connection().is_none_or(|c| self.display.displayed() == Some(c))
            {
                match &received.input {
                    Input::Key(k, info) if k.kind == KeyEventKind::Release => {
                        if let Some(code) = self.kitty_code(info) {
                            self.route_key_event(code, k, info, received.target);
                        }
                    }
                    Input::Event(Event::Mouse(m)) => self.release_reported_button(*m),
                    Input::Key(..) | Input::Event(Event::Paste(_)) => self.note_refresh_refusal(),
                    _ => {}
                }
            }
            return None;
        }
        if matches!(received.input, Input::PasteTooLarge) {
            self.paste_refused_until = Some(Instant::now() + Duration::from_secs(3));
            self.dirty = true;
            return None;
        }
        if let Input::Event(Event::Mouse(m)) = &received.input {
            self.release_reported_button(*m);
        }
        self.expire_script_question();
        if let Input::Key(k, info) = &received.input
            && let Some(code) = self.kitty_code(info)
            && !self.route_key_event(code, k, info, received.target)
        {
            return None;
        }
        if let Some(stamp) = self.script_questions.open_stamp() {
            if received.target == InputTarget::ScriptQuestion(stamp) {
                match received.input {
                    Input::Key(k, info) if k.kind != KeyEventKind::Release => {
                        self.script_question_key(k, info.text.as_deref());
                    }
                    Input::Event(Event::Paste(text)) => self.script_question_paste(&text),
                    _ => {}
                }
            }
            return None;
        }
        let current = match received.target {
            InputTarget::PanePicker { id, .. }
                if matches!(received.input, Input::Key(..) | Input::Event(Event::Paste(_) | Event::Mouse(_))) =>
            {
                matches!(&self.overlay, Some(Overlay::PanePicker(picker)) if picker.id == id)
            }
            InputTarget::PanePicker { .. } => true,
            InputTarget::ConfirmPaste(id) => {
                matches!(&self.overlay, Some(Overlay::ConfirmPaste(confirm)) if confirm.id == id)
            }
            InputTarget::CloseSession(id) => {
                matches!(&self.overlay, Some(Overlay::CloseSession(confirm)) if confirm.id == id)
            }
            InputTarget::SessionPicker { id, .. } => match &self.overlay {
                Some(Overlay::Sessions(picker)) => picker.id == id,
                Some(Overlay::TargetOpening { kind: OpeningKind::Search(picker), .. }) => *picker == id,
                Some(Overlay::Prompt { kind: PromptKind::NewSession { picker, .. }, .. }) => *picker == id,
                _ => false,
            },
            InputTarget::NewSessionPrompt { picker, .. } => {
                matches!(&self.overlay, Some(Overlay::Prompt { kind: PromptKind::NewSession { picker: id, .. }, .. }) if *id == picker)
            }
            InputTarget::Ports { .. }
                if matches!(received.input, Input::Key(..) | Input::Event(Event::Paste(_) | Event::Mouse(_))) =>
            {
                matches!(&self.overlay, Some(Overlay::Ports(picker)) if picker.accepts_input(&received))
            }
            InputTarget::Ports { .. } => true,
            target => target.is_pane(),
        };
        if !current {
            return None;
        }
        let ev = match received.input {
            Input::Key(k, info) if k.kind != KeyEventKind::Release => {
                return self.on_key(k, &info, received.target);
            }
            Input::Key(..) => return None,
            Input::Event(ev) => ev,
            Input::PasteTooLarge | Input::Osc(_) | Input::Attributes | Input::SchemeChanged => unreachable!(),
        };
        match ev {
            Event::Paste(text) if self.host_picker.is_none() => {
                if let Some(copy) = &mut self.copy_mode {
                    if let Some(pane) = self.terminals.pane(&copy.mode.block) {
                        copy.paste(&text, pane);
                        self.dirty = true;
                    }
                } else if let Some(Overlay::Prompt { text: t, .. }) = self.overlay.as_mut() {
                    t.extend(text.chars().filter(|c| !c.is_control()));
                    self.dirty = true;
                } else if let Some(Overlay::Sessions(picker)) = self.overlay.as_mut() {
                    picker.paste(&text);
                    self.dirty = true;
                } else if let Some(Overlay::Activity(picker)) = self.overlay.as_mut() {
                    picker.paste(&text);
                    self.dirty = true;
                } else if let Some(Overlay::Commands { menu, .. }) = self.overlay.as_mut() {
                    menu.paste(&text);
                    self.dirty = true;
                } else if let Some(Overlay::PanePicker(picker)) = self.overlay.as_mut() {
                    if matches!(received.target, InputTarget::PanePicker { .. }) {
                        picker.paste(&text, &mut self.rearrangement_serial);
                        self.dirty = true;
                    }
                } else if let Some(Overlay::Transfer(panel)) = self.overlay.as_mut() {
                    panel.paste(&text);
                    self.dirty = true;
                } else if self.overlay.is_none() {
                    self.paste(text, received.target.connection());
                }
            }
            Event::Mouse(m) if self.host_picker.is_none() && self.overlay.is_none() && self.copy_mode.is_none() => {
                self.on_mouse(m)
            }
            _ => {}
        }
        None
    }

    fn kitty_code(&self, info: &KeyInfo) -> Option<u32> {
        info.kitty_code.filter(|_| self.host_key_events)
    }

    fn local_key_target(&mut self, target: InputTarget, k: &KeyEvent) -> Option<LocalKeyTarget> {
        if let Some(stamp) = self.script_questions.open_stamp() {
            return (target == InputTarget::ScriptQuestion(stamp)).then_some(LocalKeyTarget::ScriptQuestion(stamp));
        }
        if let Some(Overlay::Sessions(picker)) = &self.overlay {
            return matches!(target, InputTarget::SessionPicker { id, .. } if id == picker.id)
                .then_some(LocalKeyTarget::SessionPicker(picker.id));
        }
        if let Some(Overlay::PanePicker(picker)) = &self.overlay {
            return matches!(target, InputTarget::PanePicker { id, .. } if id == picker.id)
                .then_some(LocalKeyTarget::PanePicker(picker.id));
        }
        if let Some(Overlay::Ports(picker)) = &self.overlay
            && let InputTarget::Ports { picker: id, .. } = target
            && picker.input_target() == target
        {
            return Some(LocalKeyTarget::Ports(id));
        }
        if let Some(Overlay::Prompt { kind: PromptKind::NewSession { picker, connection }, .. }) = &self.overlay {
            return (target == (InputTarget::NewSessionPrompt { picker: *picker, connection: *connection }))
                .then_some(LocalKeyTarget::NewSessionPrompt(*picker));
        }
        if !target.is_pane() {
            return None;
        }
        if self.host_picker.is_some() {
            return Some(LocalKeyTarget::HostPicker);
        }
        if let Some(overlay) = &self.overlay {
            return Some(LocalKeyTarget::Overlay(std::mem::discriminant(overlay)));
        }
        self.check_copy_mode();
        if self.copy_mode.is_some() {
            return Some(LocalKeyTarget::CopyMode);
        }
        (self.prefix.is_none() && !self.copy_leader && self.scrollback_page(k).is_some())
            .then_some(LocalKeyTarget::Scrollback)
    }

    /// A held key stays on the press's route even if focus or a local mode changes.
    /// The return value allows presses and local repeats to continue through normal dispatch.
    fn route_key_event(&mut self, code: u32, k: &KeyEvent, info: &KeyInfo, target: InputTarget) -> bool {
        match k.kind {
            KeyEventKind::Press => {
                self.held_keys.remove(&code);
                if let Some(local) = self.local_key_target(target, k) {
                    self.held_keys.insert(code, KeyPress::Local(local));
                }
                true
            }
            KeyEventKind::Repeat => match self.held_keys.get(&code) {
                Some(KeyPress::Local(original)) => {
                    let original = *original;
                    Some(original) == self.local_key_target(target, k)
                }
                Some(KeyPress::Terminal { hold, name, unshifted, block }) => {
                    if self.display.awaiting_view_paint()
                        && (self.display.slow_refresh() || self.clipboard.painted_block.as_ref() != Some(block))
                    {
                        self.note_refresh_refusal();
                        return false;
                    }
                    if let Some(mut key) = keys::to_rex(k, info) {
                        key.key.clone_from(name);
                        key.unshifted = *unshifted;
                        hold.repeat(key.to_json(), &[]);
                    }
                    false
                }
                None => false,
            },
            KeyEventKind::Release => {
                if let Some(KeyPress::Terminal { hold, name, unshifted, .. }) = self.held_keys.remove(&code)
                    && let Some(mut key) = keys::to_rex(k, info)
                {
                    key.key = name;
                    key.unshifted = unshifted;
                    hold.release(key.to_json());
                }
                false
            }
        }
    }

    fn on_key(&mut self, k: KeyEvent, info: &KeyInfo, target: InputTarget) -> Option<String> {
        if self.status.take().is_some() {
            self.dirty = true;
        }
        if let Some(picker) = &mut self.host_picker {
            match picker.key(k, self.attachment.endpoint()) {
                Step::Stay => {}
                Step::Close => {
                    self.host_picker = None;
                }
                Step::CurrentSessions => {
                    self.host_picker = None;
                    self.open_sessions();
                }
            }
            self.dirty = true;
            return None;
        }
        if self.overlay.is_some() {
            self.dirty = true;
            return self.on_overlay_key(k, info.text.as_deref(), target);
        }
        self.check_copy_mode();
        if self.copy_mode.is_some() {
            self.on_copy_key(k, info);
            return None;
        }
        if std::mem::take(&mut self.copy_leader) {
            if k.code == KeyCode::Char('[') && k.modifiers.is_empty() {
                self.enter_copy_mode();
            }
            self.dirty = true;
            return None;
        }
        if self.prefix.is_none() && copy_mode::is_gui_leader(&k) {
            self.copy_leader = true;
            self.dirty = true;
            return None;
        }
        let is_prefix = self.bindings.is_prefix(k);
        let connection = target.connection();
        if let Some(mut context) = self.prefix.take() {
            self.dirty = true;
            context.connection = context.connection.filter(|&prefix| Some(prefix) == connection);
            context.layout_epoch = context.layout_epoch.filter(|&prefix| Some(prefix) == target.layout_epoch());
            if let Some(command) = self.bindings.lookup(k) {
                return self.command(command, context, k.kind);
            }
            if k.code != KeyCode::Esc {
                self.status = Some(format!("Unknown command · {} help", self.bindings.shortcut(Command::Help)));
            }
            return None;
        }
        if is_prefix {
            self.prefix = Some(CommandContext { connection, layout_epoch: target.layout_epoch() });
            self.dirty = true;
            return None;
        }
        if let Some((block, up)) = self.scrollback_page(&k) {
            self.scroll_page(&block, up);
            return None;
        }
        self.follow_focused();
        self.send_key(&k, info, connection);
        None
    }

    fn enter_copy_mode(&mut self) {
        self.clear_selection();
        self.copy_mode = self.focused_block().and_then(|block| self.terminals.surface(&block)?.enter_copy(&block));
        self.modal_opened();
    }

    fn leave_copy_mode(&mut self) {
        if let Some(copy) = self.copy_mode.take() {
            if let Some(mut surface) = self.terminals.surface(&copy.mode.block) {
                surface.leave_copy(copy);
            }
            self.dirty = true;
        }
    }

    fn check_copy_mode(&mut self) {
        if let Some(copy) = &self.copy_mode
            && (self.focused_block().as_deref() != Some(copy.mode.block.as_str())
                || !self.terminals.pane(&copy.mode.block).is_some_and(|pane| copy.same_screen(pane)))
        {
            self.leave_copy_mode();
        }
    }

    fn on_copy_key(&mut self, k: KeyEvent, info: &KeyInfo) {
        let Some(copy) = &mut self.copy_mode else { return };
        let Some(mut surface) = self.terminals.surface(&copy.mode.block) else { return };
        match surface.copy_key(copy, k, info) {
            Outcome::Stay => {}
            Outcome::Leave => self.leave_copy_mode(),
            Outcome::Copy(text) => {
                self.leave_copy_mode();
                self.copy(&text);
            }
        }
        self.dirty = true;
    }

    fn on_overlay_key(&mut self, k: KeyEvent, committed: Option<&str>, target: InputTarget) -> Option<String> {
        self.poll_session_picker();
        let overlay = self.overlay.take()?;
        let received = target.connection();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match overlay {
            Overlay::CloseSession(confirm) => self.confirm_close(confirm, k, target),
            Overlay::ConfirmPaste(confirm) => self.confirm_paste(confirm, k, target),
            Overlay::Float(adjust) => self.float_key(adjust, k, received),
            Overlay::Commands { mut menu, context } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter if k.modifiers.is_empty() && k.kind == KeyEventKind::Press => {
                    if let Some(command) = menu.chosen() {
                        if !matches!(command, Command::Detach | Command::Help)
                            && !context.connection.is_some_and(|connection| {
                                received == Some(connection)
                                    && self.display.displayed() == received
                                    && self.accepts(connection)
                            })
                        {
                            self.connection_changed();
                            return None;
                        }
                        return self.command(
                            command,
                            CommandContext { layout_epoch: target.layout_epoch(), ..context },
                            k.kind,
                        );
                    }
                    self.overlay = Some(Overlay::Commands { menu, context });
                }
                _ => {
                    menu.key(k, committed, &self.bindings);
                    self.overlay = Some(Overlay::Commands { menu, context });
                }
            },
            Overlay::PanePicker(picker) => self.rearrangement_key(picker, k, committed, target),
            Overlay::Transfer(panel) => self.transfer_key(panel, k, committed, received),
            Overlay::Prompt { kind, mut text } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter
                    if matches!((&kind, target),
                        (PromptKind::NewSession { picker, .. }, InputTarget::SessionPicker { id, .. }) if *picker == id) =>
                {
                    // Keep the draft when Enter was typed on the screen that opened it.
                    self.overlay = Some(Overlay::Prompt { kind, text });
                }
                KeyCode::Enter => self.submit_prompt(kind, text.trim().to_owned(), target),
                KeyCode::Backspace => {
                    text_edit::backspace(&mut text);
                    self.overlay = Some(Overlay::Prompt { kind, text });
                }
                KeyCode::Char('u') if ctrl => self.overlay = Some(Overlay::Prompt { kind, text: String::new() }),
                KeyCode::Char('c') if ctrl => {}
                KeyCode::Char(c) if !ctrl => {
                    text.push_str(&text_edit::key_text(c, committed, &mut [0; 4]));
                    self.overlay = Some(Overlay::Prompt { kind, text });
                }
                _ => self.overlay = Some(Overlay::Prompt { kind, text }),
            },
            Overlay::Resume(mut resume) => {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => return None,
                    KeyCode::Char('c') if ctrl => return None,
                    KeyCode::Up | KeyCode::Char('k') => resume.scroll = resume.scroll.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => {
                        if let Some(limit) = resume.scroll_limit(self.pane_area()) {
                            resume.scroll = (resume.scroll + 1).min(limit);
                        }
                    }
                    _ => {}
                }
                self.overlay = Some(Overlay::Resume(resume));
            }
            Overlay::Ports(picker) => self.ports_key(picker, k, target),
            Overlay::Sessions(picker) => self.session_picker_key(picker, k, committed, target),
            Overlay::Activity(mut picker) => match k.code {
                KeyCode::Esc => {}
                KeyCode::Char('c') if ctrl => {}
                KeyCode::Enter if k.modifiers.is_empty() => {
                    if let Some((connection, choice)) = picker.chosen() {
                        self.switch_from_target(
                            choice.target.session.clone(),
                            Some(OpenTarget::Activity(choice)),
                            connection,
                            received,
                        );
                    } else {
                        self.overlay = Some(Overlay::Activity(picker));
                    }
                }
                _ => {
                    picker.key(k, committed);
                    self.overlay = Some(Overlay::Activity(picker));
                }
            },
            opening @ Overlay::TargetOpening { .. } => self.overlay = Some(opening),
            Overlay::Open => {
                self.overlay = Some(Overlay::Open);
                self.on_open_key(k, target);
            }
        }
        None
    }

    fn submit_prompt(&mut self, kind: PromptKind, text: String, received: InputTarget) {
        match kind {
            PromptKind::Rename { connection, workspace, session, window } => {
                // A switch away and back can show the same session ID in a new workspace.
                if self.display.workspace() != workspace || self.attachment.session() != session {
                    self.status = Some("Session changed. Start the rename again.".into());
                    return;
                }
                if !self.painted_connection(connection, received.connection()) {
                    return;
                }
                // An empty label restores the name Rex generated.
                if let Some(window) = window {
                    let _ = self.call_on(
                        connection,
                        "session.set_window_label",
                        json!({"session_id": session, "window_id": window, "label": text}),
                    );
                } else {
                    let _ =
                        self.call_on(connection, "session.set_label", json!({"session_id": session, "label": text}));
                }
            }
            PromptKind::NewSession { picker, connection } => {
                let failed = "Could not create the session. Check the session list and try again.";
                let expected = InputTarget::NewSessionPrompt { picker, connection };
                if received != expected || self.display.target() != expected || !self.accepts(connection) {
                    self.connection_changed();
                    return;
                }
                let Some(action) = self.prepare_creation(connection, failed) else { return };
                let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
                let label = (!text.is_empty()).then_some(text.as_str());
                let create = action.with(CreateSession::shell(label, None));
                self.reset_navigation();
                // A new session has no ID to head for until it exists.
                let seq = self.attach_attempts.begin(None);
                self.tasks.spawn(async move {
                    let mut reconcile = false;
                    let msg = match create.session_id().await {
                        Ok(session_id) => AppMsg::SessionCreated { connection, seq, session_id },
                        Err(e) => {
                            let unconfirmed = is_create_unconfirmed(&e);
                            let status = if unconfirmed {
                                reconcile = true;
                                "Session not confirmed. Check the session list.".into()
                            } else {
                                create_failure(&ctl, connection, failed, &e)
                            };
                            AppMsg::SwitchFailed {
                                seq,
                                report_if_stale: unconfirmed || status == CONNECTION_CHANGED,
                                status,
                            }
                        }
                    };
                    let _ = tx.send(msg);
                    if reconcile {
                        session::reconcile_session_list(&ctl, connection).await;
                    }
                });
            }
        }
    }

    /// Programs that take over scrolling get Shift+Page Up and Down themselves.
    fn scrollback_page(&self, k: &KeyEvent) -> Option<(String, bool)> {
        let up = match (k.modifiers, k.code) {
            (KeyModifiers::SHIFT, KeyCode::PageUp) => true,
            (KeyModifiers::SHIFT, KeyCode::PageDown) => false,
            _ => return None,
        };
        let block = self.focused_block()?;
        matches!(self.terminals.pane(&block)?.wheel(), Wheel::Scrollback).then_some((block, up))
    }

    fn scroll_page(&mut self, block: &str, up: bool) {
        let rows = self.placement.panes().find(|(b, _)| *b == block).map_or(1, |(_, r)| r.h.max(2) - 1);
        if let Some(mut surface) = self.terminals.surface(block) {
            surface.scroll(if up { -(rows as isize) } else { rows as isize });
            self.dirty = true;
        }
    }

    /// Typing goes to the bottom of the focused pane, where the program is.
    fn follow_focused(&mut self) {
        self.clear_selection();
        if let Some(block) = self.focused_block()
            && let Some(mut surface) = self.terminals.surface(&block)
            && surface.pane().scrolled().is_some()
        {
            surface.scroll_to_bottom();
            self.dirty = true;
        }
    }

    fn clear_selection(&mut self) {
        if let Some(block) = self.selection.take() {
            if let Some(mut surface) = self.terminals.surface(&block) {
                surface.clear_selection();
            }
            self.dirty = true;
        }
    }

    fn modal_opened(&mut self) {
        // Stop local autoscroll, but keep reported presses routed to their pane.
        self.drag = None;
        self.dirty = true;
    }

    fn show_overlay(&mut self, overlay: Overlay) {
        self.overlay = Some(overlay);
        self.modal_opened();
    }

    /// Keeps a selection drag held past a pane's edge scrolling.
    fn autoscroll(&mut self) {
        if let Some(Drag::Select { block, at }) = &self.drag
            && let Some(mut surface) = self.terminals.surface(block)
            && surface.select_autoscroll(*at)
        {
            self.dirty = true;
        }
    }

    fn pane_at(&self, x: u16, y: u16) -> Option<(String, Rect)> {
        // Floating layers come later in draw order, so search back to front.
        self.placement.pane_at(x, y).cloned()
    }

    /// A click on a window tab switches to that window; one on the session
    /// name opens the session list.
    fn click_status(&mut self, x: u16) {
        let tabs = &self.painted_tabs;
        self.dirty |= self.status.take().is_some();
        if x < tabs.session_end {
            self.open_sessions();
        } else if let Some(tab) = tabs.windows.iter().find(|tab| tab.span.contains(&x)) {
            self.focus_pointer_window(tab.id.clone());
        }
    }

    /// Calls a method in the background. Its effect comes back as events,
    /// and a failure shows in the status line.
    fn call(&mut self, method: &str, payload: Value) {
        let _ = self.call_on(self.attachment.control().connection(), method, payload);
    }

    fn call_on(&mut self, connection: u64, method: &str, payload: Value) -> Option<u64> {
        let focus = method.starts_with("session.focus_");
        if focus {
            self.reset_navigation();
        }
        let request = focus.then(|| {
            self.focus_requests = self.focus_requests.wrapping_add(1);
            self.focus_requests
        });
        let response = self.attachment.control().request_on_connection(connection, method, payload);
        let session_id = focus.then(|| self.attachment.session().to_owned());
        let (tx, method) = (self.msg_tx.clone(), method.to_owned());
        self.tasks.spawn(async move {
            if let Err(e) = response.await {
                let _ = tx.send(AppMsg::Status(format!("{method}: {e:#}")));
                if let (Some(session_id), Some(request)) = (session_id, request) {
                    let _ = tx.send(AppMsg::FocusFailed { connection, session_id, request });
                }
            }
        });
        request
    }

    fn copy(&mut self, text: &str) {
        self.clipboard.cancel();
        host::copy_to_clipboard(text);
        self.status = Some(format!("copied {} characters", text.chars().count()));
        self.dirty = true;
    }

    fn terminal_input_block(&self) -> Option<String> {
        if self.navigation.holds_input() {
            return None;
        }
        let block = if let Some(block) = self.shell_creates.source() {
            // Rex can focus the new shell before its creation reply reaches us.
            block.to_owned()
        } else if let Some(block) = self.pending_pointer_focus() {
            block.to_owned()
        } else if let Some(block) = self.pending_focus_block() {
            block.to_owned()
        } else if let Some(target) = &self.navigation.painted_target {
            // A peer can move Rex focus before the updated view is painted.
            if target.session != self.attachment.session() || !self.display.displayed().is_some_and(|c| self.accepts(c))
            {
                return None;
            }
            target.pane.clone()
        } else {
            self.focused_block()?
        };
        self.is_terminal(&block).then_some(block)
    }

    fn reject_refresh_input(&mut self) -> bool {
        if !self.display.awaiting_view_paint() {
            return false;
        }
        if !self.display.slow_refresh() && self.same_painted_terminal() {
            return false;
        }
        self.note_refresh_refusal();
        true
    }

    fn same_painted_terminal(&self) -> bool {
        self.clipboard.painted_block.as_ref().is_some_and(|block| self.terminal_input_block().as_ref() == Some(block))
    }

    fn note_refresh_refusal(&mut self) {
        self.status.get_or_insert_with(|| "Input not sent while refreshing the session.".into());
        self.dirty = true;
    }

    fn send_key(&mut self, k: &KeyEvent, info: &KeyInfo, connection: Option<u64>) {
        if self.reject_refresh_input() {
            return;
        }
        let Some(key) = keys::to_rex(k, info) else { return };
        let Some(connection) = connection.filter(|&c| self.display.displayed() == Some(c) && self.accepts(c)) else {
            self.status = Some(KEY_NOT_SENT.into());
            self.dirty = true;
            return;
        };
        let Some(block) = self.terminal_input_block() else { return };
        if let Some(code) = self.kitty_code(info) {
            if let Some(hold) =
                self.input.hold_key_on_connection(connection, self.attachment.session(), &block, key.to_json(), code)
            {
                self.held_keys
                    .insert(code, KeyPress::Terminal { hold, block, name: key.key, unshifted: key.unshifted });
            }
        } else if self.display.awaiting_view_paint()
            || self.shell_creates.pending()
            || self.pending_pointer_focus().is_some()
            || self.navigation.painted_target.is_some()
        {
            // Rex can move focus to the new shell before the TUI paints it.
            self.input.key_to_block_on_connection(connection, self.attachment.session(), &block, key.to_json(), &[]);
        } else {
            self.input.focused_key_on_connection(connection, self.attachment.session(), &block, key.to_json(), &[]);
        }
    }

    fn forget_held_keys(&mut self, block: &str) {
        self.held_keys.retain(|_, press| !matches!(press, KeyPress::Terminal { block: held, .. } if held == block));
    }

    fn accepts(&self, connection: u64) -> bool {
        self.attachment.accepts(connection)
    }

    fn current_input_view(&self) -> Option<u64> {
        self.attachment.live_view_connection()
    }

    fn connection_changed(&mut self) {
        self.status = Some(CONNECTION_CHANGED.into());
        self.dirty = true;
    }

    fn painted_connection(&mut self, connection: u64, received: Option<u64>) -> bool {
        if received == Some(connection) && self.display.target().connection() == received && self.accepts(connection) {
            return true;
        }
        self.connection_changed();
        false
    }

    fn prepare_creation(&mut self, connection: u64, failed: &'static str) -> Option<CreateAction> {
        match self.attachment.control().prepare_creation(connection) {
            Ok(action) => Some(action),
            Err(_) => {
                self.status = Some(connection_status(self.attachment.control(), connection, failed));
                self.dirty = true;
                None
            }
        }
    }

    fn create_in_session<T: ShellCreate + 'static>(&mut self, context: CommandContext, input: T, kind: ShellKind) {
        let Some(connection) = context
            .connection
            .filter(|&connection| self.display.displayed() == Some(connection) && self.accepts(connection))
        else {
            self.connection_changed();
            return;
        };
        let Some(action) = self.prepare_creation(connection, kind.refused()) else { return };
        let create = action.with(input);
        if let Some(source) = self
            .pending_pointer_focus()
            .map(str::to_owned)
            .or_else(|| self.focused_block())
            .filter(|block| self.is_terminal(block))
        {
            self.start_shell_create(connection, source, kind, create);
            return;
        }
        self.reset_navigation();
        let (ctl, tx, session_id) =
            (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
        self.tasks.spawn(async move {
            if let Err(error) = create.shell_revision(None, None).await {
                let unknown = is_create_unconfirmed(&error);
                let status = if unknown {
                    kind.unconfirmed().into()
                } else {
                    create_failure(&ctl, connection, kind.refused(), &error)
                };
                let _ = tx.send(AppMsg::Status(status));
                if unknown && let Ok(view) = read_view(&ctl, connection, &session_id).await {
                    let _ = tx.send(AppMsg::View { connection, session_id, view: Some(view) });
                }
            }
        });
    }

    fn command(&mut self, command: Command, context: CommandContext, kind: KeyEventKind) -> Option<String> {
        if self.hold_shell_command(command, context, kind) {
            return None;
        }
        self.dispatch_command(command, context, kind)
    }

    fn dispatch_command(&mut self, command: Command, context: CommandContext, kind: KeyEventKind) -> Option<String> {
        if self.attachment.is_closed()
            && !matches!(
                command,
                Command::Detach
                    | Command::Sessions
                    | Command::Hosts
                    | Command::Activity
                    | Command::UndoClose
                    | Command::Help
            )
        {
            self.status = Some(format!(
                "Press {} to undo or {} to choose a session.",
                self.bindings.shortcut(Command::UndoClose),
                self.bindings.shortcut(Command::Sessions),
            ));
            return None;
        }
        let s = json!(self.attachment.session());
        let dir = |d: &str| json!({"session_id": s, "direction": d, "wrap": true});
        let (method, payload) = match command {
            Command::Detach => {
                if !self.transfer.running() {
                    return Some("detached".into());
                }
                self.transfer_details();
                return None;
            }
            Command::Upload => {
                self.open_transfer(transfer::Direction::Upload, context.connection);
                return None;
            }
            Command::Download => {
                self.open_transfer(transfer::Direction::Download, context.connection);
                return None;
            }
            Command::TransferStatus => {
                self.transfer_details();
                return None;
            }
            Command::ScriptQuestion => {
                self.open_script_question(context.connection);
                return None;
            }
            Command::Navigate(direction) => {
                self.navigate(direction, context);
                return None;
            }
            Command::ResizePane(direction) => {
                self.resize_pane(context, direction);
                return None;
            }
            Command::NewFloat => {
                self.new_float(context);
                return None;
            }
            Command::FocusFloat => {
                self.focus_float(context);
                return None;
            }
            Command::AdjustFloat => {
                self.adjust_float(context);
                return None;
            }
            Command::SwapPanes => {
                self.open_rearrangement(rearrange::Action::Swap, context);
                return None;
            }
            Command::MovePane => {
                self.open_rearrangement(rearrange::Action::Move, context);
                return None;
            }
            Command::BalanceSplits => {
                self.open_rearrangement(rearrange::Action::Balance, context);
                return None;
            }
            Command::CopyMode => {
                self.enter_copy_mode();
                return None;
            }
            Command::FocusLeft => ("session.focus_direction", dir("left")),
            Command::FocusRight => ("session.focus_direction", dir("right")),
            Command::FocusUp => ("session.focus_direction", dir("up")),
            Command::FocusDown => ("session.focus_direction", dir("down")),
            Command::NextPane => ("session.focus_next_pane", json!({"session_id": s, "wrap": true})),
            Command::NextWindow => ("session.focus_next_window", json!({"session_id": s, "wrap": true})),
            Command::PreviousWindow => ("session.focus_previous_window", json!({"session_id": s, "wrap": true})),
            Command::Window(index) => {
                let windows = self.attachment.raw_view()["windows"].as_array()?;
                let id = windows.get(index)?["window_id"].as_str()?;
                self.focus_pointer_window(id.to_owned());
                return None;
            }
            Command::NewWindow => {
                self.create_in_session(
                    context,
                    NewWindow::new(self.attachment.session(), session::shell_layout(None)),
                    ShellKind::Window,
                );
                return None;
            }
            Command::SplitRight | Command::SplitDown => {
                self.split_pane(context, command);
                return None;
            }
            Command::Zoom => ("session.zoom_block", json!({"session_id": s})),
            Command::ClosePane | Command::CloseWindow | Command::CloseSession => {
                if kind == KeyEventKind::Press {
                    let target = match command {
                        Command::ClosePane => closing::CloseTarget::Pane,
                        Command::CloseWindow => closing::CloseTarget::Window,
                        _ => closing::CloseTarget::Session,
                    };
                    self.close_target(target, context);
                }
                return None;
            }
            Command::UndoClose => {
                if kind == KeyEventKind::Press {
                    self.undo_close(context);
                }
                return None;
            }
            Command::NameWindow | Command::NameSession => {
                let connection = self.attachment.generation();
                if !self.painted_connection(connection, context.connection) {
                    return None;
                }
                let (window, text) = if matches!(command, Command::NameWindow) {
                    let win = self.active_window()?;
                    let text = if ui::has_default_label(win) { "" } else { win["label"].as_str()? };
                    (Some(win["window_id"].as_str()?.to_owned()), text)
                } else {
                    (None, self.attachment.raw_view()["label"].as_str().unwrap_or_default())
                };
                let kind = PromptKind::rename(self, connection, window);
                self.show_overlay(Overlay::Prompt { kind, text: text.to_owned() });
                return None;
            }
            Command::ProgramResume => {
                self.open_resume(context);
                return None;
            }
            Command::Listeners => {
                self.open_ports(context);
                return None;
            }
            Command::ReviewLink => {
                self.review_open_offer();
                return None;
            }
            Command::Sessions => {
                self.open_sessions();
                return None;
            }
            Command::Hosts => {
                self.open_hosts();
                return None;
            }
            Command::Activity => {
                self.open_activity();
                return None;
            }
            Command::Help => {
                self.ensure_server_version();
                self.show_overlay(Overlay::Commands { menu: Menu::default(), context });
                return None;
            }
            Command::SendPrefix => {
                self.follow_focused();
                self.send_key(&self.bindings.prefix_event(), &KeyInfo::default(), context.connection);
                return None;
            }
        };
        if let Some(connection) = context.connection.filter(|&connection| self.accepts(connection)) {
            if method.starts_with("session.focus_") {
                self.supersede_pointer_focus();
                let target = self.relative_focus_target(method, &payload);
                let session = self.attachment.session().to_owned();
                let request = self.call_on(connection, method, payload);
                self.pending_focus =
                    target.zip(request).map(|(block, request)| PendingFocus { request, connection, session, block });
            } else {
                let _ = self.call_on(connection, method, payload);
            }
        } else {
            self.connection_changed();
        }
        None
    }

    fn open_resume(&mut self, context: CommandContext) {
        let Some(connection) = context.connection.filter(|&c| self.display.displayed() == Some(c) && self.accepts(c))
        else {
            self.connection_changed();
            return;
        };
        let Some(block) = self.focused_block() else { return };
        self.resume_id = self.resume_id.wrapping_add(1);
        let id = self.resume_id;
        let session = self.attachment.session().to_owned();
        let model = self.attachment.control().program_resume();
        let unsupported = matches!(model.state(&session, &block), State::Unsupported);
        let inspection = (!unsupported).then(|| model.inspect(&session, &block));
        let mut lines =
            vec![if unsupported { "Program Resume is unavailable on this server" } else { "Loading…" }.into()];
        if !unsupported {
            if let Some(reply) = self.attachment.control().request_program_resume(connection, &session, &block) {
                let tx = self.msg_tx.clone();
                tokio::spawn(async move {
                    let records = reply.await.map(|details| details.records);
                    let _ = tx.send(AppMsg::Resume { id, records });
                });
            } else {
                lines = vec!["Program Resume details are unavailable".into()];
            }
        }
        self.show_overlay(Overlay::Resume(ResumeView { id, connection, session, block, inspection, lines, scroll: 0 }));
    }

    fn check_resume(&mut self) {
        let invalid = match &self.overlay {
            Some(Overlay::Resume(r)) => {
                !self.accepts(r.connection)
                    || self.attachment.session() != r.session
                    || self.focused_block().as_deref() != Some(&r.block)
                    || r.inspection.as_ref().is_some_and(|i| !i.is_current())
            }
            _ => false,
        };
        if invalid {
            self.overlay = None;
            self.status = Some("Program Resume view expired; open it again".into());
            self.dirty = true;
        }
    }

    fn open_sessions(&mut self) {
        if self.transfer.running() {
            self.transfer_details();
            return;
        }
        let connection = self.attachment.generation();
        // A healthy control connection can list sessions before the old workspace recovers.
        if !self.accepts(connection) {
            self.connection_changed();
            return;
        }
        self.picker_request += 1;
        let mut picker = SessionPicker::new(self.picker_request, connection);
        picker.load(self.attachment.control().clone(), self.attachment.endpoint().to_owned());
        self.show_overlay(Overlay::Sessions(Box::new(picker)));
    }

    fn poll_session_picker(&mut self) {
        let view = self.attachment.view();
        let names = match &self.overlay {
            Some(Overlay::Sessions(picker))
                if picker.searching()
                    && self.current_input_view() == Some(picker.connection)
                    && !self.attachment.is_closed()
                    && !self.navigation.pending()
                    && view.session_id() == Some(self.attachment.session())
                    && !self.attachment.newer_announced(self.attachment.session(), view.revision()) =>
            {
                Some((
                    view.revision(),
                    view.windows()
                        .enumerate()
                        .filter_map(|(i, window)| Some((window.id()?.to_owned(), self.window_name(window.raw(), i))))
                        .collect(),
                ))
            }
            _ => None,
        };
        if let Some(Overlay::Sessions(picker)) = &mut self.overlay {
            let view = self.attachment.accepted_on(picker.connection).then_some(view);
            let changed = picker.poll(self.attachment.session(), view, self.attachment.announced());
            self.dirty |= changed | picker.decorate_current(self.attachment.session(), names, changed);
        }
    }

    fn session_picker_key(
        &mut self,
        mut picker: Box<SessionPicker>,
        key: KeyEvent,
        committed: Option<&str>,
        target: InputTarget,
    ) {
        let connection = picker.connection;
        let painted = InputTarget::SessionPicker { id: picker.id, paint: picker.paint, connection: Some(connection) };
        let confirm = picker.visible() && target == painted;
        let received = confirm.then_some(connection);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Char('c') && ctrl {
            return;
        }
        if picker.searching() {
            if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) {
                match key.code {
                    KeyCode::Esc => picker.stop_search(self.attachment.session()),
                    KeyCode::Enter if confirm => {
                        if let Some(choice) = picker.chosen() {
                            let id = choice.target.session.clone();
                            let choice = OpenTarget::Search { choice, picker: picker.id };
                            self.switch_from_target(id, Some(choice), connection, received);
                            return;
                        }
                    }
                    KeyCode::Backspace => picker.backspace(),
                    KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => picker.move_selection(key.code),
                    KeyCode::Char(c) => picker.insert(text_edit::key_text(c, committed, &mut [0; 4]).chars()),
                    _ => {}
                }
            }
        } else {
            match key.code {
                KeyCode::Tab => {
                    self.open_activity();
                    return;
                }
                KeyCode::Esc | KeyCode::Char('q') => return,
                KeyCode::Char('/') => picker.start_search(),
                KeyCode::Enter if confirm => {
                    if let Some(choice) = picker.chosen() {
                        self.switch_from_picker(choice.target.session, connection, received);
                        return;
                    }
                }
                KeyCode::Char('g') => {
                    self.open_hosts();
                    return;
                }
                KeyCode::Char('n') if confirm => {
                    if self.painted_connection(connection, received) {
                        self.show_overlay(Overlay::Prompt {
                            kind: PromptKind::NewSession { picker: picker.id, connection },
                            text: String::new(),
                        });
                    }
                    return;
                }
                KeyCode::Char(c @ '1'..='9') if confirm => {
                    if let Some(id) = picker.numbered(c as usize - '1' as usize) {
                        self.switch_from_picker(id, connection, received);
                        return;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => picker.move_selection(KeyCode::Up),
                KeyCode::Down | KeyCode::Char('j') => picker.move_selection(KeyCode::Down),
                _ => {}
            }
        }
        self.overlay = Some(Overlay::Sessions(picker));
    }

    fn open_activity(&mut self) {
        self.show_overlay(Overlay::Activity(ActivityPicker::new(
            self.attachment.endpoint().to_owned(),
            self.attachment.session().to_owned(),
        )));
    }

    fn switch_from_picker(&mut self, id: String, connection: u64, received: Option<u64>) {
        self.switch_from_target(id, None, connection, received);
    }

    fn switch_from_target(&mut self, id: String, choice: Option<OpenTarget>, connection: u64, received: Option<u64>) {
        if !self.painted_connection(connection, received)
            || (!self.navigation.pending() && self.attach_attempts.target() == Some(id.as_str()))
        {
            return;
        }
        if self.transfer.running() && id != self.attachment.session() {
            self.transfer_details();
            return;
        }
        self.switch_to_session(id, choice, connection);
    }

    fn switch_to_session(&mut self, id: String, choice: Option<OpenTarget>, connection: u64) {
        self.reset_navigation();
        if choice.is_none()
            && id == self.attachment.session()
            && self.attachment.accepted_on(connection)
            && !self.attachment.is_closed()
        {
            self.attach_attempts.cancel_selection();
            if self.attachment.retry_stalled() {
                self.refresh_view(connection);
            }
            return;
        }
        let detach = self.attach_attempts.detach_state(&id);
        if detach == Some(DetachState::Pending) {
            self.status = Some("Still closing the previous attachment. Try again in a moment.".into());
            return;
        }
        let seq = self.attach_attempts.begin(Some(&id));
        if let Some(choice) = &choice {
            let kind = match choice {
                OpenTarget::Activity(_) => OpeningKind::Activity,
                OpenTarget::Search { picker, .. } => OpeningKind::Search(*picker),
            };
            self.show_overlay(Overlay::TargetOpening { seq, kind });
        }
        if detach == Some(DetachState::TimedOut) {
            // A late detach could undo a new attach to the same session.
            let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
            self.tasks.spawn(async move {
                let attached = client_has_session(&ctl, connection, &id).await;
                let _ = tx.send(AppMsg::SwitchAfterDetachCheck { connection, seq, session_id: id, attached, choice });
            });
            return;
        }
        self.attach_attempts.register_reattach(seq, connection, &id);
        self.open_session_target(connection, seq, id, false, choice);
    }

    fn open_session(&mut self, connection: u64, seq: u64, id: String, created: bool) {
        self.attach_attempts.register_open(seq, connection, &id);
        self.open_session_target(connection, seq, id, created, None);
    }

    /// The caller has registered this open with `attach_attempts`.
    fn open_session_target(
        &mut self,
        connection: u64,
        seq: u64,
        id: String,
        created: bool,
        choice: Option<OpenTarget>,
    ) {
        let attach = id != self.attachment.session() || !self.attachment.accepted_on(connection);
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        self.tasks.spawn(async move {
            let view = match choice {
                Some(OpenTarget::Activity(choice)) => focus_activity_pane(&ctl, connection, choice, attach).await,
                Some(OpenTarget::Search { choice, .. }) => choice.open(&ctl, connection, attach).await,
                None => attach_on_connection(&ctl, connection, &id).await,
            };
            let _ = tx.send(AppMsg::SessionOpened { connection, seq, session_id: id, created, view });
        });
    }

    fn finish_target_open(&mut self, seq: u64) -> Option<OpeningKind> {
        if let Some(Overlay::TargetOpening { seq: pending, kind }) = self.overlay
            && pending == seq
        {
            self.overlay = None;
            self.dirty = true;
            Some(kind)
        } else {
            None
        }
    }

    fn opening_session(&self, id: &str) -> bool {
        self.attach_attempts.opening_for(id, self.attachment.control(), self.attachment.generation())
    }

    fn submit_detach(&mut self, detach: CleanupRequest) {
        let (connection, seq) = (detach.connection(), detach.seq());
        let session_id = detach.session_id().to_owned();
        let response = self.attachment.control().request_on_connection(
            connection,
            "session.detach",
            json!({"session_id": session_id}),
        );
        let tx = self.msg_tx.clone();
        self.tasks.spawn(async move {
            let _ = tx.send(AppMsg::AttachmentDetached { connection, seq, session_id, result: response.await });
        });
    }

    fn track_unopened_session(&mut self, connection: u64, seq: u64, id: String, uncertain: bool) {
        if self.attach_attempts.track_unshown(&self.attachment, connection, seq, id, uncertain) {
            self.reconcile_extra_attachments();
        }
    }

    fn reconcile_extra_attachments(&mut self) {
        for check in self.attach_attempts.reconcile(&self.attachment) {
            let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
            let (connection, seq) = (check.connection(), check.seq());
            let session_id = check.session_id().to_owned();
            self.tasks.spawn(async move {
                let attached = check_attachment(&ctl, connection, &session_id).await;
                let _ = tx.send(AppMsg::AttachmentChecked { connection, seq, session_id, attached });
            });
        }
    }

    fn on_attachment_checked(&mut self, connection: u64, seq: u64, session_id: String, attached: Option<bool>) {
        if !self.accepts(connection) {
            return;
        }
        match self.attach_attempts.checked(&self.attachment, connection, seq, session_id, attached) {
            Checked::Done => {}
            Checked::Recheck => self.reconcile_extra_attachments(),
            Checked::Detach(detach) => self.submit_detach(detach),
            Checked::Unconfirmed => self.status = Some(ATTACHMENT_UNCONFIRMED.into()),
        }
    }

    fn on_control(&mut self, event: control::Event) -> Option<String> {
        match event {
            control::Event::Server { connection, seq, event, received_at } => match event["type"].as_str() {
                Some("client_prompt_requested") => {
                    self.request_script_question(connection, &event["payload"], received_at)
                }
                Some("client_prompt_ended") => self.end_script_question(connection, &event["payload"]),
                Some("client_perform_requested") if event["payload"]["action"] == rex_core::open_request::ACTION => {
                    self.on_open_requested(connection, &event["payload"], received_at)
                }
                Some(kind @ ("client_call_requested" | "client_perform_requested")) => {
                    let message = if kind == "client_call_requested" {
                        "This client does not support cross-server calls."
                    } else {
                        "This client does not support that action."
                    };
                    if let Some(reply) = rex_core::prompt::decline_interactive_request(&event, message) {
                        drop(self.attachment.control().request_on_connection(connection, "client.reply", reply));
                    }
                }
                _ => return self.on_server_event(connection, seq, &event),
            },
            control::Event::Lost(why) => self.on_lost(why),
            control::Event::Back { resumed, connection } => self.on_back(connection, resumed),
            control::Event::Gone(why) => return Some(why),
        }
        None
    }

    fn drain_control(&mut self, events: &mut mpsc::UnboundedReceiver<control::Event>) -> Option<String> {
        for _ in 0..events.len() {
            if let Ok(event) = events.try_recv()
                && let Some(reason) = self.on_control(event)
            {
                return Some(reason);
            }
        }
        None
    }

    fn deliver_msg(&mut self, msg: AppMsg, events: &mut mpsc::UnboundedReceiver<control::Event>) -> Option<String> {
        // Replies and view changes wake different select arms. Apply queued
        // events before accepting a result tied to the displayed target.
        if matches!(
            msg,
            AppMsg::SessionOpened { view: Ok(_), .. }
                | AppMsg::Navigation(_)
                | AppMsg::CloseFinished { .. }
                | AppMsg::FloatDone(_)
                | AppMsg::Rearranged(_)
                | AppMsg::Resume { .. }
                | AppMsg::OpenStaged { .. }
                | AppMsg::OpenForwardPrepared { .. }
                | AppMsg::OpenAccepted { .. }
                | AppMsg::PointerFocus(_)
                | AppMsg::MouseMode(_)
                | AppMsg::PaneResized { .. }
                | AppMsg::SplitDone(_)
                | AppMsg::ShellCreated(_)
                | AppMsg::Ports(_)
                | AppMsg::View { .. }
                | AppMsg::ClosedStreamView { .. }
                | AppMsg::Refreshed { .. }
                | AppMsg::Repaired(_)
        ) && let Some(reason) = self.drain_control(events)
        {
            return Some(reason);
        }
        if let AppMsg::Repaired(repaired) = msg {
            return self.finish_repair(repaired);
        }
        self.on_msg(msg);
        None
    }

    fn on_msg(&mut self, msg: AppMsg) {
        self.check_resume();
        match msg {
            AppMsg::Repaired(_) => {}
            AppMsg::CloseFinished { connection, action, reply } => self.finish_close(connection, action, reply),
            AppMsg::FloatDone(reply) => self.float_done(reply),
            AppMsg::Navigation(reply) => self.on_navigation(reply),
            AppMsg::Rearranged(completion) => self.finish_rearrangement(completion),
            AppMsg::Resume { id, records } => {
                if let Some(Overlay::Resume(view)) = self.overlay.as_mut().filter(|overlay| matches!(overlay, Overlay::Resume(r) if r.id == id && r.inspection.as_ref().is_some_and(Inspection::is_current))) {
                    view.lines = match records {
                        Some(records) => resume_lines(&records),
                        None if self.attachment.control().program_resume_details_refused(view.connection) => {
                            vec!["Program Resume details are unavailable".into()]
                        }
                        None => vec!["Could not read Program Resume records".into()],
                    };
                    view.scroll = 0;
                }
            }
            AppMsg::View { connection, session_id, view } => {
                if session_id != self.attachment.session() || self.attachment.is_closed() || !self.accepts(connection) {
                    return;
                }
                self.on_view_reply(connection, view);
            }
            AppMsg::Refreshed { connection, session_id, reply } => {
                if session_id != self.attachment.session() || self.attachment.is_closed() || !self.accepts(connection) {
                    return;
                }
                match self.attachment.finish_refresh(reply) {
                    refresh::Outcome::Apply(view) => self.on_view(connection, view),
                    refresh::Outcome::NewerAnnouncement => self.refresh_view(connection),
                    refresh::Outcome::Stalled => self.dirty = true,
                    refresh::Outcome::Ignore => (),
                }
            }
            AppMsg::ClosedStreamView { connection, block, stream, view } => {
                if !self.accepts(connection) || !self.terminals.matches(&block, stream) {
                    return;
                }
                let view = session::unwrap_view(view);
                if view.is_object() && SessionView::of(&view).session_id().is_none_or(|id| id == self.attachment.session()) {
                    self.on_view(connection, view);
                    // A view can skip the removal if Undo Close has already restored the pane.
                    self.terminals.repair_if_still_installed(
                        &block,
                        stream,
                        self.is_terminal(&block),
                        terminal_start(&self.attachment, &self.data_tx, &block),
                    );
                }
            }
            AppMsg::PaneResized { connection, epoch, result } => self.pane_resized(connection, epoch, result),
            AppMsg::SplitDone(reply) => self.split_done(reply),
            AppMsg::ShellCreated(reply) => self.shell_create_replied(reply),
            AppMsg::ProgramStatus { connection, block, read, sample } => {
                if self.accepts(connection) {
                    self.dirty |= self.activity.sample(&block, read, sample);
                    if let Some(next) = self.activity.retry(&block) {
                        self.read_activity_status(connection, block, next);
                    }
                }
            }
            AppMsg::PointerFocus(reply) => self.pointer_focus_replied(reply),
            AppMsg::FocusFailed { connection, session_id, request } => {
                if self.accepts(connection)
                    && self.attachment.session() == session_id
                    && self.pending_focus.as_ref().is_some_and(|pending| {
                        pending.request == request
                            && pending.connection == connection
                            && pending.session == session_id
                    })
                {
                    self.pending_focus = None;
                }
            }
            AppMsg::PointerPasteFinished(id) => self.pointer_paste_finished(id),
            AppMsg::MouseMode(reply) => self.mouse_mode_replied(reply),
            AppMsg::Ports(reply) => self.on_ports(reply),
            AppMsg::ScriptQuestionReplyFailed(connection) => {
                if self.accepts(connection) {
                    self.status = Some("Script answer was not confirmed".into());
                }
            }
            AppMsg::OpenStaged { id, result } => self.on_open_staged(id, result),
            AppMsg::OpenForwardPrepared { id, result } => self.on_open_forward_prepared(id, result),
            AppMsg::OpenAccepted { id, accepted } => self.finish_open(id, accepted),
            AppMsg::ServerVersion { connection, reply } => {
                if self.server_version.as_ref().is_some_and(|(cached, _)| *cached == connection) {
                    self.server_version =
                        Some((connection, server_info::Version::from_reply(reply)));
                    self.dirty = true;
                }
            }
            AppMsg::Status(s) => self.status = Some(s),
            AppMsg::SwitchFailed { seq, status, report_if_stale } => {
                if self.attach_attempts.finish_failed_selection(seq) || report_if_stale {
                    self.status = Some(status);
                }
            }
            AppMsg::SessionCreated { connection, seq, session_id } => {
                if self.accepts(connection) && self.attach_attempts.resolve_target(seq, &session_id) {
                    self.open_session(connection, seq, session_id, true);
                } else {
                    self.status = Some(SESSION_CREATED_NOT_OPENED.into());
                }
            }
            AppMsg::SessionOpened { connection, seq, session_id, created, view } => {
                let target = self.finish_target_open(seq);
                // The reply may reach the UI before Lost. End this switch
                // either way so its own target cannot suppress reconciliation.
                let open = self.attach_attempts.complete_open(seq);
                let uncertain = view.as_ref().is_err_and(control::is_outcome_unknown);
                let view = view.ok().filter(Value::is_object).filter(|view| {
                    !matches!(target, Some(OpeningKind::Search(_)))
                        || !self.attachment.newer_announced(&session_id, SessionView::of(view).revision())
                });
                let current = self.accepts(connection);
                if session_id == self.attachment.session() && !created && !self.attachment.is_closed() {
                    if uncertain {
                        self.track_unopened_session(connection, seq, session_id, true);
                    }
                    if let Some(target) = target
                        && (!current || view.is_none())
                    {
                        self.status = Some(target.failure().into());
                    } else if current && (open.wanted() || view.is_some()) {
                        self.on_view_reply(connection, view);
                    }
                    return;
                }
                let Some(view) = view.filter(|_| current && !open.destroyed()) else {
                    if created || open.wanted() || open.interrupted() {
                        self.status = Some(
                            if created {
                                SESSION_CREATED_NOT_OPENED
                            } else {
                                target.map_or(SESSION_NOT_OPENED, OpeningKind::failure)
                            }
                            .into(),
                        );
                    }
                    if !open.destroyed() {
                        self.track_unopened_session(connection, seq, session_id, uncertain);
                    }
                    self.dirty = true;
                    return;
                };
                if !open.wanted() {
                    self.track_unopened_session(connection, seq, session_id, false);
                    return;
                }
                self.show_session(connection, seq, session_id, view);
            }
            AppMsg::SwitchAfterDetachCheck { connection, seq, session_id, attached, choice } => {
                if !self.accepts(connection) {
                    self.finish_target_open(seq);
                    if self.attach_attempts.finish_failed_selection(seq) {
                        self.connection_changed();
                    }
                    return;
                }
                if !self.attach_attempts.resolve_target(seq, &session_id) {
                    return;
                }
                if attached == Some(false) {
                    self.attach_attempts.register_reattach(seq, connection, &session_id);
                    self.open_session_target(connection, seq, session_id, false, choice);
                } else {
                    self.finish_target_open(seq);
                    self.attach_attempts.finish_selection(seq);
                    self.status = Some(DETACH_UNRESOLVED.into());
                }
            }
            AppMsg::AttachmentChecked { connection, seq, session_id, attached } => {
                self.on_attachment_checked(connection, seq, session_id, attached);
            }
            AppMsg::AttachmentDetached { connection, seq, session_id, result } => {
                match self.attach_attempts.detached(seq, &session_id, &result) {
                    Detached::Ignored | Detached::Settled => {}
                    Detached::Recheck => self.reconcile_extra_attachments(),
                    Detached::Failed => {
                        if self.accepts(connection) {
                            self.status = Some(ATTACHMENT_UNCONFIRMED.into());
                        }
                        self.reconcile_extra_attachments();
                    }
                }
                self.navigation_detached(&session_id);
            }
        }
        self.check_resume();
        self.cancel_ineligible_clipboard();
        self.dirty = true;
    }

    fn show_session(&mut self, connection: u64, seq: u64, session_id: String, view: Value) {
        self.finish_script_question(Answer::Cancelled, Some("Session changed"));
        self.cancel_open_for_context_change();
        if let Some(Overlay::Commands { context, .. }) = &mut self.overlay {
            context.connection = None;
        }
        self.attach_attempts.showing(&session_id);
        let previous = self.attachment.show_opened(connection, session_id, view);
        self.settle_pane_availability(connection);
        if previous.id != self.attachment.session() {
            self.pane_sizing.new_attachment();
            self.retire_active_forwards();
            self.clean_retired_forwards();
            match self.attach_attempts.leave_shown(&self.attachment, connection, seq, previous.id, previous.closed) {
                LeftShown::Done => {}
                LeftShown::Reconcile => self.reconcile_extra_attachments(),
                LeftShown::Detach(detach) => self.submit_detach(detach),
            }
        }
        self.reset_panes();
        let client = self.attachment.control().client_on_connection(connection);
        self.pane_sizing.observe_view(client.as_deref(), self.attachment.view());
        rex_core::fs_transfer::reconnect_ready(
            self.attachment.control(),
            connection,
            [self.attachment.session().to_owned()],
        );
        self.display.on_session_replaced_or_closed();
        self.prefix = None;
        self.prev = None;
        self.sync_activity(connection, false);
        self.send_theme();
        if self.attachment.shown_has_newer_announcement() {
            self.refresh_view(connection);
        }
    }

    fn reset_panes(&mut self) {
        self.cancel_rearrangement();
        self.pending_focus = None;
        self.display.layout_changed();
        self.clear_pending_resize();
        self.clear_pending_split();
        self.discard_shell_create();
        self.forget_pointer_targets(|_| true);
        self.pointer_lost();
        self.clipboard.clear_view();
        self.leave_copy_mode();
        self.copy_leader = false;
        self.held_keys.clear();
        self.terminals.reset_session();
        self.bells.clear();
        self.activity.clear();
        self.painted_tabs = StatusTabs::default();
        self.selection = None;
        self.drag = None;
    }

    fn forget_pane(&mut self, block: &str) {
        self.open_pane_closed(block);
        self.forget_pointer_targets(|target| target == block);
        self.clipboard.close_block(block);
        self.terminals.forget(block);
        self.forget_held_keys(block);
    }

    fn on_server_event(&mut self, connection: u64, seq: u64, ev: &Value) -> Option<String> {
        // Events are ordered, including on a socket whose Back was superseded
        // before we could use it. Destruction still ends the displayed session.
        if connection >= self.attachment.generation()
            && ev["type"] == "session_destroyed"
            && ev["payload"]["session_id"] == self.attachment.session()
        {
            return (!self.locally_destroyed(connection)).then(|| "the session was destroyed".into());
        }
        if !self.accepts(connection) {
            return None;
        }
        if ev["type"] != "event_dropped" {
            self.note_repair_event(connection, seq, ev);
        }
        match ev["type"].as_str() {
            Some("event_dropped") => self.recover_dropped_event(connection, seq, ev),
            // A timed-out attach can join after an inventory has already reported it absent.
            Some("session_event") if ev["payload"]["event"]["type"] == "client_connected" => {
                let event = &ev["payload"]["event"]["payload"];
                if let Some(id) = ev["payload"]["session_id"].as_str()
                    && self
                        .attachment
                        .control()
                        .client_on_connection(connection)
                        .is_some_and(|client| event["client_id"] == client)
                    && self.attach_attempts.joined(&self.attachment, connection, id)
                {
                    self.reconcile_extra_attachments();
                }
            }
            Some("session_destroyed") => {
                if let Some(id) = ev["payload"]["session_id"].as_str() {
                    self.attachment.forget_destroyed(id);
                    if let Some(Overlay::Sessions(picker)) = &mut self.overlay {
                        self.dirty |= picker.remove_session(id);
                    }
                    self.attach_attempts.note_destroyed(connection, id);
                }
            }
            // Changes to a session being switched to arrive before its view.
            Some("session_event") if ev["payload"]["event"]["type"] == "session_view_changed" => {
                let session = ev["payload"]["session_id"].as_str().unwrap_or_default();
                let rev = ev["payload"]["event"]["payload"]["revision"].as_u64();
                if self.attachment.note_change(connection, session, rev.unwrap_or(0))
                    || (rev.is_none() && session == self.attachment.session() && !self.attachment.is_closed())
                {
                    self.clipboard.cancel();
                    self.dirty = true;
                    if !self.navigation.pending() {
                        self.refresh_view(connection);
                    }
                }
            }
            Some("session_event") if ev["payload"]["session_id"] == self.attachment.session() => {
                let inner = &ev["payload"]["event"];
                match inner["type"].as_str() {
                    Some("block_event") => self.on_block_event(connection, seq, &inner["payload"]),
                    Some("block_availability_changed") => self.on_block_availability(connection, &inner["payload"]),
                    Some("block_closed") => {
                        if let Some(b) = inner["payload"]["block_id"].as_str() {
                            self.forget_pane_availability(connection, b);
                            self.forget_pane(b);
                            self.activity.close(b);
                            self.forward_block_closed(b);
                            self.dirty = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }

    fn on_block_event(&mut self, connection: u64, seq: u64, ev: &Value) {
        let fields = &ev["payload"];
        match ev["name"].as_str() {
            Some("clipboard_written") => {
                if let Some(text) = self.on_clipboard_written(connection, ev) {
                    self.copy(text);
                }
            }
            Some(name @ ("program_status_changed" | "program_status_removed")) => {
                if self.attachment.accepted_on(connection)
                    && let Some(block) = ev["block_id"].as_str()
                {
                    self.dirty |= self.activity.event(block, name, fields, seq);
                }
            }
            Some("bell") => {
                let Some(block) = ev["block_id"].as_str() else { return };
                let active = self.attachment.raw_view()["active_window_id"].as_str().unwrap_or_default();
                if let Some(id) = self.attachment.view().window_of(block).and_then(|w| w.id())
                    && id != active
                {
                    self.bells.insert(id.to_owned());
                    self.dirty = true;
                }
            }
            Some("desktop_notification") => {
                let (pane, title, body) = desktop_notification(ev);
                if self.notify_throttle.admit(pane, Instant::now()) {
                    host::notify(title, body);
                }
            }
            _ => {}
        }
    }

    fn on_lost(&mut self, why: String) {
        self.status.take_if(|notice| notice == BARE_HTTP_NOTICE);
        self.cancel_rearrangement();
        self.held_keys.clear();
        self.clipboard.clear_view();
        self.retire_active_forwards();
        self.reset_script_questions();
        self.transfer_lost();
        self.cancel_open_for_context_change();
        self.attachment.lost(why);
        self.pointer_lost();
        if matches!(self.overlay, Some(Overlay::Sessions(_))) {
            self.overlay = None;
            self.connection_changed();
        }
        self.clear_pending_resize();
        self.clear_pending_split();
        self.discard_shell_create();
        self.display.on_control_lost();
        self.check_float();
        self.reset_navigation();
        self.attach_attempts.interrupt_selection();
        self.dirty = true;
    }

    fn prepare_control_back(&mut self, connection: u64) {
        self.held_keys.clear();
        self.clipboard.clear_view();
        self.reset_navigation();
        if self.attachment.generation() != connection {
            self.clear_pending_split();
            self.discard_shell_create();
            self.retire_active_forwards();
        }
        self.clean_retired_forwards();
        self.reset_script_questions();
    }

    /// Events sent while disconnected are lost, so the view is read again.
    /// A new client has to attach again and take back the terminals, which
    /// passed to other clients or none while it was gone.
    fn on_back(&mut self, connection: u64, resumed: bool) {
        let Some(recovery) = self.accept_control_back(connection, resumed) else { return };
        if matches!(self.overlay, Some(Overlay::Commands { .. })) {
            self.ensure_server_version();
        }
        // The view still on screen is the authority until another arrives.
        self.settle_pane_availability(connection);
        if matches!(&self.overlay, Some(Overlay::Sessions(picker)) if picker.connection != connection) {
            self.overlay = None;
            if self.status.as_deref() != Some(COMMANDS_NOT_RUN) {
                self.connection_changed();
            }
        }
        if let Some(Overlay::Activity(picker)) = &mut self.overlay {
            picker.restart(self.attachment.endpoint().to_owned(), self.attachment.session().to_owned());
        }
        self.reconcile_extra_attachments();
        self.dirty = true;
        match recovery {
            Recovery::Closed => return,
            Recovery::RefreshView => {
                self.refresh_view(connection);
                return;
            }
            Recovery::Reattach => {}
        }
        // A fresh client cannot establish that its panes are the ones that
        // received the presses, even if their IDs also exist on this server.
        self.forget_pointer_targets(|_| true);
        // What the old client asked of each terminal went with it.
        self.pane_sizing.new_attachment();
        self.terminals.fresh_client_defaults();
        let seq = self.attach_attempts.start_recovery(self.attachment.session());
        self.open_session(connection, seq, self.attachment.session().to_owned(), false);
    }

    fn refresh_view(&mut self, connection: u64) {
        let (ctl, tx, s) =
            (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
        if self.attachment.shown_has_newer_announcement() {
            let Some(read) = self.attachment.begin_refresh() else { return };
            self.display.begin_refresh();
            self.input.invalidate_unaddressed_keys();
            self.tasks.spawn(async move {
                let reply = read.run(&ctl, connection, &s).await;
                let _ = tx.send(AppMsg::Refreshed { connection, session_id: s, reply });
            });
            return;
        }
        self.tasks.spawn(async move {
            let view = read_view(&ctl, connection, &s).await.ok();
            let _ = tx.send(AppMsg::View { connection, session_id: s, view });
        });
    }

    fn on_view_reply(&mut self, connection: u64, view: Option<Value>) {
        if let Some(view) = view.map(session::unwrap_view).filter(Value::is_object) {
            self.on_view(connection, view);
        } else if self.attachment.view_reply_failed(connection) {
            self.dirty = true;
        }
    }

    fn on_view(&mut self, connection: u64, view: Value) {
        let attachment::ViewDecision::Apply(update) =
            self.attachment.consider_view(connection, view, self.navigation.pending())
        else {
            return;
        };
        // A read can beat the corresponding session_view_changed event.
        if !self.display.awaiting_view_paint()
            && let Some(painted) = self.display.painted_focus()
            && Some(painted) != session::focused_block(update.raw_view()).as_deref()
        {
            self.display.begin_refresh();
            self.input.invalidate_unaddressed_keys();
        }
        let terminals: HashSet<_> = session::blocks(update.raw_view())
            .filter(|block| session::is_terminal(block))
            .filter_map(|block| block["block_id"].as_str())
            .collect();
        self.terminals.retain_terminals(&terminals);
        self.held_keys.retain(
            |_, press| !matches!(press, KeyPress::Terminal { block, .. } if !terminals.contains(block.as_str())),
        );
        if update.layout_changed() {
            self.display.layout_changed();
        }
        self.forget_pointer_targets(|block| !terminals.contains(block));
        let effects = self.attachment.apply_view(update);
        self.pending_focus = None;
        self.settle_pane_availability(connection);
        self.cancel_ineligible_clipboard();
        self.check_recovered_mouse_modes();
        self.check_resume();
        self.sync_activity(connection, effects.recovered);
        if effects.recovered {
            rex_core::fs_transfer::reconnect_ready(
                self.attachment.control(),
                connection,
                [self.attachment.session().to_owned()],
            );
            // Even an unchanged view must reach the screen before creates can use it.
            self.prev = None;
        }
        let client = self.attachment.control().client_on_connection(connection);
        self.pane_sizing.observe_view(client.as_deref(), self.attachment.view());
        self.send_theme();
        self.dirty = true;
        if effects.reread {
            self.refresh_view(connection);
        }
    }

    fn sync_activity(&mut self, connection: u64, recovered: bool) {
        for (block, read) in self.activity.sync(self.attachment.view(), recovered) {
            self.read_activity_status(connection, block, read);
        }
    }

    fn read_activity_status(&mut self, connection: u64, block: String, read: u64) {
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        let session = self.attachment.session().to_owned();
        self.tasks.spawn(async move {
            let sample = activity::read_status(&ctl, connection, &session, &block, Duration::from_secs(15)).await;
            let _ = tx.send(AppMsg::ProgramStatus { connection, block, read, sample });
        });
    }

    fn blocks(&self) -> impl Iterator<Item = &Value> {
        session::blocks(self.attachment.raw_view())
    }

    /// A multiplexer can send its device attributes before relaying the host's
    /// background. Accept that missing color without extending negotiation.
    fn accept_startup_background(&mut self, body: &str) {
        if self.startup_background_until.is_some_and(|until| Instant::now() < until)
            && body.starts_with("11;")
            && let Some(mut theme) = host::theme_from(std::iter::once(body))
        {
            self.startup_background_until = None;
            if let Some(current) = &self.theme {
                let background = theme["background"].take();
                theme.clone_from(current);
                theme["background"] = background;
            }
            self.update_theme(Some(theme));
        }
    }

    /// Asks the host terminal for its colors again. Focus can come and go
    /// quickly, so unless `now`, a recent answer stands.
    fn ask_theme(&mut self, now: bool) {
        let elapsed = self.theme_checked.elapsed();
        // A query that never got its answer stops blocking new ones.
        let pending = self.theme_replies.is_some() && elapsed < THEME_ANSWER;
        if pending {
            self.theme_again |= now;
            return;
        }
        if !now && elapsed < THEME_RECHECK {
            return;
        }
        host::send_color_query();
        self.theme_replies = Some(Vec::new());
        self.theme_checked = Instant::now();
    }

    /// Replaces the colors given to the terminals when the host's changed.
    /// No answer keeps the ones they have.
    fn update_theme(&mut self, theme: Option<Value>) {
        if theme.is_some() && theme != self.theme {
            self.theme = theme;
            self.terminals.theme_changed();
            self.send_theme();
        }
    }

    /// Gives each terminal the host's colors, so a program that asks for the
    /// background, as editors do to pick light or dark colors, gets this
    /// terminal's. The server applies them while this client owns the block.
    fn send_theme(&mut self) {
        let Some(theme) = &self.theme else { return };
        let new: Vec<String> = self
            .blocks()
            .filter(|b| session::is_terminal(b))
            .filter_map(|b| b["block_id"].as_str())
            .filter(|b| self.terminals.needs_theme(b))
            .map(str::to_owned)
            .collect();
        for block in new {
            self.attachment.control().send(
                "block.method",
                json!({"session_id": self.attachment.session(), "block_id": block, "method": "set_theme", "args": theme}),
            );
            self.terminals.theme_attempted(block);
        }
    }

    fn on_data(&mut self, data: QueuedData) {
        if !self.terminals.accepts_data(&data) {
            return;
        }
        match &data.message {
            DataMsg::Open { block, .. } => {
                if self.copy_mode.as_ref().is_some_and(|copy| copy.mode.block == *block) {
                    self.leave_copy_mode();
                }
                if self.terminals.pane(block).is_some() {
                    self.forget_pointer_targets(|target| target == block);
                }
            }
            DataMsg::Chunk { .. } => {}
            DataMsg::Closed { block, why } => {
                self.forget_pointer_targets(|target| target == block);
                if why == rex_core::data::BLOCK_CLOSED {
                    // Undo Close can restore the same pane ID before the next view arrives.
                    self.forget_held_keys(block);
                    let (ctl, tx, session) =
                        (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
                    let (connection, block, stream) = (self.attachment.generation(), block.clone(), data.generation);
                    self.tasks.spawn(async move {
                        if let Ok(view) = read_view(&ctl, connection, &session).await {
                            let _ = tx.send(AppMsg::ClosedStreamView { connection, block, stream, view });
                        }
                    });
                }
            }
        }
        match self.terminals.apply_data(data, |block| self.clipboard.reopen_block(block)) {
            Ok(Some(block)) => self.check_mouse_mode(&block),
            Ok(None) => {}
            Err(e) => self.status = Some(format!("{e:#}")),
        }
        self.check_copy_mode();
        self.dirty = true;
    }

    fn is_terminal(&self, block: &str) -> bool {
        self.attachment.view().block(block).is_some_and(|b| session::is_terminal(b.raw()))
    }

    fn ensure_stream(&mut self, block: &str) {
        self.terminals.ensure_terminal(
            block,
            self.is_terminal(block),
            terminal_start(&self.attachment, &self.data_tx, block),
        );
    }

    fn view_has_no_windows(&self) -> bool {
        let view = self.attachment.view();
        match view.raw().get("windows") {
            Some(windows) => windows.as_array().is_some_and(Vec::is_empty),
            // Rex omits the empty list. A partial view without a list is not enough.
            None => {
                view.session_id() == Some(self.attachment.session())
                    && view.raw()["revision"].is_u64()
                    && view.raw()["active_window_id"].is_null()
            }
        }
    }

    fn render(&mut self, rich_output: bool, synchronized: bool) -> Result<()> {
        self.render_frame(&mut stdout(), rich_output, synchronized)
    }

    #[cfg(test)]
    fn render_to(&mut self, out: &mut impl Write) -> Result<()> {
        self.render_frame(out, false, false)
    }

    fn render_frame(&mut self, out: &mut impl Write, rich_output: bool, synchronized: bool) -> Result<()> {
        self.check_copy_mode();
        self.check_float();
        self.check_ports();
        self.dirty = false;
        let (w, h) = self.size;
        if w == 0 || h == 0 {
            self.clipboard.clear_view();
            return Ok(());
        }
        if let Some(active) = self.attachment.raw_view()["active_window_id"].as_str() {
            self.bells.remove(active);
        }
        let mut f = Frame::new(w, h);
        let area = self.pane_area();
        let focused = self.focused_block();
        let placement = self.active_window().map(|win| place_window(win, area)).unwrap_or_default();

        draw_window(&mut f, &placement, area, focused.as_deref(), |block, rect, f| {
            self.render_pane(block, rect, f, focused.as_deref() == Some(block), rich_output);
        });
        if self.attachment.is_closed() {
            ui::placeholder(
                &mut f,
                area,
                "Session closed",
                &format!(
                    "{} to undo · {} for sessions",
                    self.bindings.shortcut(Command::UndoClose),
                    self.bindings.shortcut(Command::Sessions),
                ),
            );
        } else if self.current_input_view().is_some()
            && !self.navigation.pending()
            && !self.attachment.shown_has_newer_announcement()
            && self.view_has_no_windows()
        {
            ui::placeholder(
                &mut f,
                area,
                "No windows in this session",
                &format!(
                    "{} for a new window · {} for sessions",
                    self.bindings.shortcut(Command::NewWindow),
                    self.bindings.shortcut(Command::Sessions),
                ),
            );
        }
        let tabs = if h > 1 { self.draw_status(&mut f, h - 1) } else { StatusTabs::default() };
        let connection = self.accepts(self.attachment.generation()).then_some(self.attachment.generation());
        let server_info = self.server_info_line();
        let mut confirm_visible = false;
        let mut ports_target = None;
        match &mut self.overlay {
            Some(Overlay::Commands { menu, .. }) => menu.draw(&mut f, area, &self.bindings, &server_info),
            Some(Overlay::PanePicker(picker)) => picker.draw(&mut f, area),
            Some(Overlay::ConfirmPaste(confirm)) => confirm_visible = confirm.draw(&mut f, area),
            Some(Overlay::CloseSession(confirm)) => {
                confirm_visible = closing::draw_confirm_session(&mut f, area, confirm)
            }
            Some(Overlay::Sessions(picker)) => {
                picker.draw(&mut f, area, self.attachment.view(), self.attachment.session())
            }
            Some(Overlay::Activity(picker)) => {
                f.cursor = None;
                picker.draw(&mut f, area, connection, self.attachment.session());
            }
            Some(Overlay::Ports(picker)) => {
                if picker.draw(&mut f, area, &self.forwarding) {
                    ports_target = Some(picker.input_target());
                }
            }
            Some(Overlay::Resume(view)) => {
                // A newer session view may have moved focus while the lookup was in flight.
                let awaiting_view = self.attachment.newer_announced(&view.session, self.attachment.revision());
                draw_resume(&mut f, area, view, awaiting_view);
            }
            Some(Overlay::Transfer(panel)) => panel.draw(&mut f, area, &self.transfer, self.attachment.endpoint()),
            _ => {}
        }

        let open_offer = self.draw_open_offer(&mut f, area);
        if let Some(picker) = &self.host_picker {
            picker.draw(&mut f, area, self.attachment.endpoint(), self.attachment.control().resolved_fallback());
        }
        self.script_questions.draw(&mut f);
        f.draw(self.prev.as_ref(), out, rich_output, synchronized)?;
        if let Some(picker) = &mut self.host_picker {
            picker.mark_painted(w >= 10 && area.h >= 3);
        }
        self.painted_tabs = tabs;
        self.prev = Some(f);
        self.placement = placement;
        self.navigation.painted(self.attachment.raw_view(), self.attachment.session());
        let displayed = if self.attachment.is_closed() { connection } else { self.current_input_view() };
        self.display.frame_drawn(displayed, self.attachment.revision());
        let focused = focused.filter(|block| self.placement.panes().any(|(id, _)| id == block));
        if displayed.is_some() {
            self.display.refreshed_view_drawn(focused.as_deref(), !self.attachment.shown_has_newer_announcement());
        }
        self.finish_painted_split();
        self.finish_painted_shell_create();
        self.clipboard.painted_block = focused;
        self.cancel_ineligible_clipboard();
        if self.display.displayed().is_some()
            && self.overlay.is_none()
            && self.host_picker.is_none()
            && let Some(active) = self.attachment.view().active_window()
        {
            self.activity.see(active);
        }
        let painted = match &self.overlay {
            Some(Overlay::Transfer(panel)) if !panel.can_confirm() => None,
            Some(Overlay::Activity(_)) => connection,
            _ => self.display.displayed(),
        };
        let connection = painted.filter(|&connection| self.accepts(connection));
        let target = if let Some(stamp) = self.script_questions.open_stamp() {
            InputTarget::ScriptQuestion(stamp)
        } else if let Some(Overlay::PanePicker(picker)) = &self.overlay {
            picker.input_target()
        } else if let Some(Overlay::ConfirmPaste(confirm)) = &self.overlay {
            if confirm_visible && connection.is_some() {
                InputTarget::ConfirmPaste(confirm.id)
            } else {
                InputTarget::Pane(None)
            }
        } else if let Some(Overlay::CloseSession(confirm)) = &self.overlay {
            if confirm_visible && connection.is_some() {
                InputTarget::CloseSession(confirm.id)
            } else {
                InputTarget::Pane(None)
            }
        } else if let Some(Overlay::Sessions(picker)) = &self.overlay {
            let connection = (picker.visible() && self.accepts(picker.connection)).then_some(picker.connection);
            InputTarget::SessionPicker { id: picker.id, paint: picker.paint, connection }
        } else if let Some(Overlay::Prompt { kind: PromptKind::NewSession { picker, connection }, .. }) = &self.overlay
        {
            if h > 1 && self.accepts(*connection) {
                InputTarget::NewSessionPrompt { picker: *picker, connection: *connection }
            } else {
                InputTarget::Pane(None)
            }
        } else if let Some(Overlay::TargetOpening { kind: OpeningKind::Search(picker), .. }) = &self.overlay {
            InputTarget::SessionPicker { id: *picker, paint: 0, connection: None }
        } else if let (Some(connection), Some(offer)) = (connection, open_offer) {
            InputTarget::OpenReview { connection, offer }
        } else if let Some(connection) = connection.filter(|_| {
            !self.attachment.is_closed()
                && matches!(self.overlay, None | Some(Overlay::Open | Overlay::Commands { .. }))
                && self.host_picker.is_none()
                && self.copy_mode.is_none()
        }) {
            InputTarget::Layout { connection, epoch: self.display.epoch() }
        } else {
            ports_target.unwrap_or(InputTarget::Pane(connection))
        };
        self.display.publish_target(target)?;
        Ok(())
    }

    fn render_pane(&mut self, block: &str, rect: Rect, f: &mut Frame, focused: bool, forward_links: bool) {
        if let Some(b) = self.attachment.view().block(block)
            && !session::is_terminal(b.raw())
        {
            let kind = b.raw()["flavor"].as_str().unwrap_or_default();
            let p = rex_core::block_view::Interface::of_row(b.raw())
                .presentation(session::custom_block_label(self.attachment.raw_view(), block));
            if let Some(availability) = self.pane_availability(block) {
                ui::unavailable(f, rect, &p.title, &availability.details(false));
                return;
            }
            let text = p.placeholder.unwrap_or_else(|| rex_core::block_view::unavailable(kind));
            ui::placeholder(f, rect, &p.title, &text);
            return;
        }
        let unavailable = self.pane_availability(block);
        self.ensure_stream(block);
        self.request_size(block, rect);
        let pending = Cell { fg: Color::DarkGrey, ..Cell::default() };
        let surface = self.terminals.surface(block);
        if let Some(availability) = unavailable.as_ref().filter(|_| surface.as_ref().is_none_or(|s| !s.pane().ready()))
        {
            ui::unavailable(f, rect, "", &availability.details(true));
            return;
        }
        let Some(mut surface) = surface else {
            f.put_clipped(rect.x, rect.y, rect.w, "connecting…", &pending);
            return;
        };
        if !surface.pane().ready() {
            let msg = surface.pane().error.as_deref().unwrap_or("loading…");
            f.put_clipped(rect.x, rect.y, rect.w, msg, &pending);
            return;
        }
        let cursor = surface.draw(f, rect, forward_links);
        if let Some(copy) = &mut self.copy_mode
            && copy.mode.block == *block
        {
            surface.draw_copy(copy, f, rect);
            self.dirty |= copy.mode.search_busy();
            // Pane badges must not cover a search hit or the copy cursor.
            return;
        }
        if focused && unavailable.is_none() {
            f.cursor = cursor;
        }
        let badge = |f: &mut Frame, y: u16, note: &str| {
            let offset = rect.w.saturating_sub(note.chars().count() as u16);
            let style = Cell { fg: Color::Black, bg: Color::Yellow, ..Cell::default() };
            let badge = Rect { x: rect.x + offset, y, w: rect.w - offset, h: 1 };
            ui::fill(f, badge, style.bg);
            f.put_clipped(badge.x, y, badge.w, note, &style);
        };
        let pane = surface.pane();
        if let Some(availability) = &unavailable {
            let note = format!("{}: {}", rex_core::availability::HEADING, availability.reason_sentence());
            badge(f, rect.y, &format!(" {} ", ui::truncate(&note, rect.w.saturating_sub(2) as usize)));
        } else if let Some(code) = pane.exit_code {
            badge(f, rect.y, &format!(" exited {code} "));
        } else if let Some(why) = &pane.error {
            badge(f, rect.y, &format!(" {} ", ui::truncate(why, rect.w.saturating_sub(2) as usize)));
        }
        if let Some((above, history)) = pane.scrolled() {
            badge(f, rect.y + rect.h - 1, &format!(" ↑ {above} of {history} "));
        }
    }

    fn request_size(&mut self, block: &str, r: Rect) {
        // A resize calls the block, which can't take one while unavailable; the next layout offers it again.
        if self.pane_availability(block).is_some() {
            return;
        }
        let Some(connection) = self.current_input_view() else { return };
        let ctl = self.attachment.control();
        let view = self.attachment.view();
        if self.attachment.is_closed()
            || self.attachment.shown_has_newer_announcement()
            || !self.terminals.attempt_size(connection, block, (r.w, r.h), || {
                self.pane_sizing.needs_claim(ctl.client_on_connection(connection).as_deref(), view, block)
            })
        {
            return;
        }
        let args = json!({"columns": r.w, "rows": r.h});
        if let Some(reconcile) = self.pane_sizing.resize(ctl, connection, view, self.attachment.session(), block, args)
        {
            let (tx, session_id) = (self.msg_tx.clone(), self.attachment.session().to_owned());
            self.tasks.spawn(async move {
                if let Some(view) = reconcile.await {
                    let _ = tx.send(AppMsg::View { connection, session_id, view: Some(view) });
                }
            });
        }
    }

    /// A window's name: the label the user gave it, or else the title of the
    /// program in its focused pane.
    fn window_name(&self, w: &Value, index: usize) -> String {
        if !ui::has_default_label(w)
            && let Some(l) = w["label"].as_str()
        {
            return l.replace(char::is_control, " ");
        }
        w["focused_block_id"]
            .as_str()
            .and_then(|b| self.terminals.pane(b))
            .and_then(Pane::title)
            .map_or_else(|| (index + 1).to_string(), |title| title.replace(char::is_control, " "))
    }

    /// Lays out the status line's session name and window tabs.
    fn status_tabs(&self, width: u16) -> StatusTabs {
        let label = self.attachment.raw_view()["label"].as_str().unwrap_or("rex");
        let view = self.attachment.view();
        let active = view.active_window_id();
        let windows = view.windows().enumerate().map(|(i, window)| {
            let id = window.id().unwrap_or_default();
            Tab {
                id,
                name: self.window_name(window.raw(), i),
                bell: self.bells.contains(id),
                status: if self.attachment.has_view_stamp() {
                    self.activity.window_status(window, Some(id) == active)
                } else {
                    Default::default()
                },
            }
        });
        StatusTabs::layout(width, self.host_name.as_deref(), label, windows, active)
    }

    fn priority_notice(&self) -> Option<&str> {
        if self.attachment.shown_has_newer_announcement() && !self.navigation.pending() && self.display.slow_refresh() {
            return Some(if self.attachment.refresh_stalled() {
                "Input paused. Could not refresh. Reopen the session."
            } else {
                "Input paused. Refreshing the session…"
            });
        }
        let actionable = |status: &str| {
            matches!(
                status,
                CONNECTION_CHANGED
                    | COMMANDS_NOT_RUN
                    | SESSION_CREATED_NOT_OPENED
                    | SESSION_NOT_OPENED
                    | ACTIVITY_NOT_OPENED
                    | SESSION_NOT_REOPENED
                    | DETACH_UNRESOLVED
                    | ATTACHMENT_UNCONFIRMED
                    | closing::CLOSE_UNCONFIRMED
                    | closing::UNDO_UNCONFIRMED
                    | KEY_NOT_SENT
                    | KEY_UNCONFIRMED
                    | PASTE_NOT_SENT
            )
        };
        let status = match self.status.as_deref() {
            Some(status) if actionable(status) => Some(status),
            _ if self.attachment.reopen_failed() => Some(SESSION_NOT_REOPENED),
            status => status,
        };
        let status = status.filter(|status| {
            (actionable(status) || self.attachment.offline_reason().is_none())
                && self.prefix.is_none()
                && !self.copy_leader
        })?;
        Some(if status == KEY_NOT_SENT && self.attachment.reopen_failed() {
            KEY_SESSION_NOT_REOPENED
        } else if status == KEY_NOT_SENT && !self.attachment.is_closed() && self.current_input_view().is_some() {
            KEY_INPUT_RESTORED
        } else if status == COMMANDS_NOT_RUN && self.attachment.offline_reason().is_some() {
            "Reconnecting. Commands not run."
        } else {
            status
        })
    }

    fn draw_status(&self, f: &mut Frame, y: u16) -> StatusTabs {
        let bar = Color::Rgb { r: 0x30, g: 0x30, b: 0x38 };
        let paste_notice = self.paste_refused_until.map(|_| "Paste rejected (1 MiB limit)");
        for x in 0..f.cols {
            f.set(x, y, Cell { text: " ".into(), fg: Color::Reset, bg: bar, ..Cell::default() });
        }
        if let Some(Overlay::Prompt { kind, text }) = &self.overlay {
            let x = f.put_str(0, y, &format!(" {} ", kind.title()), Color::Black, Color::Cyan, frame::BOLD);
            let end = f.put_str(x + 1, y, text, Color::White, bar, 0);
            if let Some(notice) = paste_notice {
                draw_status_message(f, y, end, notice, Color::Grey, bar);
            } else {
                f.put_str(end.max(x + 1) + 2, y, "enter to save · esc to cancel", Color::Grey, bar, 0);
            }
            f.cursor = Some(CursorState { x: end.min(f.cols - 1), y, style: SetCursorStyle::SteadyBar });
            return StatusTabs::default();
        }
        if matches!(self.overlay, Some(Overlay::Float(_))) {
            self.draw_float_status(f, y, bar);
            return StatusTabs::default();
        }
        if let Some(copy) = &self.copy_mode {
            let label = copy.mode.label();
            let end = if copy.mode.prompt.is_some() {
                f.put_str(0, y, " COPY ", Color::Black, Color::Cyan, frame::BOLD);
                f.put_str(6, y, &label, Color::White, bar, 0)
            } else {
                f.put_str(0, y, &format!(" {label} "), Color::Black, Color::Cyan, frame::BOLD)
            };
            if let Some(notice) = paste_notice {
                draw_status_message(f, y, end, notice, Color::Grey, bar);
            }
            return StatusTabs::default();
        }
        let mut tabs = self.status_tabs(f.cols);
        let opening = self.opening_shell_notice();
        let priority = opening.or_else(|| self.priority_notice());
        // A pending reconnect refusal and a failed reopen still need their recovery instructions.
        let paste_notice = paste_notice
            .filter(|_| !matches!(priority, Some(KEY_NOT_SENT | SESSION_NOT_REOPENED | KEY_SESSION_NOT_REOPENED)));
        let shared_notice = match (paste_notice, priority) {
            (Some(paste), Some(KEY_UNCONFIRMED)) => Some(format!("{KEY_UNCONFIRMED_SHORT} · {paste}")),
            (Some(paste), Some(KEY_INPUT_RESTORED)) => Some(format!("{paste} · {KEY_INPUT_RESTORED}")),
            _ => None,
        };
        let notice =
            shared_notice.as_deref().filter(|text| columns(text) + 2 < usize::from(f.cols)).or_else(|| {
                match (paste_notice, priority) {
                    (Some(_), Some(KEY_UNCONFIRMED)) => Some(KEY_UNCONFIRMED_SHORT),
                    _ => paste_notice.or(priority),
                }
            });
        let recovery = notice
            .filter(|n| matches!(*n, SESSION_NOT_REOPENED | KEY_SESSION_NOT_REOPENED))
            .map(|n| format!("{n} Press {} for the session list.", self.bindings.shortcut(Command::Sessions)));
        let notice = recovery.as_deref().or(notice);
        let status_available =
            self.host_picker.is_none() && self.attachment.offline_reason().is_none() && !self.copy_leader;
        let show_status = status_available && self.overlay.is_none();
        let show_question = paste_notice.is_none()
            && (show_status || (status_available && matches!(self.overlay, Some(Overlay::Commands { .. }))));
        let question_text = (show_question && self.script_questions.waiting()).then(|| {
            if self.prefix.is_some() {
                format!(" {} · Open script question ", self.bindings.primary_label(Command::ScriptQuestion))
            } else {
                format!("Script question · {}", self.bindings.shortcut(Command::ScriptQuestion))
            }
        });
        let question = question_text.as_deref();
        let show_idle_notice = show_status && self.prefix.is_none() && question.is_none() && notice.is_none();
        let link = if show_idle_notice { self.open_offer_notice() } else { None };
        let transfer = if show_idle_notice && link.is_none() {
            self.transfer
                .summary()
                .map(|summary| format!("{summary} · {}", self.bindings.shortcut(Command::TransferStatus)))
        } else {
            None
        };
        let notice = notice.or(link.as_deref()).or(transfer.as_deref());
        let help =
            (show_idle_notice && notice.is_none()).then(|| format!(" {} help ", self.bindings.shortcut(Command::Help)));
        let notice_width = notice.map(columns);
        let question_width = question.map(columns);
        let combined_width = notice_width
            .zip(question_width)
            .map(|(notice, question)| notice + question + 2)
            .filter(|&width| width <= usize::from(f.cols));
        if let Some(width) = combined_width
            .or(notice_width)
            .or(question_width)
            .or_else(|| help.as_deref().map(columns))
            .filter(|&width| !tabs.fits_notice(f.cols, width))
        {
            let room = usize::from(f.cols).saturating_sub(width + 3);
            if room >= 10 {
                tabs = self.status_tabs(room as u16);
            }
        }
        let combined_start = combined_width.map(|width| {
            if tabs.fits_notice(f.cols, width) {
                f.cols - width as u16
            } else {
                tabs = StatusTabs::default();
                1
            }
        });
        let notice_style = Cell { fg: Color::Grey, bg: bar, ..Cell::default() };
        if let Some((notice, width)) = notice.zip(notice_width)
            && combined_start.is_none()
            && !tabs.fits_notice(f.cols, width)
        {
            // Don't hide the recovery instruction behind a long list of tabs.
            let short_recovery;
            let text = if usize::from(f.cols) > width {
                notice
            } else if recovery.is_some() {
                let shortcut = self.bindings.shortcut(Command::Sessions);
                short_recovery = if self.status.as_deref() == Some(KEY_NOT_SENT) {
                    format!("Key not sent. {shortcut} for sessions.")
                } else {
                    format!("Open sessions with {shortcut}.")
                };
                &short_recovery
            } else {
                match notice {
                    CONNECTION_CHANGED => "Connection changed. Try again.",
                    SESSION_NOT_OPENED => "Could not open session.",
                    ATTACHMENT_UNCONFIRMED => "Extra session may be attached.",
                    DETACH_UNRESOLVED => "Reopen rex-tui to switch.",
                    SESSION_CREATED_NOT_OPENED => "Session created. Check the list.",
                    _ => notice,
                }
            };
            f.put_clipped(1, y, f.cols.saturating_sub(1), text, &notice_style);
            return StatusTabs::default();
        }
        if let Some((question, width)) = question.zip(question_width)
            && notice.is_none()
            && !tabs.fits_notice(f.cols, width)
        {
            f.put_clipped(0, y, f.cols, question, &Cell { fg: Color::Cyan, bg: bar, ..Cell::default() });
            return StatusTabs::default();
        }
        f.put_clipped(
            0,
            y,
            tabs.session_end,
            &tabs.session,
            &Cell { fg: Color::Black, bg: Color::Cyan, attrs: frame::BOLD, ..Cell::default() },
        );
        for tab in &tabs.windows {
            let (fg, bg, attrs) = if tab.active {
                (Color::White, Color::Rgb { r: 0x50, g: 0x50, b: 0x60 }, frame::BOLD)
            } else if tab.bell {
                (Color::Yellow, bar, frame::BOLD)
            } else {
                (Color::Grey, bar, 0)
            };
            f.put_clipped(
                tab.span.start,
                y,
                tab.span.end - tab.span.start,
                &tab.text,
                &Cell { fg, bg, attrs, ..Cell::default() },
            );
        }
        if let Some((question, question_width)) = question.zip(question_width) {
            if let Some((x, (notice, notice_width))) = combined_start.zip(notice.zip(notice_width)) {
                f.put_clipped(x, y, notice_width as u16, notice, &notice_style);
                f.put_clipped(
                    x + notice_width as u16 + 1,
                    y,
                    question_width as u16,
                    question,
                    &Cell { fg: Color::Black, bg: Color::Cyan, ..Cell::default() },
                );
                return tabs;
            }
            if notice.is_none() {
                draw_status_message(f, y, tabs.end(), question, Color::Black, Color::Cyan);
                return tabs;
            }
        }
        let right = if let Some(notice) = notice.filter(|_| paste_notice.is_some()) {
            format!(" {notice} ")
        } else if let Some(opening) = opening {
            if self.prefix.is_some() {
                format!(" {opening} · {} … ", self.bindings.prefix_label())
            } else {
                format!(" {opening} ")
            }
        } else if self.copy_leader {
            " ^⇧space … [ copy mode ".to_owned()
        } else if self.prefix.is_some() {
            format!(" {} … ", self.bindings.prefix_label())
        } else if let Some(Overlay::TargetOpening { kind, .. }) = self.overlay {
            match kind {
                OpeningKind::Activity => " Opening activity pane… ".into(),
                OpeningKind::Search(_) => " Opening target… ".into(),
            }
        } else if self.navigation.pending() {
            " Navigating… ".into()
        } else if let Some(notice) = notice {
            format!(" {notice} ")
        } else if let Some(why) = self.attachment.offline_reason() {
            format!(" reconnecting: {} ", ui::truncate(why, 48))
        } else if let Some(s) = &self.status {
            format!(" {s} ")
        } else {
            help.unwrap_or_default()
        };
        let (fg, bg) = if self.prefix.is_some() {
            (Color::Black, Color::Yellow)
        } else if self.attachment.offline_reason().is_some() {
            (Color::White, Color::DarkRed)
        } else {
            (Color::Grey, bar)
        };
        draw_status_message(f, y, tabs.end(), &right, fg, bg);
        tabs
    }
}

fn resume_lines(records: &[Record]) -> Vec<String> {
    if records.is_empty() {
        return vec!["No saved program records".into()];
    }
    let mut lines = Vec::new();
    for record in records {
        lines.push(record.program.as_deref().unwrap_or("Unnamed program").into());
        let source = match record.source {
            Source::Detected => "Detected",
            Source::Reported => "Reported",
            Source::NotSupplied => "Source not supplied",
            Source::Other => "Source unavailable",
        };
        let chosen = if record.chosen { " · Chosen" } else { "" };
        let trust = if record.trusted { "Trusted" } else { "Not trusted" };
        let reason = if record.trusted {
            ""
        } else {
            match record.refusal {
                Some(Refusal::ExtraArgument) => " — Extra argument",
                Some(Refusal::WordExcepted) => " — Excluded word",
                Some(Refusal::FlagsDiffer) => " — Flags differ",
                Some(Refusal::FlagNotListed) => " — Flag not listed",
                Some(Refusal::NoRule) => " — No rule",
                Some(Refusal::Wrapped) => " — Wrapped command",
                Some(Refusal::ProgramDiffers) => " — Program differs",
                Some(Refusal::FlagValue) => " — Flag value differs",
                Some(Refusal::DirNotAllowed) => " — Folder not allowed",
                Some(Refusal::LaunchUnreadable) => " — Launch command unavailable",
                Some(Refusal::ConfigIncomplete) => " — Rule is incomplete",
                None | Some(Refusal::Other) => " — Reason unavailable",
            }
        };
        lines.push(format!("  {source}{chosen} · {trust}{reason}"));
        if let Some(time) = &record.reported_at {
            lines.push(format!("  Recorded: {time}"));
        }
        lines.push(String::new());
    }
    lines
}

fn resume_wrapped_lines(lines: &[String], width: u16) -> Vec<String> {
    lines.iter().flat_map(|line| script_questions::wrapped(line, width, usize::MAX)).collect()
}

fn resume_rect(area: Rect) -> Option<Rect> {
    let w = area.w.min(78);
    let h = area.h.min(18);
    (w >= 10 && h >= 3).then_some(Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h })
}

impl ResumeView {
    fn scroll_limit(&self, area: Rect) -> Option<usize> {
        let r = resume_rect(area)?;
        Some(resume_wrapped_lines(&self.lines, r.w - 2).len().saturating_sub(usize::from(r.h - 2)))
    }
}

fn draw_resume(f: &mut Frame, area: Rect, view: &ResumeView, awaiting_view: bool) {
    let Some(r @ Rect { w, h, .. }) = resume_rect(area) else { return };
    let bg = Color::Rgb { r: 0x20, g: 0x20, b: 0x28 };
    ui::fill(f, r, bg);
    ui::draw_box(f, r, "", &Cell { text: String::new(), fg: Color::Cyan, bg, ..Cell::default() });
    f.put_clipped(
        r.x + 2,
        r.y,
        w - 4,
        " Program Resume ",
        &Cell { fg: Color::Cyan, bg, attrs: frame::BOLD, ..Cell::default() },
    );
    let body = Cell { fg: Color::White, bg, ..Cell::default() };
    if awaiting_view {
        f.put_clipped(r.x + 1, r.y + 1, w - 2, "Waiting for updated pane…", &body);
    } else {
        let lines = resume_wrapped_lines(&view.lines, w - 2);
        for (i, line) in lines.iter().skip(view.scroll).take(usize::from(h - 2)).enumerate() {
            f.put_clipped(r.x + 1, r.y + 1 + i as u16, w - 2, line, &body);
        }
    }
    f.put_clipped(
        r.x + 2,
        r.y + h - 1,
        w - 4,
        " ↑/↓ scroll · esc close ",
        &Cell { fg: Color::Grey, bg, ..Cell::default() },
    );
}

fn pane_point(r: Rect, x: u16, y: u16) -> PanePoint {
    PanePoint { x: i32::from(x) - i32::from(r.x), y: i32::from(y) - i32::from(r.y), at_top: r.y == 0 }
}

/// Prints the server's sessions with how many windows each has.
pub async fn list(server: &str) -> Result<()> {
    let (ctl, _events) = Control::connect(server).await.context("connecting to the Rex server")?;
    // Both subscriptions make views available without joining any session.
    let sessions = match ctl.call("session.attach_all", json!({"event_scope": "session"})).await {
        Ok(_) => list_sessions(&ctl).await,
        Err(e) if control::is_method_unavailable(&e) => session::bootstrap(&ctl).await.map(|(sessions, _)| sessions),
        Err(e) => Err(e),
    }
    .map_err(|e| {
        if control::is_outcome_unknown(&e) {
            e
        } else if control::rpc_error_code(&e).is_some() {
            anyhow::anyhow!("Rex refused the session listing request")
        } else {
            anyhow::anyhow!("Could not list sessions. Check the host and try again.")
        }
    })?;
    if sessions.is_empty() {
        println!("no sessions");
    }
    let mut rows = Vec::with_capacity(sessions.len());
    for s in &sessions {
        let view = ctl.call("session.view", json!({"session_id": s.id})).await.unwrap_or_default();
        let view = if view.get("view").is_some() { &view["view"] } else { &view };
        let n = view["windows"].as_array().map_or(0, Vec::len);
        let windows = if n == 1 { "1 window".to_owned() } else { format!("{n} windows") };
        rows.push((listing_text(&s.label), windows, listing_text(&s.id)));
    }
    let label_column = rows.iter().map(|(label, ..)| label.width()).max().unwrap_or(0).min(LIST_LABEL_COLUMNS);
    for (label, windows, id) in rows {
        let pad = " ".repeat(label_column.saturating_sub(label.width()));
        println!("{label}{pad}  {windows:<10}  {id}");
    }
    ctl.close();
    Ok(())
}

/// The widest label column the plain listing pads to, so one outlying name
/// doesn't push every other row across the terminal.
const LIST_LABEL_COLUMNS: usize = 40;

/// A server string as one line of terminal text: anything a terminal would
/// carry out rather than show, such as a control character or a bidi override,
/// becomes a visible escape, so a label can't split the row or move the cursor.
fn listing_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\\' {
            out.push_str("\\\\");
        } else if display_text::safe_character(c) {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        }
    }
    out
}

#[cfg(test)]
mod pending_create_tests;
#[cfg(test)]
mod shell_source_tests;
#[cfg(test)]
pub(crate) mod test_peer;

#[cfg(test)]
mod paste_reconnect_tests;
#[cfg(test)]
mod resize_resume_tests;

#[cfg(test)]
mod terminal_key_tests;
#[cfg(test)]
mod text_input_tests;

#[cfg(test)]
fn snapshot_chunk(app: &mut App, generation: u64, block: &str, terminal: &ghostty_vt::Terminal) {
    let bytes = ghostty_vt::snapshot::encode(terminal).unwrap().to_vec();
    data_chunk(app, generation, block, bytes);
}

#[cfg(test)]
fn data_chunk(app: &mut App, generation: u64, block: &str, bytes: impl Into<Vec<u8>>) {
    app.on_data(QueuedData { generation, message: DataMsg::Chunk { block: block.into(), bytes: bytes.into() } });
}

#[cfg(test)]
fn open_snapshot(app: &mut App, generation: u64, block: &str, terminal: &ghostty_vt::Terminal) {
    app.on_data(QueuedData { generation, message: DataMsg::Open { block: block.into(), nonce: 1 } });
    snapshot_chunk(app, generation, block, terminal);
}

#[cfg(test)]
fn install_fixture_stream(app: &mut App, block: &str) -> u64 {
    let mut generation = None;
    app.terminals.ensure_terminal(block, app.is_terminal(block), |id| {
        generation = Some(id);
        tokio::sync::watch::channel(()).0
    });
    generation.expect("fixture should install a new terminal subscription")
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::{test_peer::Peer, *};

    /// The limit is per pane, so each pane's event must key it by its own
    /// block ID and by nothing in the event's payload.
    #[test]
    fn each_pane_keys_the_notification_limit_by_its_own_block() {
        let event = |block: Option<&str>| {
            let mut ev = json!({
                "name": "desktop_notification",
                "payload": {"title": "Build", "body": "done"},
            });
            if let Some(block) = block {
                ev["block_id"] = json!(block);
            }
            ev
        };
        assert_eq!(desktop_notification(&event(Some("b1"))), ("b1", "Build", "done"));
        assert_eq!(desktop_notification(&event(Some("b2"))).0, "b2");
        assert_eq!(desktop_notification(&event(None)).0, "");
    }

    #[tokio::test]
    async fn render_follows_only_terminals_once_even_after_stream_end() {
        let mut view = json!({"session_id":"s", "revision":1, "windows":[{"layers":[{"blocks":[
            {"block_id":"shell", "owner":"fixture"},
            {"block_id":"custom", "flavor":"fixture.placeholder", "owner":"fixture"}
        ]}]}]});
        let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view.clone()).await;
        app.activity.sync(SessionView::of(&view), false);
        let mut frame = Frame::new(80, 24);
        let rect = Rect { x: 0, y: 0, w: 80, h: 23 };
        let no_resize = Rect { h: 0, ..rect };
        for _ in 0..2 {
            app.render_pane("custom", rect, &mut frame, false, false);
            app.render_pane("shell", no_resize, &mut frame, false, false);
        }
        let start = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(start["method"], "data.connect");
        assert_eq!(start["payload"]["block_id"], "shell");
        assert!(app.terminals.matches("shell", 1));
        app.on_data(QueuedData {
            generation: 1,
            message: DataMsg::Closed { block: "shell".into(), why: "fixture end".into() },
        });
        view["revision"] = json!(2);
        app.on_view(1, view);
        app.render_pane("shell", no_resize, &mut frame, false, false);
        assert!(app.terminals.matches("shell", 1));
        assert_eq!(app.terminals.pane("shell").unwrap().error.as_deref(), Some("fixture end"));
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn installed_mirror_keeps_the_first_error_until_the_next_open() {
        let view = json!({"windows":[{"layers":[{"blocks":[{"block_id":"shell", "owner":"fixture"}]}]}]});
        let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view).await;
        let stream = install_fixture_stream(&mut app, "shell");
        let terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
        snapshot_chunk(&mut app, stream, "shell", &terminal);
        assert!(app.terminals.pane("shell").is_none(), "a chunk before Open cannot install a mirror");
        let receive = |app: &mut App, message| app.on_data(QueuedData { generation: stream, message });
        let close = |why: &str| DataMsg::Closed { block: "shell".into(), why: why.into() };
        let open = || DataMsg::Open { block: "shell".into(), nonce: 1 };
        receive(&mut app, close("no snapshot"));
        let pane = app.terminals.pane("shell").unwrap();
        assert_eq!(pane.error.as_deref(), Some("no snapshot"));
        assert!(!pane.ready());
        receive(&mut app, open());
        let pane = app.terminals.pane("shell").unwrap();
        assert!(pane.error.is_none());
        assert!(!pane.ready());
        data_chunk(&mut app, stream, "shell", vec![0; 64]);
        let error = app.terminals.pane("shell").unwrap().error.clone().unwrap();
        assert!(error.starts_with("snapshot did not decode:"));
        receive(&mut app, close("stream ended"));
        snapshot_chunk(&mut app, stream, "shell", &terminal);
        let pane = app.terminals.pane("shell").unwrap();
        assert_eq!(pane.error.as_deref(), Some(error.as_str()));
        assert!(!pane.ready());
        open_snapshot(&mut app, stream, "shell", &terminal);
        let pane = app.terminals.pane("shell").unwrap();
        assert!(pane.ready());
        assert!(pane.error.is_none());
        receive(&mut app, close("live stream ended"));
        let pane = app.terminals.pane("shell").unwrap();
        assert!(pane.ready());
        assert_eq!(pane.error.as_deref(), Some("live stream ended"));
        assert!(app.terminals.matches("shell", stream));
        let watch = app.terminals.cancellation_observer("shell");
        app.terminals.stop_streams();
        assert!(watch.has_changed().is_err());
        assert!(app.terminals.pane("shell").unwrap().ready());
        app.reset_panes();
        assert!(app.terminals.pane("shell").is_none());
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn a_current_repair_retires_a_stream_if_the_shown_block_is_not_terminal() {
        let view = |revision, flavor| {
            json!({"session_id":"s", "revision":revision, "windows":[
                {"layers":[{"blocks":[{"block_id":"b", "flavor":flavor, "owner":"fixture"}]}]}
            ]})
        };
        let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view(1, session::SHELL_FLAVOR)).await;
        app.ensure_stream("b");
        let start = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(start["method"], "data.connect");
        assert!(app.terminals.matches("b", 1));
        // Seed the still-installed/non-terminal case without running view pruning.
        app.attachment.show_opened(1, "s".into(), view(2, "fixture.placeholder"));
        app.on_msg(AppMsg::ClosedStreamView {
            connection: 1,
            block: "b".into(),
            stream: 1,
            view: view(1, session::SHELL_FLAVOR),
        });
        assert!(!app.terminals.matches("b", 1));
        assert!(!app.is_terminal("b"));
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn the_ui_list_decides_which_panes_get_a_stream_and_input() {
        let view = |revision, flavor: &str, ui: Option<Value>| {
            let mut block = json!({"block_id":"b", "flavor":flavor, "owner":"fixture"});
            if let Some(ui) = ui {
                block["ui"] = ui;
            }
            let mut view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[
                {"window_id":"w", "focused_block_id":"b", "layers":[{"blocks":[block]}]}
            ]});
            rex_core::block_view::stamp_rows(&mut view, revision);
            view
        };
        let cases = [
            (47, "org.example.pane", Some(json!(["terminal"])), true),
            (47, "org.example.pane", Some(json!(["example-canvas", "terminal"])), true),
            (47, "org.example.pane", Some(json!(["example-canvas"])), false),
            (47, session::SHELL_FLAVOR, None, false),
            (47, session::SHELL_FLAVOR, Some(json!([])), false),
            (41, session::SHELL_FLAVOR, None, true),
            (41, "org.example.pane", Some(json!(["terminal"])), false),
        ];
        for (revision, flavor, ui, terminal) in cases {
            let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view(revision, flavor, ui.clone())).await;
            assert_eq!(app.is_terminal("b"), terminal, "r{revision} {flavor} {ui:?}");
            assert_eq!(
                app.terminal_input_block().as_deref(),
                terminal.then_some("b"),
                "input at r{revision} {flavor} {ui:?}"
            );
            app.ensure_stream("b");
            if terminal {
                let start = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
                assert_eq!(start["method"], "data.connect");
                assert!(app.terminals.matches("b", 1));
            } else {
                assert!(!app.terminals.matches("b", 1));
                no_request(&mut peer).await;
            }
        }
    }

    #[tokio::test]
    async fn host_drag_and_drop_members_draw_the_same_panes() {
        let view = |members: bool| {
            let mut blocks = json!([
                {"block_id":"near", "flavor":session::SHELL_FLAVOR, "ui":["terminal"], "owner":"fixture"},
                {"block_id":"far", "flavor":session::SHELL_FLAVOR, "ui":["terminal"], "owner":"fixture"},
                {"block_id":"browser", "flavor":"com.superlogical.fs.browser", "ui":["terminal"], "owner":"fixture"},
                {"block_id":"canvas", "flavor":"org.example.pane", "ui":["example-canvas"], "owner":"fixture"},
            ]);
            if members {
                for row in blocks.as_array_mut().unwrap().iter_mut().take(3) {
                    row["drop"] = json!(["file", "directory"]);
                }
                blocks[1]["host"] = json!("host:00000000-0000-4000-8000-000000000001");
                blocks[2]["drag"] = json!(true);
            }
            let mut view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[
                {"window_id":"w", "focused_block_id":"far", "layers":[{"kind":"tiled","blocks":blocks}]}
            ]});
            rex_core::block_view::stamp_rows(&mut view, 52);
            view
        };
        let mut drawn = Vec::new();
        for members in [false, true] {
            let (mut app, _, _peer, _, _) = recovery_fixture_at(52, view(members)).await;
            let mut panes = Vec::new();
            for id in ["near", "far", "browser", "canvas"] {
                let mut frame = Frame::new(60, 6);
                app.render_pane(id, Rect { x: 0, y: 0, w: 60, h: 5 }, &mut frame, false, false);
                let text = (0..frame.rows)
                    .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                panes.push((app.is_terminal(id), text));
            }
            drawn.push((panes, app.terminal_input_block()));
        }
        assert_eq!(drawn[0], drawn[1]);
        let terminals: Vec<_> = drawn[1].0.iter().map(|(terminal, _)| *terminal).collect();
        assert_eq!(terminals, [true, true, true, false]);
        assert_eq!(drawn[1].1.as_deref(), Some("far"));
    }

    #[tokio::test]
    async fn network_plugin_events_leave_the_drawn_session_alone() {
        let mut view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[
            {"window_id":"w", "focused_block_id":"b1", "layers":[{"kind":"tiled","blocks":[
                {"block_id":"b1", "flavor":session::SHELL_FLAVOR, "ui":["terminal"], "owner":"fixture"}
            ]}]}
        ]});
        rex_core::block_view::stamp_rows(&mut view, 55);
        let (mut app, _, mut peer, _listener, mut events) = recovery_fixture_at(55, view).await;
        let drawn = |app: &mut App| {
            let mut frame = Frame::new(60, 6);
            app.render_pane("b1", Rect { x: 0, y: 0, w: 60, h: 5 }, &mut frame, false, false);
            let text = (0..frame.rows)
                .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            (text, app.terminal_input_block(), app.status.clone())
        };
        let before = drawn(&mut app);
        for (seq, state) in [(1, "starting"), (2, "needs_login"), (3, "failed")] {
            let plugins =
                json!({"network_plugins": [{"network": "lab", "addresses": ["lab://alpha"], "state": state}]});
            let event = send_call_event(&mut peer, &mut events, seq, "network_plugins_changed", &plugins).await;
            assert_eq!(app.on_control(event), None);
        }
        let dropped = json!({"event_type": "network_plugins_changed"});
        let event = send_call_event(&mut peer, &mut events, 5, "event_dropped", &dropped).await;
        assert_eq!(app.on_control(event), None);
        assert_eq!(drawn(&mut app), before);
        assert_eq!(before.1.as_deref(), Some("b1"));
    }

    #[tokio::test]
    async fn a_pane_offering_only_an_unknown_interface_names_it() {
        let mut view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[
            {"window_id":"w", "focused_block_id":"b", "layers":[{"kind":"tiled","blocks":[
                {"block_id":"b", "flavor":"org.example.pane", "ui":["example-canvas"], "owner":"fixture"}
            ]}]}
        ]});
        rex_core::block_view::stamp_rows(&mut view, 47);
        let (mut app, _, _peer, _, _) = recovery_fixture_at(47, view).await;
        let mut frame = Frame::new(120, 10);
        app.render_pane("b", Rect { x: 0, y: 0, w: 120, h: 9 }, &mut frame, false, false);
        let shown = (0..frame.rows)
            .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(shown.contains("It offers the interface example-canvas."), "{shown}");
    }

    #[tokio::test]
    async fn a_refreshed_view_retires_the_stream_of_a_pane_whose_ui_list_changed() {
        let view = |revision, ui: Value| {
            let mut view = json!({"session_id":"s", "revision":revision, "active_window_id":"w", "windows":[
                {"window_id":"w", "focused_block_id":"b", "layers":[{"blocks":[
                    {"block_id":"b", "flavor":"org.example.pane", "ui":ui, "owner":"fixture"}
                ]}]}
            ]});
            rex_core::block_view::stamp_rows(&mut view, 47);
            view
        };
        let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view(1, json!(["terminal"]))).await;
        app.ensure_stream("b");
        let start = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(start["method"], "data.connect");
        assert!(app.terminals.matches("b", 1));
        assert_eq!(app.terminal_input_block().as_deref(), Some("b"));
        app.on_view(1, view(2, json!(["example-canvas"])));
        assert!(!app.terminals.matches("b", 1));
        assert!(!app.is_terminal("b"));
        assert_eq!(app.terminal_input_block(), None);
        no_request(&mut peer).await;
        app.on_view(1, view(3, json!(["terminal"])));
        assert!(app.is_terminal("b"));
        assert_eq!(app.terminal_input_block().as_deref(), Some("b"));
    }

    #[tokio::test]
    async fn retiring_subscriptions_drops_only_their_installed_senders() {
        let view = json!({"session_id":"s", "revision":1, "windows":[{"layers":[{"blocks":[
            {"block_id":"a", "owner":"fixture"}, {"block_id":"b", "owner":"fixture"}
        ]}]}]});
        let (mut app, _, _peer, _, _) = recovery_fixture_with_view(view.clone()).await;
        app.activity.sync(SessionView::of(&view), false);
        app.ensure_stream("a");
        app.ensure_stream("b");
        let old = app.terminals.cancellation_observer("a");
        let other = app.terminals.cancellation_observer("b");
        app.on_msg(AppMsg::ClosedStreamView { connection: 1, block: "a".into(), stream: 1, view });
        assert!(old.has_changed().is_err());
        assert!(!other.has_changed().unwrap());
        assert!(app.terminals.matches("a", 3));
        let first_restore = app.terminals.cancellation_observer("a");
        app.reset_panes();
        assert!(first_restore.has_changed().is_err());
        assert!(other.has_changed().is_err());
        app.ensure_stream("a");
        app.ensure_stream("b");
        assert!(app.terminals.matches("a", 4));
        let a = app.terminals.cancellation_observer("a");
        let b = app.terminals.cancellation_observer("b");
        app.terminals.stop_streams();
        assert!(a.has_changed().is_err());
        assert!(b.has_changed().is_err());
        app.ensure_stream("a");
        app.ensure_stream("b");
        let a = app.terminals.cancellation_observer("a");
        let b = app.terminals.cancellation_observer("b");
        drop(app);
        assert!(a.has_changed().is_err());
        assert!(b.has_changed().is_err());
    }

    async fn expect_rpc(peer: &mut Peer, method: &str, payload: Value, reply: Value) {
        let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(request["method"], method);
        assert_eq!(request["payload"], payload);
        peer.answer(&request, reply).await;
    }

    pub(super) async fn expect_block_method(peer: &mut Peer, block: &str, method: &str, args: Value) {
        expect_rpc(
            peer,
            "block.method",
            json!({"session_id":"s", "block_id":block, "method":method, "args":args}),
            json!({}),
        )
        .await;
    }

    #[tokio::test]
    async fn request_caches_follow_terminals_without_requiring_an_installed_stream() {
        let b = json!({"block_id":"b", "owner":"fixture"});
        let a = json!({"block_id":"a", "owner":"fixture"});
        let view = |revision, shown: Vec<Value>| {
            json!({"session_id":"s", "revision":revision, "active_window_id":"w", "windows":[
                {"window_id":"w", "layers":[{"blocks":shown}]},
                {"window_id":"hidden", "layers":[{"blocks":[a]}]}
            ]})
        };
        let initial = view(
            1,
            vec![
                b.clone(),
                json!({"block_id":"custom", "flavor":"fixture.placeholder"}),
                b.clone(),
                json!({"owner":"fixture"}),
            ],
        );
        let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(initial.clone()).await;
        app.activity.sync(SessionView::of(&initial), false);
        let dark = json!({"background":"#112233"});
        let light = json!({"background":"#ddeeff"});
        app.update_theme(Some(dark.clone()));
        // Collect from the whole view before recording attempts, even for repeated IDs.
        for block in ["b", "b", "a"] {
            expect_block_method(&mut peer, block, "set_theme", dark.clone()).await;
        }
        let rect = Rect { x: 2, y: 1, w: 80, h: 23 };
        let wider = Rect { w: 81, ..rect };
        app.request_size("b", Rect { w: 0, ..rect });
        app.request_size("b", Rect { h: 0, ..rect });
        no_request(&mut peer).await;
        app.request_size("b", rect);
        app.request_size("b", rect);
        app.request_size("a", rect);
        for block in ["b", "a"] {
            expect_block_method(&mut peer, block, "resize", json!({"columns":80,"rows":23})).await;
        }
        app.request_size("b", wider);
        expect_block_method(&mut peer, "b", "resize", json!({"columns":81,"rows":23})).await;
        app.request_size("b", Rect { h: 0, ..wider });
        let generation = install_fixture_stream(&mut app, "b");
        let terminal =
            ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions { cols: 9, rows: 5, ..Default::default() }).unwrap();
        for _ in 0..2 {
            open_snapshot(&mut app, generation, "b", &terminal);
            assert!(app.terminals.pane("b").unwrap().ready());
            app.send_theme();
            app.request_size("b", wider);
        }
        app.update_theme(None);
        app.update_theme(Some(dark));
        no_request(&mut peer).await;

        app.update_theme(Some(light.clone()));
        for block in ["b", "b", "a"] {
            expect_block_method(&mut peer, block, "set_theme", light.clone()).await;
        }
        app.request_size("b", wider);
        app.terminals.stop_streams();
        app.send_theme();
        app.request_size("b", wider);
        no_request(&mut peer).await;

        app.forget_pane("b");
        app.on_view(1, view(2, vec![b]));
        expect_block_method(&mut peer, "b", "set_theme", light.clone()).await;
        app.request_size("a", rect);
        app.request_size("b", wider);
        expect_block_method(&mut peer, "b", "resize", json!({"columns":81,"rows":23})).await;
        no_request(&mut peer).await;

        app.reset_panes();
        app.send_theme();
        for block in ["b", "a"] {
            expect_block_method(&mut peer, block, "set_theme", light.clone()).await;
        }
        app.request_size("b", wider);
        app.request_size("a", rect);
        expect_block_method(&mut peer, "b", "resize", json!({"columns":81,"rows":23})).await;
        expect_block_method(&mut peer, "a", "resize", json!({"columns":80,"rows":23})).await;
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn themes_survive_resume_but_sizes_are_scoped_to_the_connection() {
        tokio::time::timeout(Duration::from_secs(8), async {
            let view = |revision, owner: Value| {
                json!({"session_id":"s", "revision":revision,
                    "active_window_id":"w", "windows":[{"window_id":"w", "layers":[{"blocks":[
                        {"block_id":"b", "owner":owner}
                    ]}]}]
                })
            };
            let (mut app, mut msgs, mut peer, listener, mut events) =
                recovery_fixture_with_view(view(1, json!("peer"))).await;
            let theme = json!({"background":"#112233"});
            let rect = Rect { x: 0, y: 0, w: 80, h: 23 };
            let grid = json!({"columns":80,"rows":23});
            let own = json!({"session_id":"s", "block_ids":["b"], "mode":"take"});
            app.update_theme(Some(theme.clone()));
            expect_block_method(&mut peer, "b", "set_theme", theme.clone()).await;
            app.request_size("b", rect);
            expect_rpc(&mut peer, "session.own_block", own.clone(), json!({})).await;
            expect_block_method(&mut peer, "b", "resize", grid.clone()).await;
            app.request_size("b", rect);
            no_request(&mut peer).await;

            for resumed in [true, false] {
                drop(peer);
                peer = Peer::accept(&listener, 27, resumed).await;
                let lost = events.recv().await.unwrap();
                assert!(matches!(lost, control::Event::Lost(_)));
                app.on_control(lost);
                let back = events.recv().await.unwrap();
                assert!(matches!(back, control::Event::Back { resumed: r, .. } if r == resumed));
                app.on_control(back);
                app.request_size("b", rect);
                let shown = view(2, if resumed { json!("fixture") } else { json!("peer") });
                let (method, reply) =
                    if resumed { ("session.view", shown) } else { ("session.attach", json!({"view":shown})) };
                expect_rpc(&mut peer, method, json!({"session_id":"s"}), reply).await;
                assert!(app.deliver_msg(msgs.recv().await.unwrap(), &mut events).is_none());
                // The status read is spawned independently of the theme RPC.
                let mut received = Vec::new();
                for _ in 0..if resumed { 1 } else { 2 } {
                    let request = peer.next().await;
                    assert_eq!(request["method"], "block.method");
                    received.push(request["payload"].clone());
                    peer.answer(&request, json!({"records":[]})).await;
                }
                assert!(
                    received.contains(&json!({"session_id":"s", "block_id":"b", "method":"program_status", "args":{}}))
                );
                if !resumed {
                    assert!(
                        received
                            .contains(&json!({"session_id":"s", "block_id":"b", "method":"set_theme", "args":theme}))
                    );
                }
                assert!(matches!(msgs.recv().await, Some(AppMsg::ProgramStatus { .. })));
                app.request_size("b", rect);
                if resumed {
                    expect_block_method(&mut peer, "b", "resize", grid.clone()).await;
                    no_request(&mut peer).await;
                    // Equal dimensions don't suppress the existing take for a newly unowned pane.
                    app.on_view(2, view(3, Value::Null));
                    app.request_size("b", rect);
                }
                expect_rpc(&mut peer, "session.own_block", own.clone(), json!({})).await;
                expect_block_method(&mut peer, "b", "resize", grid.clone()).await;
                app.request_size("b", rect);
                no_request(&mut peer).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn restored_pane_replaces_the_closed_stream_even_if_the_removal_view_was_skipped() {
        for saw_removal in [true, false] {
            let (listener, endpoint) = Peer::listen().await;
            let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
            let (ctl, _events) = connected.unwrap();
            let (data_tx, _data) = stream::bounded_channel();
            let (msg_tx, mut msgs) = mpsc::unbounded_channel();
            let mut view = json!({
                "session_id":"s", "revision":1, "active_window_id":"w", "windows":[{
                    "window_id":"w", "layers":[{"blocks":[{"block_id":"b", "owner":"fixture"}]}]
                }]
            });
            let mut app = App::new(endpoint, ctl.clone(), "s".into(), (1, view.clone()), (80, 24), data_tx, msg_tx);
            app.activity.sync(SessionView::of(&view), false);
            app.ensure_stream("b");
            let current = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            assert_eq!(current["method"], "data.connect");
            let old = 1;
            assert!(app.terminals.matches("b", old));
            let opened =
                |stream| QueuedData { generation: stream, message: DataMsg::Open { block: "b".into(), nonce: 1 } };
            let closed = |stream| QueuedData {
                generation: stream,
                message: DataMsg::Closed { block: "b".into(), why: rex_core::data::BLOCK_CLOSED.into() },
            };
            app.on_data(opened(old));
            let cancel = app.terminals.cancellation_observer("b");
            let rect = Rect { x: 0, y: 0, w: 80, h: 23 };
            let theme = json!({"background":"#112233"});
            let grid = json!({"columns":80,"rows":23});
            app.update_theme(Some(theme.clone()));
            expect_block_method(&mut peer, "b", "set_theme", theme.clone()).await;
            app.request_size("b", rect);
            expect_block_method(&mut peer, "b", "resize", grid.clone()).await;
            app.on_data(closed(old));
            assert_eq!(app.terminals.pane("b").unwrap().error.as_deref(), Some(rex_core::data::BLOCK_CLOSED));
            let read = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            assert_eq!(read["method"], "session.view");

            if saw_removal {
                app.on_view(1, json!({"session_id":"s", "revision":2, "windows":[]}));
                assert!(!app.terminals.matches("b", old));
                assert!(app.terminals.pane("b").is_none());
            }
            view["revision"] = json!(3);
            if saw_removal {
                app.activity.sync(SessionView::of(&view), false);
                app.on_view(1, view.clone());
                expect_block_method(&mut peer, "b", "set_theme", theme).await;
                app.ensure_stream("b");
            }
            if saw_removal {
                // If the stale repair is accepted, this newer view would expose it.
                view["revision"] = json!(4);
            }
            peer.answer(&read, view).await;
            app.on_msg(tokio::time::timeout(Duration::from_secs(2), msgs.recv()).await.unwrap().unwrap());
            assert_eq!(app.attachment.revision(), 3);
            assert!(cancel.has_changed().is_err());
            assert_eq!(
                app.terminals.pane("b").and_then(|pane| pane.error.as_deref()),
                (!saw_removal).then_some(rex_core::data::BLOCK_CLOSED)
            );
            let restored = old + 1;
            assert!(app.terminals.matches("b", restored));
            let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            assert_eq!(request["method"], "data.connect");
            assert_eq!(request["payload"]["block_id"], "b");

            app.on_data(opened(restored));
            app.on_data(closed(old));
            assert!(app.terminals.pane("b").unwrap().error.is_none());
            app.request_size("b", rect);
            if saw_removal {
                expect_block_method(&mut peer, "b", "resize", grid).await;
            }
            no_request(&mut peer).await;
            ctl.close();
        }
    }

    #[tokio::test]
    async fn resume_lookup_is_deliberate_revision_gated_and_pane_scoped() {
        let fixture = rex_core::program_resume::stable_r31_fixture();
        let reply = &fixture["direct_reply"];
        assert_eq!(reply["records"][0]["env"][0], "LAB_ALPHA=lab=only");
        assert_eq!(reply["records"][0]["env"][1], "LAB_FAKE_TOKEN=sk-test-SYNTHETIC-0000");
        for revision in [20, 21, 22, 23, 24, 27, 28, 29, 30, 31] {
            let (listener, endpoint) = Peer::listen().await;
            let (connected, mut peer) =
                tokio::join!(Control::connect_as(&endpoint, "rex-tui"), Peer::accept(&listener, revision, false));
            let (ctl, mut events) = connected.unwrap();
            let (data_tx, _data) = stream::bounded_channel();
            let (msg_tx, mut msgs) = mpsc::unbounded_channel();
            let view = json!({"session_id":"session:00000000-0000-7000-8000-000000000001", "revision":1, "active_window_id":"w", "windows":[{"window_id":"w", "focused_block_id":"block:00000000-0000-7000-8000-000000000001"}]});
            let mut app = App::new(
                endpoint,
                ctl.clone(),
                "session:00000000-0000-7000-8000-000000000001".into(),
                (1, view),
                (80, 24),
                data_tx,
                msg_tx,
            );
            assert_eq!(ctl.connection_info().unwrap().revision, revision);
            app.render_to(&mut Vec::new()).unwrap();
            no_request(&mut peer).await;
            app.open_resume(CommandContext { connection: Some(1), layout_epoch: None });
            if revision < 24 {
                assert!(matches!(&app.overlay, Some(Overlay::Resume(r)) if r.lines[0].contains("unavailable")));
                no_request(&mut peer).await;
            } else {
                let request = peer.next().await;
                assert_eq!(request["method"], "com.superlogical.terminal.program_resume_records");
                assert_eq!(request["payload"]["block_id"], "block:00000000-0000-7000-8000-000000000001");
                let request = if revision == 24 {
                    peer.send(json!({"type":"response", "id":request["id"], "error":{"code":"not_supported"}})).await;
                    app.on_msg(msgs.recv().await.unwrap());
                    assert!(
                        matches!(&app.overlay, Some(Overlay::Resume(r)) if r.lines == ["Could not read Program Resume records"])
                    );
                    app.open_resume(CommandContext { connection: Some(1), layout_epoch: None });
                    peer.next().await
                } else {
                    request
                };
                peer.answer(&request, reply.clone()).await;
                let msg = msgs.recv().await.unwrap();
                app.on_msg(msg);
                let Some(Overlay::Resume(r)) = &app.overlay else { panic!("missing overlay") };
                let lines = r.lines.join("\n");
                assert!(lines.contains("resume-demo"));
                let source = if revision < 27 { "Source not supplied" } else { "Reported" };
                assert!(lines.contains(&format!("{source} · Chosen · Trusted")));
                assert!(lines.contains("2000-01-01T00:00:00Z"));
                let mut output = Vec::new();
                app.render_to(&mut output).unwrap();
                let output = String::from_utf8(output).unwrap();
                let frame = app.prev.as_ref().unwrap();
                let rendered = (0..frame.rows)
                    .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(rendered.contains("resume-demo"));
                assert!(rendered.contains("Chosen · Trusted"));
                for surface in [&lines, &rendered, &output] {
                    for private in [
                        "LAB_ALPHA",
                        "lab=only",
                        "LAB_FAKE_TOKEN",
                        "sk-test-SYNTHETIC-0000",
                        "-I",
                        "fixture.py",
                        "--restored",
                    ] {
                        assert!(!surface.contains(private), "private detail reached the TUI: {private}");
                    }
                }
                no_request(&mut peer).await;
                peer.send(json!({"type":"event", "seq":1, "payload":{"type":"session_event", "payload":{"session_id":"session:00000000-0000-7000-8000-000000000001", "event":{"type":"block_event", "payload":{"block_id":"block:00000000-0000-7000-8000-000000000001", "creator_name":"com.superlogical.terminal", "name":"program_resume_changed", "payload":{"reason":"clear", "records":[]}}}}}})).await;
                peer.send(json!({"type":"event", "seq":2, "payload":{"type":"barrier"}})).await;
                assert!(
                    matches!(events.recv().await, Some(control::Event::Server { event, .. }) if event["type"] == "barrier")
                );
                app.check_resume();
                assert!(app.overlay.is_none());
                no_request(&mut peer).await;
                app.open_resume(CommandContext { connection: Some(1), layout_epoch: None });
                let request = peer.next().await;
                app.on_view(
                    1,
                    json!({"revision":2, "active_window_id":"w", "windows":[{
                        "window_id":"w", "focused_block_id":"other"
                    }]}),
                );
                peer.answer(&request, json!({"records":[]})).await;
                let msg = msgs.recv().await.unwrap();
                app.on_msg(msg);
                app.check_resume();
                assert!(app.overlay.is_none());
                app.on_msg(AppMsg::Resume { id: 1, records: Some(vec![Record::default()]) });
                assert!(app.overlay.is_none());
            }
            ctl.close();
        }
    }

    #[test]
    fn resume_rows_show_fixed_metadata_labels() {
        let record = Record {
            program: Some("demo".into()),
            source: Source::Detected,
            refusal: Some(Refusal::ExtraArgument),
            reported_at: Some("2026-01-01T00:00:00Z".into()),
            chosen: true,
            trusted: false,
        };
        let lines = resume_lines(&[record]).join(" ");
        assert!(lines.contains("Detected · Chosen · Not trusted — Extra argument"));
        assert!(lines.contains("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn resume_wraps_long_refusals() {
        let lines = resume_lines(&[Record {
            source: Source::Detected,
            chosen: true,
            refusal: Some(Refusal::LaunchUnreadable),
            ..Record::default()
        }]);
        let wrapped = resume_wrapped_lines(&lines, 18);
        assert!(wrapped.iter().all(|line| line.width() <= 18));
        assert!(wrapped.join("").contains("Launch command unavailable"));
        assert!(wrapped.len() > lines.len());
        assert!(resume_wrapped_lines(&lines, 76).join("").contains("Launch command unavailable"));
    }

    #[tokio::test]
    async fn resume_scroll_stays_in_range_when_widening() {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, _peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, _events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, _msgs) = mpsc::unbounded_channel();
        let mut app = App::new(endpoint, ctl, "s".into(), (1, json!({})), (20, 5), data_tx, msg_tx);
        app.overlay = Some(Overlay::Resume(ResumeView {
            id: 1,
            connection: 1,
            session: "s".into(),
            block: "b".into(),
            inspection: None,
            lines: resume_lines(&[Record {
                source: Source::Detected,
                chosen: true,
                refusal: Some(Refusal::LaunchUnreadable),
                ..Record::default()
            }]),
            scroll: 0,
        }));
        app.render_to(&mut Vec::new()).unwrap();
        for _ in 0..10 {
            key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        }
        assert!(matches!(&app.overlay, Some(Overlay::Resume(view)) if view.scroll > 2));

        app.on_resize(78, 5);
        app.render_to(&mut Vec::new()).unwrap();
        let row = |app: &App| {
            let frame = app.prev.as_ref().unwrap();
            (0..frame.cols).map(|x| frame.get(x, 1).unwrap().text.as_str()).collect::<String>()
        };
        assert!(row(&app).contains("Launch command unavailable"));
        key(&mut app, KeyCode::Up, KeyModifiers::NONE);
        app.render_to(&mut Vec::new()).unwrap();
        assert!(row(&app).contains("Unnamed program"));
    }

    #[tokio::test]
    async fn resume_reply_waits_for_announced_focus_change() {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) =
            tokio::join!(Control::connect_as(&endpoint, "rex-tui"), Peer::accept(&listener, 27, false));
        let (ctl, mut events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, mut msgs) = mpsc::unbounded_channel();
        let mut view = json!({
            "session_id":"s", "revision":1, "active_window_id":"w",
            "windows":[{"window_id":"w", "focused_block_id":"old"}]
        });
        let mut app = App::new(endpoint, ctl.clone(), "s".into(), (1, view.clone()), (80, 24), data_tx, msg_tx);
        app.render_to(&mut Vec::new()).unwrap();
        prefix(&mut app);
        key(&mut app, KeyCode::Char('r'), KeyModifiers::NONE);
        let lookup = peer.next().await;
        assert_eq!(lookup["payload"]["block_id"], "old");

        peer.send(json!({"type":"event", "seq":1, "payload":{
            "type":"session_event", "payload":{"session_id":"s", "event":{
                "type":"session_view_changed", "payload":{"revision":2}
            }}
        }}))
        .await;
        peer.answer(
            &lookup,
            json!({"records":[{"program":"old-program", "command":["old-program"], "trusted":true, "rule":"demo"}]}),
        )
        .await;
        assert!(app.deliver_msg(msgs.recv().await.unwrap(), &mut events).is_none());
        let refresh = peer.next().await;
        assert_eq!(refresh["method"], "session.view");
        let mut output = Vec::new();
        app.render_to(&mut output).unwrap();
        assert!(!String::from_utf8(output).unwrap().contains("old-program"));

        view["revision"] = json!(2);
        view["windows"][0]["focused_block_id"] = json!("new");
        peer.answer(&refresh, view).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert!(app.overlay.is_none());
        ctl.close();
    }

    pub(super) fn received_key(app: &App, code: KeyCode, mods: KeyModifiers) -> Received {
        Received {
            input: Input::Key(KeyEvent::new(code, mods), KeyInfo::default()),
            workspace: app.display.reader_generation(),
            target: app.display.target(),
        }
    }

    pub(super) fn key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
        app.on_input(received_key(app, code, mods));
    }

    pub(super) fn prefix(app: &mut App) {
        key(app, KeyCode::Char(']'), KeyModifiers::CONTROL);
    }

    #[tokio::test]
    async fn command_menu_runs_only_a_painted_choice_on_its_original_connection() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, _, mut peer, _, _) = recovery_fixture().await;
            prefix(&mut app);
            key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
            let version = peer.next().await;
            assert_eq!(version["method"], "server.version");
            peer.answer(&version, json!({"rex_version": "1.0.1"})).await;
            app.render_to(&mut Vec::new()).unwrap();
            for c in "new-window".chars() {
                key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
            }
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            assert!(matches!(app.overlay, Some(Overlay::Commands { .. })));
            no_request(&mut peer).await;

            app.render_to(&mut Vec::new()).unwrap();
            app.on_input(Received {
                input: Input::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), KeyInfo::default()),
                workspace: 0,
                target: InputTarget::Pane(None),
            });
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            no_request(&mut peer).await;

            prefix(&mut app);
            key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
            for c in "new-window".chars() {
                key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
            }
            app.render_to(&mut Vec::new()).unwrap();
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let request = peer.next().await;
            assert_eq!(request["method"], "session.new_window");
            assert_eq!(request["payload"]["session_id"], "s");
            assert!(app.overlay.is_none());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn command_help_shows_the_server_version_and_negotiated_revision() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_at(33, view).await;
            prefix(&mut app);
            key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
            let request = peer.next().await;
            assert_eq!(request["method"], "server.version");
            assert_eq!(request["payload"], json!({}));
            peer.answer(&request, json!({"rex_version":"1.0.2-snapshot.3317", "api_revision":47})).await;
            app.on_msg(msgs.recv().await.unwrap());
            app.render_to(&mut Vec::new()).unwrap();
            let frame = app.prev.as_ref().unwrap();
            let painted = (0..frame.rows)
                .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(painted.contains("Rex Server 1.0.2-snapshot.3317 · API r33"), "{painted}");
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn command_help_says_when_the_server_reports_no_version() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_at(31, view).await;
            prefix(&mut app);
            key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
            let request = peer.next().await;
            assert_eq!(request["method"], "server.version");
            peer.answer(&request, json!({"api_revision":31})).await;
            app.on_msg(msgs.recv().await.unwrap());
            app.render_to(&mut Vec::new()).unwrap();
            let frame = app.prev.as_ref().unwrap();
            let painted = (0..frame.rows)
                .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(painted.contains("Rex Server version not reported · API r31"), "{painted}");
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn command_help_says_when_the_server_version_is_unavailable() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_at(31, view).await;
            prefix(&mut app);
            key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
            let request = peer.next().await;
            assert_eq!(request["method"], "server.version");
            peer.send(json!({"type":"response", "id":request["id"], "error":{"code":"method_not_found"}})).await;
            app.on_msg(msgs.recv().await.unwrap());
            app.render_to(&mut Vec::new()).unwrap();
            let frame = app.prev.as_ref().unwrap();
            let painted = (0..frame.rows)
                .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(painted.contains("Rex Server version unavailable · API r31"), "{painted}");
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn command_help_ignores_a_stale_server_version_reply_after_reconnect() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
            let (mut app, mut msgs, mut old_peer, listener, mut events) = recovery_fixture_at(27, view).await;
            let painted = |app: &mut App| {
                app.render_to(&mut Vec::new()).unwrap();
                let frame = app.prev.as_ref().unwrap();
                (0..frame.rows)
                    .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            prefix(&mut app);
            key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
            let old_request = old_peer.next().await;
            assert_eq!(old_request["method"], "server.version");
            drop(old_peer);
            let mut new_peer = Peer::accept(&listener, 27, true).await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let Some(control::Event::Back { connection, resumed }) = events.recv().await else {
                panic!("expected Back");
            };
            assert_eq!((connection, resumed), (2, true));
            app.on_back(connection, resumed);
            assert!(painted(&mut app).contains("Rex Server version reading… · API r27"));
            let mut new_request = None;
            while new_request.is_none() {
                let request = new_peer.next().await;
                match request["method"].as_str() {
                    Some("server.version") => new_request = Some(request),
                    Some("session.view") => {}
                    other => panic!("unexpected request {other:?}"),
                }
            }
            // The old socket is gone; deliver its late reply by its generation.
            app.on_msg(AppMsg::ServerVersion {
                connection: 1,
                reply: Ok(session::ServerVersion { rex_version: "0.9.0-old".into(), ..Default::default() }),
            });
            assert!(painted(&mut app).contains("Rex Server version reading… · API r27"));
            let new_request = new_request.unwrap();
            new_peer.answer(&new_request, json!({"rex_version":"1.0.2-snapshot.3317"})).await;
            loop {
                let msg = tokio::time::timeout(Duration::from_secs(2), msgs.recv()).await.unwrap().unwrap();
                let done = matches!(&msg, AppMsg::ServerVersion { connection: 2, .. });
                app.on_msg(msg);
                if done {
                    break;
                }
            }
            assert!(painted(&mut app).contains("Rex Server 1.0.2-snapshot.3317 · API r27"));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    fn install_picker(app: &mut App, connection: u64, list: Vec<session::SessionEntry>) {
        app.picker_request += 1;
        let mut picker = SessionPicker::new(app.picker_request, connection);
        picker.set_sessions(list, app.attachment.session());
        app.overlay = Some(Overlay::Sessions(Box::new(picker)));
    }

    fn open_new_session_prompt(app: &mut App, connection: u64) {
        install_picker(app, connection, vec![]);
        app.render_to(&mut Vec::new()).unwrap();
        key(app, KeyCode::Char('n'), KeyModifiers::NONE);
        key(app, KeyCode::Char('w'), KeyModifiers::NONE);
        app.render_to(&mut Vec::new()).unwrap();
    }

    #[tokio::test]
    async fn picker_ignores_enter_painted_before_a_same_revision_title_change() {
        let (mut app, _msgs, mut peer, _listener, _events) = recovery_fixture_with_view(json!({
            "session_id": "s", "revision": 4, "label": "main", "active_window_id": "window-a",
            "windows": [
                { "window_id": "window-a", "focused_block_id": "a", "layers": [{"blocks":[{"block_id":"a", "owner":"fixture"}]}] },
                { "window_id": "window-b", "label": "Explicit", "focused_block_id": "a", "layers": [] }
            ]
        }))
        .await;
        let terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
        let stream = install_fixture_stream(&mut app, "a");
        open_snapshot(&mut app, stream, "a", &terminal);
        data_chunk(&mut app, stream, "a", b"\x1b]2;build-old\x07");
        assert_eq!(app.window_name(&app.attachment.raw_view()["windows"][1].clone(), 1), "Explicit");

        let connection = app.attachment.generation();
        install_picker(&mut app, connection, vec![session::SessionEntry { id: "s".into(), label: "Main".into() }]);
        let Some(Overlay::Sessions(picker)) = app.overlay.as_mut() else { panic!("picker not open") };
        picker.start_search();
        picker.paste("build-old");
        app.poll_session_picker();
        app.render_to(&mut Vec::new()).unwrap();
        let Some(Overlay::Sessions(picker)) = app.overlay.as_ref() else { panic!("picker not open") };
        assert!(picker.chosen().is_some(), "cached title must be searchable");
        let old_enter = received_key(&app, KeyCode::Enter, KeyModifiers::NONE);

        data_chunk(&mut app, stream, "a", b"\x1b]2;build-new\x07");
        app.on_input(old_enter);
        let Some(Overlay::Sessions(picker)) = app.overlay.as_mut() else { panic!("stale Enter closed picker") };
        assert!(picker.chosen().is_none());
        no_request(&mut peer).await;
        let Some(Overlay::Sessions(picker)) = app.overlay.as_mut() else { panic!("picker not open") };
        picker.stop_search("s");
        picker.start_search();
        picker.paste("build-new");
        app.poll_session_picker();
        app.render_to(&mut Vec::new()).unwrap();
        let Some(Overlay::Sessions(picker)) = app.overlay.as_ref() else { panic!("picker not open") };
        assert!(picker.chosen().is_some(), "new cached title must be searchable");
    }

    #[tokio::test]
    async fn delayed_enter_does_not_accept_a_different_painted_session() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let (mut app, _, mut peer, _, _) = recovery_fixture().await;
            let list = ["s", "other"]
                .into_iter()
                .map(|id| session::SessionEntry { id: id.into(), label: "Duplicate".into() })
                .collect();
            install_picker(&mut app, 1, list);
            app.render_to(&mut Vec::new()).unwrap();
            let old_enter = received_key(&app, KeyCode::Enter, KeyModifiers::NONE);
            key(&mut app, KeyCode::Down, KeyModifiers::NONE);
            app.render_to(&mut Vec::new()).unwrap();

            app.on_input(old_enter);
            assert!(matches!(app.overlay, Some(Overlay::Sessions(_))));
            no_request(&mut peer).await;

            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let attach = peer.next().await;
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "other");
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    pub(super) async fn no_request(peer: &mut Peer) {
        if let Ok(req) = tokio::time::timeout(Duration::from_millis(75), peer.next()).await {
            panic!("unexpected request: {}", req["method"]);
        }
    }

    pub(super) async fn answer_program_status(peer: &mut Peer, session: &str, blocks: &[&str]) {
        let mut remaining: HashSet<_> = blocks.iter().copied().collect();
        for _ in blocks {
            let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            assert_eq!(request["method"], "block.method");
            let block = request["payload"]["block_id"].as_str().unwrap();
            assert!(remaining.remove(block), "unexpected status read: {request}");
            assert_eq!(
                request["payload"],
                json!({"session_id":session, "block_id":block, "method":"program_status", "args":{}})
            );
            peer.answer(&request, json!({"records":[]})).await;
        }
    }

    struct BrokenFrame {
        fail_on_flush: bool,
    }

    impl Write for BrokenFrame {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.fail_on_flush { Ok(bytes.len()) } else { Err(io::ErrorKind::BrokenPipe.into()) }
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }

    pub(super) fn host_reader(app: &mut App) -> (input::Reader, io::PipeWriter) {
        let (read, write) = io::pipe().unwrap();
        app.display
            .prepare_reader(std::os::fd::OwnedFd::from(read).into(), input::StartupInput::default(), None)
            .unwrap();
        app.render_to(&mut Vec::new()).unwrap();
        (app.display.spawn_reader().unwrap(), write)
    }

    pub(super) async fn host_bytes(
        app: &mut App,
        reader: &mut input::Reader,
        host: &mut io::PipeWriter,
        bytes: &[u8],
        events: usize,
    ) {
        host.write_all(bytes).unwrap();
        for _ in 0..events {
            assert!(app.on_input(reader.recv().await.unwrap()).is_none());
        }
    }

    #[tokio::test]
    async fn closed_screen_only_offers_undo_after_draw() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, _, mut peer, _, _) = recovery_fixture().await;
            let (mut reader, mut host) = host_reader(&mut app);
            host.write_all(b"\x1dU").unwrap();
            let stale_prefix = reader.recv().await.unwrap();
            let stale_undo = reader.recv().await.unwrap();
            app.show_closed_session();
            host_bytes(&mut app, &mut reader, &mut host, b"\x1dU", 2).await;
            no_request(&mut peer).await;
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.target(), InputTarget::Pane(Some(1)));
            app.on_input(stale_prefix);
            app.on_input(stale_undo);
            no_request(&mut peer).await;
            host_bytes(&mut app, &mut reader, &mut host, b"\x1dU", 2).await;
            let undo = peer.next().await;
            assert_eq!(undo["method"], rex_core::session::close::UNDO_METHOD);
            assert_eq!(undo["payload"], json!({}));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn picker_enter_cannot_submit_new_session_prompt() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for repaint in [false, true] {
                let (mut app, _, mut peer, _, _) = recovery_fixture().await;
                app.show_closed_session();
                let (mut reader, mut host) = host_reader(&mut app);
                install_picker(&mut app, 1, vec![]);
                app.render_to(&mut Vec::new()).unwrap();
                host.write_all(b"n\r").unwrap();
                let new = reader.recv().await.unwrap();
                let enter = reader.recv().await.unwrap();
                assert!(matches!(enter.target, InputTarget::SessionPicker { .. }));
                app.on_input(new);
                if repaint {
                    app.render_to(&mut Vec::new()).unwrap();
                }
                app.on_input(enter);
                no_request(&mut peer).await;
                assert!(matches!(
                    app.overlay,
                    Some(Overlay::Prompt { kind: PromptKind::NewSession { connection: 1, .. }, .. })
                ));
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn new_session_prompt_can_paint_its_own_connection_without_an_open_view() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, _, mut peer, _, _) = recovery_fixture().await;
            app.show_closed_session();
            let (mut reader, mut host) = host_reader(&mut app);
            install_picker(&mut app, 1, vec![]);
            app.render_to(&mut Vec::new()).unwrap();
            assert!(matches!(app.display.target(), InputTarget::SessionPicker { connection: Some(1), .. }));
            host_bytes(&mut app, &mut reader, &mut host, b"nfix", 4).await;
            no_request(&mut peer).await;
            // No accepted view is necessary for a visible create prompt.
            assert!(!app.attachment.has_view_stamp());
            assert!(matches!(&app.overlay, Some(Overlay::Prompt { kind: PromptKind::NewSession { connection: 1, .. }, text }) if text == "fix"));
            assert!(app.render_frame(&mut BrokenFrame { fail_on_flush: true }, false, false).is_err());
            host_bytes(&mut app, &mut reader, &mut host, b"\r", 1).await;
            no_request(&mut peer).await;
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.target(), InputTarget::NewSessionPrompt { picker: app.picker_request, connection: 1 });
            host_bytes(&mut app, &mut reader, &mut host, b"ture\r", 5).await;
            let create = peer.next().await;
            assert_eq!(create["method"], "session.create");
            assert_eq!(create["payload"]["label"], "fixture");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn new_session_prompt_enter_reports_connection_change_after_repaint() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for reconnect in [true, false] {
                let (mut app, _, first, listener, mut events) = recovery_fixture().await;
                app.show_closed_session();
                open_new_session_prompt(&mut app, 1);
                drop(first);
                let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
                app.on_lost(why);
                let mut next = if reconnect {
                    let next = Peer::accept(&listener, 27, true).await;
                    assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
                    app.on_back(2, true);
                    assert!(app.accepts(2));
                    Some(next)
                } else {
                    None
                };
                app.render_to(&mut Vec::new()).unwrap();
                assert_eq!(app.display.target(), InputTarget::Pane(None));
                assert!(matches!(app.overlay, Some(Overlay::Prompt { .. })));
                key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED), "reconnect={reconnect}");
                assert!(app.overlay.is_none());
                if let Some(next) = &mut next {
                    no_request(next).await;
                }
                app.attachment.control().close();
            }
        })
        .await
        .unwrap();
    }

    fn splittable_window() -> Value {
        json!({"window_id":"a", "label":"build", "focused_block_id":"p", "layers":[{
            "kind":"tiled", "layout":{"block_id":"p"}, "blocks":[
                {"block_id":"p", "flavor":"fixture.placeholder", "owner":"fixture"}
            ]
        }]})
    }

    async fn reconnect_create_fence(resumed: bool, revision: u64) {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (listener, endpoint) = Peer::listen().await;
            let (connected, first) =
                tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, revision, false));
            let (ctl, mut events) = connected.unwrap();
            let (data_tx, _data) = stream::bounded_channel();
            let (msg_tx, mut msgs) = mpsc::unbounded_channel();
            let view = json!({"session_id":"s", "revision":4, "label":"main", "active_window_id":"a",
                "windows":[splittable_window()]});
            let mut app = App::new(endpoint, ctl.clone(), "s".into(), (1, view.clone()), (80, 24), data_tx, msg_tx);
            let (mut reader, mut host) = host_reader(&mut app);
            open_new_session_prompt(&mut app, 1);
            let old_prompt_target = app.display.target();
            let old_prompt = app.overlay.take();
            app.render_to(&mut Vec::new()).unwrap();
            prefix(&mut app);
            let old_prefix = app.prefix.take();
            let old_switch = app.attach_attempts.begin(Some("old"));
            let mut parser = input::Parser::default();
            let mut buffered = Vec::new();
            // Alt+] can look like the start of an OSC reply until a pause.
            parser.push(b"\x1b]\x1dc\x1d%", app.display.target(), &mut buffered);
            assert!(buffered.is_empty());
            let queued_creates = ['c', '%'].map(|command| {
                [
                    received_key(&app, KeyCode::Char(']'), KeyModifiers::CONTROL),
                    received_key(&app, KeyCode::Char(command), KeyModifiers::NONE),
                ]
            });
            app.overlay = old_prompt;
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.target(), old_prompt_target);
            drop(first);
            let mut next = Peer::accept(&listener, revision, resumed).await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            assert!(
                matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: r }) if r == resumed)
            );
            assert_eq!(ctl.connection(), 2);
            assert!(ctl.is_up());
            // The supervisor is live, but neither event has reached App.
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            app.render_to(&mut Vec::new()).unwrap();
            for command in ['%', 'c'] {
                prefix(&mut app);
                key(&mut app, KeyCode::Char(command), KeyModifiers::NONE);
                assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            }
            no_request(&mut next).await;

            // Enter on the recovered screen must not submit a prompt from the old connection.
            let old_prompt = Some(Overlay::Prompt {
                kind: PromptKind::NewSession { picker: app.picker_request, connection: 1 },
                text: "old".into(),
            });
            app.on_lost(why);
            app.on_back(2, resumed);
            let recovery = next.next().await;
            assert_eq!(recovery["method"], if resumed { "session.view" } else { "session.attach" });
            let old_view = json!({"session_id":"s", "revision":99, "label":"stale"});
            app.on_msg(AppMsg::View { connection: 1, session_id: "s".into(), view: Some(old_view.clone()) });
            app.on_msg(AppMsg::SessionOpened {
                connection: 1,
                seq: old_switch,
                session_id: "old".into(),
                view: Ok(old_view),
                created: false,
            });
            assert_eq!(app.attachment.raw_view(), &view);
            assert_eq!(app.attachment.session(), "s");
            if resumed {
                let inventory = next.next().await;
                assert_eq!(inventory["method"], "client.list");
                next.answer(&inventory, json!({"clients":[{"client_id":"fixture", "session_ids":["s"]}]})).await;
                app.on_msg(msgs.recv().await.unwrap());
            }
            app.render_to(&mut Vec::new()).unwrap();
            prefix(&mut app);
            key(&mut app, KeyCode::Char('c'), KeyModifiers::NONE);
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            no_request(&mut next).await;

            if resumed {
                // A same-revision reply is enough, but only after it has been painted.
                next.answer(&recovery, view.clone()).await;
            } else {
                let mut lower_revision = view.clone();
                lower_revision["revision"] = json!(1);
                next.answer(&recovery, json!({"view":lower_revision})).await;
            }
            app.on_msg(msgs.recv().await.unwrap());
            assert!(app.attachment.accepted_on(2));
            app.on_resize(0, 24);
            let mut empty = Vec::new();
            app.render_to(&mut empty).unwrap();
            assert!(empty.is_empty());
            assert_eq!(app.display.displayed(), None);
            assert_eq!(app.display.painted_revision(), 4);
            assert_eq!(app.display.target(), InputTarget::Pane(None));
            app.on_resize(80, 24);
            for fail_on_flush in [false, true] {
                assert!(app.render_frame(&mut BrokenFrame { fail_on_flush }, false, true).is_err());
                assert_eq!(app.display.displayed(), None);
                assert_eq!(app.display.painted_revision(), 4);
                assert_eq!(app.display.target(), InputTarget::Pane(None));
                host_bytes(&mut app, &mut reader, &mut host, b"\x1d%", 2).await;
                assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
                no_request(&mut next).await;
            }
            let mut bytes = Vec::new();
            app.render_to(&mut bytes).unwrap();
            assert!(!bytes.is_empty());
            assert_eq!(app.display.displayed(), Some(2));
            assert_eq!(app.display.painted_revision(), if resumed { 4 } else { 1 });
            parser.push(b"Q", app.display.target(), &mut buffered);
            parser.flush(&mut buffered);
            for received in buffered {
                app.on_input(received);
            }
            no_request(&mut next).await;
            // A command can also consist of two individually complete keys
            // from different reads on either side of the repaint.
            let mut mixed = Vec::new();
            parser.push(b"\x1d", InputTarget::Pane(Some(1)), &mut mixed);
            parser.push(b"c", InputTarget::Pane(Some(2)), &mut mixed);
            for received in mixed {
                app.on_input(received);
            }
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            for [prefix, command] in queued_creates {
                app.on_input(prefix);
                app.on_input(command);
                assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            }
            no_request(&mut next).await;

            app.overlay = old_prompt;
            app.status = None;
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            assert!(app.overlay.is_none());
            app.prefix = old_prefix;
            key(&mut app, KeyCode::Char('%'), KeyModifiers::NONE);
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            no_request(&mut next).await;

            for (command, method) in [('%', "session.new_split"), ('c', "session.new_window"), ('n', "session.create")]
            {
                if command == 'n' {
                    open_new_session_prompt(&mut app, 2);
                    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                } else {
                    host_bytes(&mut app, &mut reader, &mut host, &[0x1d, command as u8], 2).await;
                }
                let req = next.next().await;
                assert_eq!(req["method"], method);
                assert_eq!(req["payload"].get("idempotency_key").is_some(), revision >= 26);
                let payload = match command {
                    '%' => json!({"anchor_id":"p", "block_ids":["q"], "split_ids":["pq"],
                        "revision":app.attachment.revision() + 1}),
                    'n' => json!({"session_id":"created"}),
                    _ => json!({}),
                };
                next.answer(&req, payload).await;
                if command == '%' {
                    let msg = msgs.recv().await.unwrap();
                    assert!(matches!(msg, AppMsg::SplitDone(_)));
                    app.on_msg(msg);
                }
            }
            app.on_msg(msgs.recv().await.unwrap());
            let attach = next.next().await;
            assert_eq!(attach["method"], "session.attach");
            let new_view = json!({"session_id":"created", "revision":1, "windows":[]});
            next.answer(&attach, json!({"view":new_view})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "created");
            assert_eq!(app.display.displayed(), None);
            // A delayed read of the previous session may omit its ID in the reply.
            app.on_msg(AppMsg::View { connection: 2, session_id: "s".into(), view: Some(json!({"revision":99})) });
            assert_eq!(app.attachment.raw_view(), &new_view);
            let detach = next.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "s");
            no_request(&mut next).await;
            ctl.close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn old_screen_cannot_create_on_a_live_replacement_before_back() {
        tokio::join!(
            reconnect_create_fence(true, 20),
            reconnect_create_fence(false, 24),
            reconnect_create_fence(true, 25),
            reconnect_create_fence(true, 26),
            reconnect_create_fence(false, 27),
            reconnect_create_fence(true, 30)
        );
    }

    #[tokio::test]
    async fn host_replacement_fences_queued_work_with_identical_ids() {
        use futures_util::StreamExt;
        use tokio::sync::mpsc::error::TryRecvError;
        use tokio_tungstenite::tungstenite::Message;

        use crate::saved_hosts::Host;

        tokio::time::timeout(Duration::from_secs(5), async {
            let (listener_a, endpoint_a) = Peer::listen().await;
            let (listener_b, endpoint_b) = Peer::listen().await;
            let (connected, mut peer_a) =
                tokio::join!(Control::connect(&endpoint_a), Peer::accept(&listener_a, 27, false));
            let (ctl, mut events) = connected.unwrap();
            let view = json!({
                "session_id":"same-session", "label":"Fixture", "revision":1, "active_window_id":"w",
                "windows":[{"window_id":"w", "focused_block_id":"same-block", "layers":[{"blocks":[
                    {"block_id":"same-block", "flavor":"com.superlogical.terminal.shell"}
                ]}]}]
            });
            let (mut app, mut inbox) =
                workspace(endpoint_a.clone(), ctl, "same-session".into(), (1, view.clone()), (80, 24));
            assert!(app.accepts(1));
            let (mut reader, mut write) = host_reader(&mut app);
            write.write_all(b"aq\x1b[200~old paste").unwrap();
            let stale = reader.recv().await.unwrap();
            assert_eq!(stale.workspace, app.display.workspace());
            assert_eq!(stale.target.connection(), Some(1));
            app.msg_tx.send(AppMsg::Status("old host".into())).unwrap();
            app.data_tx
                .try_send(QueuedData {
                    generation: 1,
                    message: DataMsg::Closed { block: "same-block".into(), why: "old host".into() },
                })
                .unwrap();

            let hosts = vec![Host { id: "fixture-b".into(), name: "Fixture B".into(), address: endpoint_b.clone() }];
            let mut picker = Some(HostPicker::with_fixture_hosts(hosts, app.retired.clone()));
            let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            let active = picker.as_mut().unwrap();
            active.mark_painted(true);
            assert!(matches!(active.key(enter, &endpoint_a), Step::Stay));
            assert_eq!(active.pending_address(), Some(endpoint_b.as_str()));
            let (reply, mut peer_b) = tokio::join!(HostPicker::next(&mut picker), async {
                let mut peer = Peer::accept(&listener_b, 27, false).await;
                let request = peer.next().await;
                assert_eq!(request["method"], "session.bootstrap");
                peer.answer(
                    &request,
                    json!({"attach_all":{"sessions":[{"session_id":"same-session", "label":"Fixture"}]}}),
                )
                .await;
                peer
            });
            let active = picker.as_mut().unwrap();
            assert!(active.complete(reply).is_none());
            active.mark_painted(true);
            assert!(matches!(active.key(enter, &endpoint_a), Step::Stay));
            let (reply, ()) = tokio::join!(HostPicker::next(&mut picker), async {
                for method in ["session.attach", "session.view"] {
                    let request = peer_b.next().await;
                    assert_eq!(request["method"], method);
                    assert_eq!(request["payload"]["session_id"], "same-session");
                    peer_b.answer(&request, json!({"view":view})).await;
                }
            });
            let destination = picker.as_mut().unwrap().complete(reply).unwrap();
            let (next, next_inbox, next_events) = app.switch_host(destination);
            assert_eq!(inbox.messages.len(), 1);
            assert_eq!(inbox.data.len(), 1);
            app = next;
            inbox = next_inbox;
            drop(std::mem::replace(&mut events, next_events));
            assert!(matches!(inbox.messages.try_recv(), Err(TryRecvError::Empty)));
            assert!(matches!(inbox.data.try_recv(), Err(TryRecvError::Empty)));
            assert_eq!(app.attachment.endpoint(), endpoint_b);
            assert!(app.accepts(1));
            assert_eq!(app.attachment.raw_view(), &view);
            assert_ne!(app.display.workspace(), stale.workspace);
            let status = peer_b.next().await;
            assert_eq!(status["method"], "block.method");
            assert_eq!(status["payload"]["method"], "program_status");
            assert_eq!(status["payload"]["session_id"], "same-session");
            assert_eq!(status["payload"]["block_id"], "same-block");
            peer_b.answer(&status, json!({"records":[]})).await;
            app.render_to(&mut Vec::new()).unwrap();
            assert!(app.on_input(stale).is_none());
            let queued = reader.recv().await.unwrap();
            assert_ne!(queued.workspace, app.display.workspace());
            assert!(matches!(queued.input, Input::Key(k, _) if k.code == KeyCode::Char('q')));
            assert!(app.on_input(queued).is_none());
            no_request(&mut peer_b).await;

            write.write_all(b" trailing\rlines\x1b[201~b").unwrap();
            let fresh = reader.recv().await.unwrap();
            assert_eq!(fresh.workspace, app.display.workspace());
            assert!(app.on_input(fresh).is_none());
            let key = peer_b.next().await;
            assert_eq!(key["method"], "client.key");
            assert_eq!(key["payload"]["session_id"], "same-session");
            assert_eq!(key["payload"]["key"]["text"], "b");
            peer_b.answer(&key, json!({})).await;
            no_request(&mut peer_b).await;
            assert!(matches!(peer_a.0.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await
        .unwrap();
    }

    type RecoveryFixture =
        (App, mpsc::UnboundedReceiver<AppMsg>, Peer, tokio::net::TcpListener, mpsc::UnboundedReceiver<control::Event>);

    pub(super) async fn recovery_fixture() -> RecoveryFixture {
        recovery_fixture_with_view(json!({"session_id":"s", "revision":4, "label":"main", "windows":[]})).await
    }

    async fn recovery_fixture_with_view(view: Value) -> RecoveryFixture {
        recovery_fixture_at(27, view).await
    }

    pub(super) async fn recovery_fixture_at(api_revision: u64, view: Value) -> RecoveryFixture {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, first) =
            tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, api_revision, false));
        let (ctl, events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, msgs) = mpsc::unbounded_channel();
        let mut app = App::new(endpoint, ctl, "s".into(), (1, view), (80, 24), data_tx, msg_tx);
        app.render_to(&mut Vec::new()).unwrap();
        (app, msgs, first, listener, events)
    }

    async fn send_call_event(
        peer: &mut Peer,
        events: &mut mpsc::UnboundedReceiver<control::Event>,
        seq: u64,
        kind: &str,
        payload: &Value,
    ) -> control::Event {
        peer.send(json!({"type":"event", "seq":seq, "payload":{"type":kind, "payload":payload}})).await;
        tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap()
    }

    enum DeclineCase {
        Fast,
        Expired,
        Reconnect,
    }

    fn callback() -> (&'static str, Value) {
        (
            "client_call_requested",
            json!({"call_id":"remote-call", "server":"Lab Beta", "method":"session.list", "payload":{}}),
        )
    }

    fn unrouted_perform() -> (&'static str, Value) {
        ("client_perform_requested", json!({"call_id":"perform", "action":"fixture.unrouted", "timeout_ms":10000}))
    }

    async fn expect_unsupported_event((kind, mut payload): (&str, Value), case: DeclineCase) {
        let (mut app, _, mut peer, listener, mut events) = recovery_fixture().await;
        let mut event = send_call_event(&mut peer, &mut events, 1, kind, &payload).await;
        if matches!(case, DeclineCase::Reconnect) {
            let original = app.attachment.control().connection();
            drop(peer);
            peer = tokio::time::timeout(Duration::from_secs(5), Peer::accept(&listener, 27, true)).await.unwrap();
            let lost = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
            let back = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
            assert!(matches!(lost, control::Event::Lost(_)));
            assert!(matches!(back, control::Event::Back { connection, resumed: true }
                if connection == app.attachment.control().connection() && connection != original));
            // The socket can already be live before the frontend drains the held event.
            assert!(app.on_control(event).is_none());
            no_request(&mut peer).await;
            payload["call_id"] = json!("fresh-call");
            event = send_call_event(&mut peer, &mut events, 2, kind, &payload).await;
        }
        assert!(app.on_control(event).is_none());
        let reply = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.expect("missing client.reply");
        assert_eq!(reply["method"], "client.reply");
        assert_eq!(reply["payload"]["call_id"], payload["call_id"]);
        assert_eq!(reply["payload"]["error"]["code"], "not_supported");
        assert!(reply["payload"].get("result").is_none());
        if matches!(case, DeclineCase::Expired) {
            peer.send(json!({"type":"response", "id":reply["id"], "error":{"code":"not_found"}})).await;
        }
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn declines_cross_server_callback() {
        expect_unsupported_event(callback(), DeclineCase::Fast).await;
    }

    #[tokio::test]
    async fn declines_unrouted_perform() {
        expect_unsupported_event(unrouted_perform(), DeclineCase::Fast).await;
    }

    #[tokio::test]
    async fn callback_decline_stays_on_the_receiving_connection() {
        expect_unsupported_event(callback(), DeclineCase::Reconnect).await;
    }

    #[tokio::test]
    async fn perform_decline_stays_on_the_receiving_connection() {
        expect_unsupported_event(unrouted_perform(), DeclineCase::Reconnect).await;
    }

    #[tokio::test]
    async fn callback_decline_is_not_resubmitted_after_not_found() {
        expect_unsupported_event(callback(), DeclineCase::Expired).await;
    }

    #[tokio::test]
    async fn perform_decline_is_not_resubmitted_after_not_found() {
        expect_unsupported_event(unrouted_perform(), DeclineCase::Expired).await;
    }

    #[tokio::test]
    async fn shown_view_updates_only_for_the_current_session_at_its_revision_floor() {
        let (mut app, _, mut peer, _, _) = recovery_fixture().await;
        let original = app.attachment.raw_view().clone();
        for (source, session, view) in [
            (1, "s", json!({"session_id":"s", "revision":3})),
            (1, "s", json!({"session_id":"other", "revision":99})),
            (1, "other", json!({"revision":99})),
            (0, "s", json!({"revision":99})),
        ] {
            let epoch = app.display.epoch();
            app.on_msg(AppMsg::View { connection: source, session_id: session.into(), view: Some(view) });
            assert_eq!(app.attachment.raw_view(), &original);
            assert!(app.attachment.accepted_on(1));
            assert_eq!(app.display.epoch(), epoch);
        }
        let epoch = app.display.epoch();
        let equal = json!({"session_id":"s", "revision":4, "label":"equal"});
        app.on_view(1, equal.clone());
        assert_eq!(app.attachment.raw_view(), &equal);
        assert_eq!(app.display.epoch(), epoch);
        assert!(app.prev.is_some());
        let newer = json!({"revision":5, "label":"omitted ID"});
        app.on_view(1, newer.clone());
        assert_eq!(app.attachment.session(), "s");
        assert_eq!(app.attachment.raw_view(), &newer);
        assert!(app.attachment.accepted_on(1));
        assert_eq!(app.display.epoch(), epoch + 1);
        assert!(app.prev.is_some());
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn shown_view_retained_until_a_recovered_reply_even_at_a_lower_or_equal_revision() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for revision in [2, 4] {
                let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
                let original = app.attachment.raw_view().clone();
                drop(first);
                let mut next = Peer::accept(&listener, 27, true).await;
                let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
                app.on_lost(why);
                assert_eq!(app.attachment.session(), "s");
                assert_eq!(app.attachment.raw_view(), &original);
                assert!(!app.attachment.has_view_stamp());
                assert!(app.prev.is_some());
                assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
                app.on_back(2, true);
                assert_eq!(app.attachment.raw_view(), &original);
                assert!(!app.attachment.has_view_stamp());
                assert!(!app.attachment.reopen_failed());
                let read = next.next().await;
                assert_eq!(read["method"], "session.view");
                assert_eq!(read["payload"], json!({"session_id":"s"}));
                no_request(&mut next).await;
                let epoch = app.display.epoch();
                let recovered = json!({"revision":revision, "label":"recovered"});
                next.answer(&read, recovered.clone()).await;
                app.on_msg(msgs.recv().await.unwrap());
                assert_eq!(app.attachment.raw_view(), &recovered);
                assert_eq!(app.attachment.session(), "s");
                assert!(app.attachment.accepted_on(2));
                assert_eq!(app.display.epoch(), epoch + 1);
                assert!(app.prev.is_none());
                assert_eq!(app.display.displayed(), None);
                no_request(&mut next).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn shown_view_rereads_an_announced_revision_for_the_new_session_only_after_open() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            app.on_server_event(
                1,
                1,
                &json!({"type":"session_event", "payload":{"session_id":"other", "event":{
                    "type":"session_view_changed", "payload":{"revision":8}
                }}}),
            );
            assert_eq!(app.attachment.session(), "s");
            assert_eq!(app.attachment.revision(), 4);
            no_request(&mut peer).await;
            let seq = app.attach_attempts.begin(Some("other"));
            app.on_msg(AppMsg::SessionOpened {
                connection: 1,
                seq,
                session_id: "other".into(),
                created: false,
                view: Ok(json!({"session_id":"other", "revision":3})),
            });
            assert_eq!(app.attachment.session(), "other");
            assert!(app.attachment.accepted_on(1));
            let detach = peer.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"], json!({"session_id":"s"}));
            let read = peer.next().await;
            assert_eq!(read["method"], "session.view");
            assert_eq!(read["payload"], json!({"session_id":"other"}));
            peer.answer(&detach, json!({})).await;
            peer.answer(&read, json!({"session_id":"other", "revision":8})).await;
            app.on_msg(msgs.recv().await.unwrap());
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.revision(), 8);
            no_request(&mut peer).await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn empty_live_session_shows_recovery_shortcuts() {
        let empty = json!({"session_id":"s", "revision":4, "label":"main"});
        let (mut app, _msgs, peer, listener, mut events) = recovery_fixture_with_view(empty.clone()).await;
        let paint = |app: &mut App| {
            app.render_to(&mut Vec::new()).unwrap();
            let frame = app.prev.as_ref().unwrap();
            (0..frame.rows)
                .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let hint = "No windows in this session";
        let painted = paint(&mut app);
        assert!(painted.contains(hint));
        assert!(painted.contains(&format!("{} for a new window", app.bindings.shortcut(Command::NewWindow))));
        assert!(painted.contains(&format!("{} for sessions", app.bindings.shortcut(Command::Sessions))));

        app.bindings = Bindings::parse_fixture(br#"{"prefix":"ctrl+a","bindings":{"new-window":["v"]}}"#).unwrap();
        let painted = paint(&mut app);
        assert!(painted.contains("^a v for a new window"));
        assert!(painted.contains("^a s for sessions"));

        drop(peer);
        let Ok(Some(control::Event::Lost(why))) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await
        else {
            panic!("expected Lost");
        };
        app.on_lost(why);
        assert_eq!(app.attachment.raw_view(), &empty);
        assert!(!paint(&mut app).contains(hint), "retained offline view");
        let _resumed = tokio::time::timeout(Duration::from_secs(5), Peer::accept(&listener, 27, true)).await.unwrap();
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
        app.on_back(2, true);
        assert!(!paint(&mut app).contains(hint), "unconfirmed view");

        let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture_with_view(json!({"session_id":"s"})).await;
        assert!(!paint(&mut app).contains(hint), "missing revision on attach");
        app.on_view(1, json!({"revision":4, "windows":[]}));
        assert!(paint(&mut app).contains(hint), "explicit empty window list");
        app.attachment.note_change(1, "s", 5);
        assert!(!paint(&mut app).contains(hint), "newer view announced");
        for incomplete in [
            json!({"revision":5}),
            json!({"session_id":"s", "revision":5, "active_window_id":"w"}),
            json!({"session_id":"s", "revision":5, "windows":null}),
        ] {
            app.on_view(1, incomplete);
            assert!(!paint(&mut app).contains(hint), "incomplete window list");
        }
        app.on_view(1, json!({"revision":6, "windows":[{"window_id":"w", "layers":[]}]}));
        assert!(!paint(&mut app).contains(hint), "window exists without an active ID");
        app.on_view(1, json!({"session_id":"s", "revision":7, "label":"main"}));
        assert!(paint(&mut app).contains(hint), "server view after the last window exits");
        app.show_closed_session();
        let painted = paint(&mut app);
        assert!(painted.contains("Session closed"));
        assert!(!paint(&mut app).contains(hint));
    }

    #[tokio::test]
    async fn first_snapshot_waits_for_a_visible_focused_pane_and_synchronized_output() {
        let view = json!({
            "session_id":"s", "revision":4, "active_window_id":"w",
            "windows":[{"window_id":"w", "focused_block_id":"a", "layers":[{
                "kind":"tiled", "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                    "before":{"block_id":"a"}, "after":{"block_id":"b"}}},
                "blocks":[{"block_id":"a", "owner":"fixture"}, {"block_id":"b", "owner":"fixture"}]
            }]}]
        });
        let (mut app, ..) = recovery_fixture_with_view(view).await;
        assert!(!app.first_snapshot_ready());
        assert!(app.terminals.matches("a", 1));
        assert!(app.terminals.matches("b", 2));
        let terminal =
            ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 40, rows: 23, ..Default::default() })
                .unwrap();
        open_snapshot(&mut app, 1, "a", &terminal);
        assert!(app.first_snapshot_ready());
        open_snapshot(&mut app, 2, "b", &terminal);
        data_chunk(&mut app, 2, "b", b"\x1b[?2026hheld marker");
        let rect = app.placement.panes().find(|(block, _)| block == "b").unwrap().1;
        let row = |app: &App| {
            let frame = app.prev.as_ref().unwrap();
            (rect.x..rect.x + rect.w).map(|x| frame.get(x, rect.y).unwrap().text.as_str()).collect::<String>()
        };
        // Same gate as the run loop's fast paint: while it is closed the held frame is never drawn.
        if app.first_snapshot_ready() {
            app.render_to(&mut Vec::new()).unwrap();
        }
        assert!(!app.first_snapshot_ready());
        assert!(row(&app).starts_with("connecting…"));
        data_chunk(&mut app, 2, "b", b"\x1b[?2026l");
        assert!(app.first_snapshot_ready());
        app.render_to(&mut Vec::new()).unwrap();
        assert!(row(&app).starts_with("held marker"));
        app.display.on_control_lost();
        assert!(!app.first_snapshot_ready());
        app.render_to(&mut Vec::new()).unwrap();
        assert!(app.first_snapshot_ready());
        app.attachment.note_change(1, "s", 5);
        assert!(!app.first_snapshot_ready());
    }

    fn rendered_status(app: &App) -> String {
        let frame = app.prev.as_ref().unwrap();
        (0..frame.cols).map(|x| frame.get(x, frame.rows - 1).unwrap().text.as_str()).collect()
    }

    #[tokio::test]
    async fn bare_http_notice_is_shown_once_and_not_on_reconnect() {
        use futures_util::StreamExt;
        use rex_core::server::test_support::BARE_HOST_TEST_PORTS;
        use tokio::{net::TcpSocket, process::Command};
        use tokio_tungstenite::tungstenite::Message;

        const CHILD: &str = "REX_TEST_TUI_BARE_HTTP_NOTICE_CHILD";
        const HOST: &str = "127.0.0.1";
        const NOTICE: &str = "Connected over plain HTTP on port 7297. Rex does not encrypt this connection.";
        if std::env::var_os(CHILD).is_none() {
            let (listener, _) = Peer::listen().await;
            let closed = [(); 2].map(|()| {
                let socket = TcpSocket::new_v4().unwrap();
                socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
                socket
            });
            let [first, second] = closed.each_ref().map(|socket| socket.local_addr().unwrap().port());
            let http = listener.local_addr().unwrap().port();
            let name = module_path!().split_once("::").unwrap().1;
            // Apply the test-only port map without changing the other tests' environment.
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", &format!("{name}::bare_http_notice_is_shown_once_and_not_on_reconnect")])
                .env(CHILD, "1")
                .env(BARE_HOST_TEST_PORTS, format!("{first},{second},{http}"))
                .env_remove("REX_OX_API_REVISION")
                .kill_on_drop(true);
            tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(
                    async {
                        let out = child.output().await.unwrap();
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        assert!(
                            out.status.success() && stdout.contains("1 passed"),
                            "{stdout}\n{}",
                            String::from_utf8_lossy(&out.stderr),
                        );
                    },
                    async {
                        let view =
                            |revision| json!({"session_id":"s", "revision":revision, "label":"main", "windows":[]});
                        let mut first = Peer::accept(&listener, 27, false).await;
                        let attach = first.next().await;
                        assert_eq!(attach["method"], "session.attach");
                        first.answer(&attach, json!({"view":view(4)})).await;
                        // If the child fails its first-paint assertion, use its
                        // output rather than panicking on the closed socket.
                        let Some(Ok(Message::Text(read))) = first.0.next().await else { return };
                        let read: Value = serde_json::from_str(&read).unwrap();
                        assert_eq!(read["method"], "session.view");
                        first.answer(&read, view(5)).await;
                        drop(first);
                        let mut next = Peer::accept(&listener, 27, true).await;
                        let read = next.next().await;
                        assert_eq!(read["method"], "session.view");
                        next.answer(&read, view(6)).await;
                        while let Some(Ok(_)) = next.0.next().await {}
                    }
                );
            })
            .await
            .unwrap();
            return;
        }

        assert!(std::env::var_os(BARE_HOST_TEST_PORTS).is_some(), "missing loopback port map");
        let (ctl, mut events) = Control::connect_as(HOST, "rex-tui").await.unwrap();
        let connection = ctl.connection();
        let view = attach_on_connection(&ctl, connection, "s").await.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, mut msgs) = mpsc::unbounded_channel();
        let mut app = App::new(HOST.into(), ctl, "s".into(), (connection, view), (80, 24), data_tx, msg_tx);
        app.render_to(&mut Vec::new()).unwrap();
        assert!(rendered_status(&app).contains(NOTICE), "{}", rendered_status(&app));
        app.refresh_view(connection);
        app.on_msg(msgs.recv().await.unwrap());

        let lost = events.recv().await.unwrap();
        assert!(matches!(lost, control::Event::Lost(_)));
        assert!(app.on_control(lost).is_none());
        let back = events.recv().await.unwrap();
        assert!(matches!(back, control::Event::Back { connection: 2, resumed: true }));
        assert!(app.on_control(back).is_none());
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.revision(), 6);
        app.render_to(&mut Vec::new()).unwrap();
        assert!(!rendered_status(&app).contains(NOTICE));
    }

    #[tokio::test]
    async fn overlapping_paste_and_key_warnings_are_visible_at_80_columns() {
        for paste_first in [true, false] {
            let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
            let paste = |app: &mut App| {
                app.on_input(Received {
                    input: Input::PasteTooLarge,
                    workspace: app.display.reader_generation(),
                    target: app.display.target(),
                });
            };
            if paste_first {
                paste(&mut app);
                app.on_msg(AppMsg::Status(KEY_UNCONFIRMED.into()));
            } else {
                app.on_msg(AppMsg::Status(KEY_UNCONFIRMED.into()));
                paste(&mut app);
            }
            app.render_to(&mut Vec::new()).unwrap();
            let row = rendered_status(&app);
            assert!(row.contains(KEY_UNCONFIRMED_SHORT) && row.contains("Paste rejected"), "{row}");
        }
    }

    #[tokio::test]
    async fn a_new_paste_failure_is_visible_after_key_input_is_restored() {
        let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
        app.on_msg(AppMsg::Status(KEY_NOT_SENT.into()));
        assert_eq!(app.priority_notice(), Some(KEY_INPUT_RESTORED));
        app.on_input(Received {
            input: Input::PasteTooLarge,
            workspace: app.display.reader_generation(),
            target: app.display.target(),
        });
        app.render_to(&mut Vec::new()).unwrap();
        let row = rendered_status(&app);
        assert!(row.contains("Paste rejected") && row.contains(KEY_INPUT_RESTORED), "{row}");
    }

    #[tokio::test]
    async fn failed_session_recovery_outweighs_an_unrelated_status_at_80_columns() {
        let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
        app.on_msg(AppMsg::Status("Unknown command · ^] ? help".into()));
        app.attachment.lost("fixture loss".into());
        app.on_view_reply(1, None);
        app.render_to(&mut Vec::new()).unwrap();
        let row = rendered_status(&app);
        assert!(row.contains(SESSION_NOT_REOPENED) && row.contains(&app.bindings.shortcut(Command::Sessions)), "{row}");
        assert!(!row.contains("Unknown command"), "{row}");
    }

    #[tokio::test]
    async fn failed_session_recovery_does_not_hide_an_attachment_warning() {
        let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
        app.on_msg(AppMsg::Status(ATTACHMENT_UNCONFIRMED.into()));
        app.attachment.lost("fixture loss".into());
        app.on_view_reply(1, None);
        app.render_to(&mut Vec::new()).unwrap();
        let row = rendered_status(&app);
        assert!(row.contains(ATTACHMENT_UNCONFIRMED), "{row}");
    }

    #[tokio::test]
    async fn typing_after_output_returns_but_before_control_returns_shows_a_refusal() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let view = json!({
                "session_id":"s", "revision":4, "active_window_id":"w",
                "windows":[{"window_id":"w", "focused_block_id":"a", "layers":[{
                    "kind":"tiled", "layout":{"block_id":"a"},
                    "blocks":[{"block_id":"a", "flavor":session::SHELL_FLAVOR}]
                }]}]
            });
            let terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
            let (mut app, mut msgs, first, listener, mut events) = recovery_fixture_with_view(view).await;
            assert!(app.terminals.matches("a", 1));
            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            open_snapshot(&mut app, 1, "a", &terminal);
            data_chunk(&mut app, 1, "a", b"output returned");
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.target().connection(), None);
            app.on_input(Received {
                input: Input::PasteTooLarge,
                workspace: app.display.reader_generation(),
                target: app.display.target(),
            });
            app.render_to(&mut Vec::new()).unwrap();
            assert!(rendered_status(&app).contains("Paste rejected"));
            for kitty_code in [None, Some(u32::from('x'))] {
                app.host_key_events = kitty_code.is_some();
                let mut received = received_key(&app, KeyCode::Char('x'), KeyModifiers::NONE);
                received.input = Input::Key(
                    KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
                    KeyInfo { kitty_code, ..KeyInfo::default() },
                );
                app.on_input(received);
                if app.status.is_none() {
                    app.on_msg(msgs.recv().await.unwrap());
                }
                assert_eq!(app.priority_notice(), Some(KEY_NOT_SENT));
                app.render_to(&mut Vec::new()).unwrap();
                assert!(rendered_status(&app).contains(KEY_NOT_SENT), "{}", rendered_status(&app));
                assert!(app.paste_refused_until.is_some());
            }

            let mut next = Peer::accept(&listener, 27, true).await;
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, .. })));
            app.on_back(2, true);
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.priority_notice(), Some(KEY_NOT_SENT), "WELCOME alone is not enough");
            loop {
                let request = next.next().await;
                if request["method"] == "session.view" {
                    next.answer(&request, app.attachment.raw_view().clone()).await;
                    break;
                }
                assert_eq!(request["method"], "data.connect", "unexpected request: {request}");
            }
            app.on_msg(msgs.recv().await.unwrap());
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.target().connection(), Some(2));
            assert_eq!(app.priority_notice(), Some("Key not sent. You can type again."));
            let no_key = tokio::time::Instant::now() + Duration::from_millis(100);
            while let Ok(request) = tokio::time::timeout_at(no_key, next.next()).await {
                // Reopening streams and claiming panes can happen without terminal input.
                assert_ne!(request["method"], "client.key", "replayed key: {request}");
            }
            app.host_key_events = false;
            key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
            loop {
                let request = next.next().await;
                if request["method"] == "client.key" {
                    assert_eq!(request["payload"]["key"]["text"], "y");
                    next.answer(&request, json!({})).await;
                    break;
                }
            }
            app.on_msg(AppMsg::Status(KEY_UNCONFIRMED.into()));
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.priority_notice(), Some(KEY_UNCONFIRMED));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn retired_stream_events_cannot_change_a_replacement_pane() {
        let block = String::from("same-block");
        let view = json!({"windows":[{"layers":[{"blocks":[{"block_id":block,"flavor":session::SHELL_FLAVOR}]}]}]});
        let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view).await;
        app.ensure_stream(&block);
        let retired = 1;
        assert!(app.terminals.matches(&block, retired));
        let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(request["method"], "data.connect");
        app.reset_panes();
        app.ensure_stream(&block);
        let active = retired + 1;
        assert!(app.terminals.matches(&block, active));
        let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(request["method"], "data.connect");

        let terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
        open_snapshot(&mut app, active, &block, &terminal);
        data_chunk(&mut app, active, &block, b"\x1b]2;replacement\x07");
        for msg in [
            DataMsg::Open { block: block.clone(), nonce: 1 },
            DataMsg::Chunk { block: block.clone(), bytes: b"\x1b]2;retired\x07".to_vec() },
            DataMsg::Closed { block: block.clone(), why: rex_core::data::BLOCK_CLOSED.into() },
        ] {
            app.dirty = false;
            app.on_data(QueuedData { generation: retired, message: msg });
            let pane = app.terminals.pane(&block).unwrap();
            assert!(pane.ready());
            assert_eq!(pane.title().as_deref(), Some("replacement"));
            assert!(pane.error.is_none());
            assert!(!app.dirty);
        }
        app.on_data(QueuedData {
            generation: active,
            message: DataMsg::Chunk { block: block.clone(), bytes: b"\x1b]2;live\x07".to_vec() },
        });
        assert_eq!(app.terminals.pane(&block).unwrap().title().as_deref(), Some("live"));
        assert!(app.dirty);
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn the_picker_can_open_another_session_after_the_shown_one_disappears() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
            drop(first);
            let mut next = Peer::accept(&listener, 27, true).await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
            app.on_back(2, true);
            let failed = next.next().await;
            assert_eq!(failed["method"], "session.view");
            next.send(json!({"type":"response", "id":failed["id"], "error":{"code":"session_not_found"}})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.priority_notice(), Some(SESSION_NOT_REOPENED));
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.displayed(), None);
            key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
            app.render_to(&mut Vec::new()).unwrap();
            let row = rendered_status(&app);
            assert!(row.contains("Key not sent") && row.contains(&app.bindings.shortcut(Command::Sessions)), "{row}");
            assert!(!row.contains("reconnect"), "{row}");
            no_request(&mut next).await;
            app.status = None;
            assert_eq!(app.priority_notice(), Some(SESSION_NOT_REOPENED));

            prefix(&mut app);
            key(&mut app, KeyCode::Char('s'), KeyModifiers::NONE);
            let list = next.next().await;
            assert_eq!(list["method"], "session.list");
            next.answer(&list, json!({"sessions":[{"session_id":"other", "label":"other"}]})).await;
            let mut tick = tokio::time::interval(Duration::from_millis(16));
            while !matches!(&app.overlay, Some(Overlay::Sessions(picker)) if picker.numbered(0).is_some()) {
                tick.tick().await;
                app.poll_session_picker();
                app.render_to(&mut Vec::new()).unwrap();
            }
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.target().connection(), Some(2));
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let attach = next.next().await;
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "other");
            next.answer(&attach, json!({"view":{"session_id":"other", "revision":1, "windows":[]}})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "other");
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.displayed(), Some(2));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_later_event_can_recover_the_view_after_a_failed_read() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
            drop(first);
            let mut next = Peer::accept(&listener, 27, true).await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
            app.on_back(2, true);
            let failed = next.next().await;
            assert_eq!(failed["method"], "session.view");
            next.send(json!({"type":"response", "id":failed["id"], "error":{"code":"unavailable"}})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.priority_notice(), Some(SESSION_NOT_REOPENED));
            app.on_server_event(
                2,
                0,
                &json!({"type":"session_event", "payload":{"session_id":"s", "event":{
                    "type":"session_view_changed", "payload":{"revision":4}
                }}}),
            );
            let read = next.next().await;
            assert_eq!(read["method"], "session.view");
            next.answer(&read, app.attachment.raw_view().clone()).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.display.displayed(), None);
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.displayed(), Some(2));
            app.on_msg(AppMsg::View { connection: 2, session_id: "s".into(), view: None });
            assert!(app.priority_notice().is_none());
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    async fn attachment_inventory(peer: &mut Peer, ids: &[&str]) {
        let list = peer.next().await;
        assert_eq!(list["method"], "client.list");
        peer.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":ids}]})).await;
    }

    #[tokio::test]
    async fn a_late_attachment_invalidates_an_earlier_inventory() {
        tokio::time::timeout(Duration::from_secs(4), async {
            for delivered_first in [false, true] {
                let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
                let seq = app.attach_attempts.begin(Some("late"));
                app.on_msg(AppMsg::SessionOpened {
                    seq,
                    connection: 1,
                    created: false,
                    session_id: "late".into(),
                    view: Err(control::Unanswered { waited: Duration::from_secs(15) }.into()),
                });
                attachment_inventory(&mut peer, &["s"]).await;
                let earlier_inventory = msgs.recv().await.unwrap();
                let joined = json!({"type":"session_event","payload":{"session_id":"late","event":{
                    "type":"client_connected","payload":{"client_id":"fixture"}
                }}});
                if delivered_first {
                    app.on_server_event(1, 0, &joined);
                    app.on_msg(earlier_inventory);
                } else {
                    app.on_msg(earlier_inventory);
                    app.on_server_event(1, 0, &joined);
                }
                attachment_inventory(&mut peer, &["s", "late"]).await;
                app.on_msg(msgs.recv().await.unwrap());
                let detach = peer.next().await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "late");
                peer.answer(&detach, json!({})).await;
                app.on_msg(msgs.recv().await.unwrap());
                assert!(!app.attach_attempts.has_cleanups());
                app.on_server_event(1, 0, &joined);
                attachment_inventory(&mut peer, &["s", "late"]).await;
                app.on_msg(msgs.recv().await.unwrap());
                let detach = peer.next().await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "late");
                peer.answer(&detach, json!({})).await;
                app.on_msg(msgs.recv().await.unwrap());
                no_request(&mut peer).await;
                app.attachment.control().close();
            }
        })
        .await
        .unwrap();
    }

    async fn expect_session_request(peer: &mut Peer, method: &str, id: &str) -> Value {
        let request = peer.next().await;
        assert_eq!(request["method"], method);
        assert_eq!(request["payload"], json!({"session_id": id}));
        request
    }

    async fn answer_open(peer: &mut Peer, request: &Value, id: &str, revision: u64) {
        peer.answer(request, json!({"view":{"session_id":id, "revision":revision, "windows":[]}})).await;
    }

    #[tokio::test]
    async fn rename_draft_cannot_follow_a_delayed_session_switch() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            app.switch_from_picker("other".into(), 1, Some(1));
            let attach = expect_session_request(&mut peer, "session.attach", "other").await;
            prefix(&mut app);
            key(&mut app, KeyCode::Char('$'), KeyModifiers::NONE);
            key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
            assert!(matches!(&app.overlay, Some(Overlay::Prompt { text, .. }) if text == "mainx"));
            answer_open(&mut peer, &attach, "other", 5).await;
            app.on_msg(msgs.recv().await.unwrap());
            let detach = expect_session_request(&mut peer, "session.detach", "s").await;
            peer.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "other");
            app.render_to(&mut Vec::new()).unwrap();
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            assert!(app.overlay.is_none());
            no_request(&mut peer).await;

            prefix(&mut app);
            key(&mut app, KeyCode::Char('$'), KeyModifiers::NONE);
            key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let rename = peer.next().await;
            assert_eq!(rename["method"], "session.set_label");
            assert_eq!(rename["payload"], json!({"session_id":"other", "label":"y"}));
            peer.answer(&rename, json!({})).await;
            no_request(&mut peer).await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_paste_started_while_attaching_cannot_type_in_the_next_session() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            let (mut reader, mut host) = host_reader(&mut app);
            app.switch_from_picker("other".into(), 1, Some(1));
            let attach = expect_session_request(&mut peer, "session.attach", "other").await;
            host.write_all(b"a\x1b[200~old").unwrap();
            let previous = reader.recv().await.unwrap();
            answer_open(&mut peer, &attach, "other", 5).await;
            app.on_msg(msgs.recv().await.unwrap());
            expect_session_request(&mut peer, "session.detach", "s").await;
            app.render_to(&mut Vec::new()).unwrap();
            assert_ne!(previous.workspace, app.display.workspace());
            host.write_all(b" trailing\rlines\x1b[201~b").unwrap();
            let fresh = reader.recv().await.unwrap();
            assert_eq!(fresh, received_key(&app, KeyCode::Char('b'), KeyModifiers::NONE));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn superseded_switch_cleans_up_quietly_in_both_reply_orders() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for newest_first in [false, true] {
                let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
                app.switch_from_picker("older".into(), 1, Some(1));
                let older = expect_session_request(&mut peer, "session.attach", "older").await;
                app.switch_from_picker("newest".into(), 1, Some(1));
                let newest = expect_session_request(&mut peer, "session.attach", "newest").await;
                assert!(app.opening_session("older"));
                assert!(app.opening_session("newest"));
                let replies = [("older", older), ("newest", newest)];
                let mut shown = "s";
                for (id, request) in if newest_first { [1, 0] } else { [0, 1] }.map(|i| &replies[i]) {
                    answer_open(&mut peer, request, id, 5).await;
                    app.on_msg(msgs.recv().await.unwrap());
                    assert!(!app.opening_session(id));
                    let detach = if *id == "newest" {
                        shown = "newest";
                        "s"
                    } else {
                        attachment_inventory(&mut peer, &[shown, "older"]).await;
                        app.on_msg(msgs.recv().await.unwrap());
                        "older"
                    };
                    assert_eq!(app.attachment.session(), shown);
                    let request = expect_session_request(&mut peer, "session.detach", detach).await;
                    peer.answer(&request, json!({})).await;
                    app.on_msg(msgs.recv().await.unwrap());
                    assert!(app.status.is_none());
                    no_request(&mut peer).await;
                }
                assert_eq!(app.attachment.session(), "newest");
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn selecting_the_shown_session_cancels_the_switch_but_cleans_up_the_late_open() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            app.switch_from_picker("other".into(), 1, Some(1));
            let attach = expect_session_request(&mut peer, "session.attach", "other").await;
            app.switch_from_picker("s".into(), 1, Some(1));
            assert!(app.opening_session("other"));
            no_request(&mut peer).await;
            answer_open(&mut peer, &attach, "other", 5).await;
            app.on_msg(msgs.recv().await.unwrap());
            attachment_inventory(&mut peer, &["s", "other"]).await;
            app.on_msg(msgs.recv().await.unwrap());
            let detach = expect_session_request(&mut peer, "session.detach", "other").await;
            peer.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "s");
            assert!(app.status.is_none());
            no_request(&mut peer).await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_superseded_create_reports_created_but_not_opened_without_attaching_it() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            open_new_session_prompt(&mut app, 1);
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let create = peer.next().await;
            assert_eq!(create["method"], "session.create");
            assert_eq!(create["payload"]["label"], "w");
            assert_eq!(app.attach_attempts.target(), None);
            app.render_to(&mut Vec::new()).unwrap();
            app.switch_from_picker("other".into(), 1, Some(1));
            let attach = expect_session_request(&mut peer, "session.attach", "other").await;
            peer.answer(&create, json!({"session_id":"made"})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.status.as_deref(), Some(SESSION_CREATED_NOT_OPENED));
            assert_eq!(app.attach_attempts.target(), Some("other"));
            assert!(!app.opening_session("made"));
            no_request(&mut peer).await;
            answer_open(&mut peer, &attach, "other", 5).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "other");
            expect_session_request(&mut peer, "session.detach", "s").await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_superseded_reopen_of_the_shown_session_can_refresh_it_before_the_switch() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            let workspace = app.display.workspace();
            let reopen = app.attach_attempts.start_recovery("s");
            app.open_session(1, reopen, "s".into(), false);
            let refresh = expect_session_request(&mut peer, "session.attach", "s").await;
            app.switch_from_picker("other".into(), 1, Some(1));
            let attach = expect_session_request(&mut peer, "session.attach", "other").await;
            answer_open(&mut peer, &refresh, "s", 5).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "s");
            assert_eq!(app.attachment.revision(), 5);
            assert_eq!(app.display.workspace(), workspace);
            assert_eq!(app.attach_attempts.target(), Some("other"));
            no_request(&mut peer).await;
            answer_open(&mut peer, &attach, "other", 2).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "other");
            assert_eq!(app.attachment.revision(), 2);
            assert_eq!(app.display.workspace(), workspace + 1);
            expect_session_request(&mut peer, "session.detach", "s").await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn destruction_of_an_unshown_target_marks_only_its_socket_and_local_close_marks_all() {
        let (mut app, _, mut peer, _, _) = recovery_fixture().await;
        for (seq, connection, id) in [(1, 1, "other"), (2, 2, "other"), (3, 1, "s"), (4, 2, "s")] {
            app.attach_attempts.register_open(seq, connection, id);
        }
        let destroyed = json!({"type":"session_destroyed", "payload":{"session_id":"other"}});
        assert!(app.on_server_event(1, 1, &destroyed).is_none());
        assert!(app.attach_attempts.opening_destroyed(1));
        assert!(!app.attach_attempts.opening_destroyed(2));
        assert!(!app.attach_attempts.opening_destroyed(3));
        app.show_closed_session();
        assert!(app.attach_attempts.opening_destroyed(1));
        assert!(!app.attach_attempts.opening_destroyed(2));
        assert!(app.attach_attempts.opening_destroyed(3));
        assert!(app.attach_attempts.opening_destroyed(4));
        app.on_msg(AppMsg::SessionOpened {
            connection: 1,
            seq: 3,
            session_id: "s".into(),
            created: false,
            view: Ok(json!({"session_id":"s", "revision":7})),
        });
        assert!(app.attachment.is_closed());
        assert!(!app.opening_session("s"));
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn a_delayed_reverse_landing_releases_its_attach_after_a_newer_switch() {
        tokio::time::timeout(Duration::from_secs(5), async {
            fn focused(id: &str) -> Value {
                json!({"session_id":id, "revision":5, "active_window_id":"tab", "windows":[{
                    "window_id":"tab", "focused_block_id":"pane", "layers":[{
                        "kind":"tiled", "layout":{"block_id":"pane"},
                        "blocks":[{"block_id":"pane", "flavor":"org.example.fixture"}]
                    }]
                }]})
            }
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_with_view(focused("s")).await;
            prefix(&mut app);
            key(&mut app, KeyCode::Char('<'), KeyModifiers::SHIFT);
            let reverse = peer.next().await;
            assert_eq!(reverse["method"], "focus_history.reverse");
            peer.answer(
                &reverse,
                json!({"reversed":true,"cursor":7,"session_id":"history",
                                        "window_id":"tab","block_id":"pane"}),
            )
            .await;
            app.on_msg(msgs.recv().await.unwrap());
            let attach = expect_session_request(&mut peer, "session.attach", "history").await;
            peer.answer(&attach, json!({"view":focused("history")})).await;
            app.on_msg(msgs.recv().await.unwrap());
            let landing = expect_session_request(&mut peer, "session.view", "history").await;
            assert!(app.opening_session("history"));

            app.switch_from_picker("chosen".into(), 1, Some(1));
            let chosen = expect_session_request(&mut peer, "session.attach", "chosen").await;
            answer_open(&mut peer, &chosen, "chosen", 1).await;
            app.on_msg(msgs.recv().await.unwrap());
            let detach = expect_session_request(&mut peer, "session.detach", "s").await;
            peer.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert!(!app.navigation.pending());
            assert!(app.opening_session("history"));

            peer.answer(&landing, focused("history")).await;
            app.on_msg(msgs.recv().await.unwrap());
            attachment_inventory(&mut peer, &["chosen", "history"]).await;
            app.on_msg(msgs.recv().await.unwrap());
            let detach = expect_session_request(&mut peer, "session.detach", "history").await;
            peer.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "chosen");
            assert!(!app.opening_session("history"));
            assert!(app.status.is_none());
            no_request(&mut peer).await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn undo_from_an_old_selection_cannot_open_its_restored_session() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            app.undo_close(CommandContext { connection: Some(1), layout_epoch: None });
            let undo = peer.next().await;
            assert_eq!(undo["method"], "client.undo_close");
            assert_eq!(undo["payload"], json!({}));
            app.switch_from_picker("chosen".into(), 1, Some(1));
            let attach = expect_session_request(&mut peer, "session.attach", "chosen").await;
            peer.answer(&undo, json!({"session_id":"restored"})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.status.as_deref(), Some("Reopened"));
            assert_eq!(app.attachment.session(), "s");
            no_request(&mut peer).await;
            answer_open(&mut peer, &attach, "chosen", 5).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "chosen");
            expect_session_request(&mut peer, "session.detach", "s").await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn switching_away_during_reattach_cleans_up_after_the_attach_finishes() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
            drop(first);
            let mut peer = Peer::accept(&listener, 27, false).await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let Some(control::Event::Back { connection, resumed }) = events.recv().await else {
                panic!("expected Back")
            };
            app.on_back(connection, resumed);
            let recover = peer.next().await;
            assert_eq!(recover["method"], "session.attach");
            assert_eq!(recover["payload"]["session_id"], "s");
            let list = vec![session::SessionEntry { id: "other".into(), label: "other".into() }];
            install_picker(&mut app, connection, list);
            app.render_to(&mut Vec::new()).unwrap();
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let attach = peer.next().await;
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "other");
            peer.answer(&attach, json!({"view":{"session_id":"other", "windows":[]}})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.session(), "other");
            no_request(&mut peer).await;

            peer.answer(&recover, json!({"view":{"session_id":"s", "windows":[]}})).await;
            app.on_msg(msgs.recv().await.unwrap());
            attachment_inventory(&mut peer, &["s", "other"]).await;
            app.on_msg(msgs.recv().await.unwrap());
            let detach = peer.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "s");
            peer.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert!(!app.attach_attempts.has_cleanups());
            assert_eq!(app.attachment.session(), "other");
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_switch_cannot_commit_a_view_after_its_target_was_destroyed() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let (mut app, mut msgs, mut peer, _, mut events) = recovery_fixture().await;
            app.switch_from_picker("other".into(), 1, Some(1));
            let attach = peer.next().await;
            peer.send(json!({"type":"event", "payload":{"type":"session_destroyed","payload":{"session_id":"other"}}}))
                .await;
            peer.answer(
                &attach,
                json!({"view":{"session_id":"other", "windows":[{"layers":[{"blocks":[{"block_id":"pane"}]}]}]}}),
            )
            .await;
            // Let the reply win the select while destruction is still queued.
            let opened = msgs.recv().await.unwrap();
            assert!(app.deliver_msg(opened, &mut events).is_none());
            assert_eq!(app.attachment.session(), "s");
            assert_eq!(app.priority_notice(), Some(SESSION_NOT_OPENED));
            no_request(&mut peer).await;
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn interrupted_opens_report_failure_and_only_clean_up_a_resumed_client() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for (created, resumed, lost_first) in [(true, true, true), (true, false, false), (false, true, false), (false, false, true)] {
                let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
                if created {
                    open_new_session_prompt(&mut app, 1);
                    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                    let create = first.next().await;
                    assert_eq!(create["method"], "session.create");
                    first.answer(&create, json!({"session_id":"made"})).await;
                    app.on_msg(msgs.recv().await.unwrap());
                } else {
                    install_picker(&mut app, 1, vec![session::SessionEntry { id: "made".into(), label: "made".into() }]);
                    app.render_to(&mut Vec::new()).unwrap();
                    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                }
                let attach = first.next().await;
                assert_eq!(attach["method"], "session.attach");
                assert_eq!(attach["payload"]["session_id"], "made");
                drop(first);
                let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
                if lost_first {
                    app.on_lost(why.clone());
                }
                app.on_msg(msgs.recv().await.unwrap());
                assert!(app.attach_attempts.detach_state("made").is_some());
                if !lost_first {
                    app.on_lost(why);
                }
                assert_eq!(app.attachment.session(), "s");
                assert_eq!(app.status.as_deref(), Some(if created { SESSION_CREATED_NOT_OPENED } else { SESSION_NOT_OPENED }));

                let mut next = Peer::accept(&listener, 27, resumed).await;
                assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: r }) if r == resumed));
                app.on_back(2, resumed);
                if resumed {
                    // The view read and the inventory may run in either order.
                    for _ in 0..2 {
                        let read = next.next().await;
                        match read["method"].as_str() {
                            Some("client.list") => next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "made"]}]})).await,
                            Some("session.view") => assert_eq!(read["payload"]["session_id"], "s"),
                            _ => panic!("unexpected request {read}"),
                        }
                    }
                    app.on_msg(msgs.recv().await.unwrap());
                    let detach = next.next().await;
                    assert_eq!(detach["method"], "session.detach");
                    assert_eq!(detach["payload"]["session_id"], "made");
                    assert!(app.attach_attempts.detach_state("made").is_some());
                    next.answer(&detach, json!({})).await;
                    app.on_msg(msgs.recv().await.unwrap());
                } else {
                    let recover = next.next().await;
                    assert_eq!(recover["method"], "session.attach");
                    assert_eq!(recover["payload"]["session_id"], "s");
                }
                assert!(app.attach_attempts.detach_state("made").is_none());
                no_request(&mut next).await;
                app.attachment.control().close();
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn recovery_on_a_fresh_client_preserves_the_interrupted_picker_notice() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
            app.switch_from_picker("other".into(), 1, Some(1));
            assert_eq!(first.next().await["method"], "session.attach");
            drop(first);
            let mut next = Peer::accept(&listener, 27, false).await;
            for _ in 0..2 {
                app.on_control(events.recv().await.unwrap());
            }
            let recover = next.next().await;
            assert_eq!(recover["payload"]["session_id"], "s");
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.priority_notice(), Some(SESSION_NOT_OPENED));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn an_interrupted_picker_switch_superseded_by_success_is_cleaned_up_quietly() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for lost_first in [false, true] {
                let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
                for id in ["beta", "gamma"] {
                    let list = vec![session::SessionEntry { id: id.into(), label: id.into() }];
                    install_picker(&mut app, 1, list);
                    app.render_to(&mut Vec::new()).unwrap();
                    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                    let attach = first.next().await;
                    assert_eq!(attach["method"], "session.attach");
                    assert_eq!(attach["payload"]["session_id"], id);
                    if id == "gamma" {
                        first.answer(&attach, json!({"view":{"label":id, "windows":[]}})).await;
                        app.on_msg(msgs.recv().await.unwrap());
                    }
                }
                assert_eq!(app.attachment.session(), "gamma");
                let detach = first.next().await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "s");
                first.answer(&detach, json!({})).await;
                app.on_msg(msgs.recv().await.unwrap());
                drop(first);
                let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
                if lost_first {
                    app.on_lost(why.clone());
                }
                app.on_msg(msgs.recv().await.unwrap());
                assert!(app.status.is_none());
                assert!(app.attach_attempts.detach_state("beta").is_some());
                if !lost_first {
                    app.on_lost(why);
                }

                let mut next = Peer::accept(&listener, 27, true).await;
                assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
                app.on_back(2, true);
                for _ in 0..2 {
                    let read = next.next().await;
                    match read["method"].as_str() {
                        Some("client.list") => {
                            next.answer(
                                &read,
                                json!({"clients":[{"client_id":"fixture", "session_ids":["beta", "gamma"]}]}),
                            )
                            .await
                        }
                        Some("session.view") => assert_eq!(read["payload"]["session_id"], "gamma"),
                        _ => panic!("unexpected request {read}"),
                    }
                }
                app.on_msg(msgs.recv().await.unwrap());
                let detach = next.next().await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "beta");
                next.answer(&detach, json!({})).await;
                app.on_msg(msgs.recv().await.unwrap());
                assert!(app.attach_attempts.detach_state("beta").is_none());
                assert_eq!(app.attachment.session(), "gamma");
                assert!(app.status.is_none());
                no_request(&mut next).await;
                app.attachment.control().close();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn inconclusive_attachment_reads_are_retried_once() {
        tokio::time::timeout(Duration::from_secs(4), async {
            for still_inconclusive in [false, true] {
                let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
                app.track_unopened_session(1, 1, "made".into(), false);
                let first = peer.next().await;
                assert_eq!(first["method"], "client.list");
                peer.send(json!({"type":"response", "id":first["id"], "error":{"code":"unavailable"}})).await;
                let retry = peer.next().await;
                assert_eq!(retry["method"], "client.list");
                assert_ne!(first["id"], retry["id"]);
                let clients = if still_inconclusive {
                    json!([])
                } else {
                    json!([{"client_id":"fixture", "session_ids":["s", "made"]}])
                };
                peer.answer(&retry, json!({"clients":clients})).await;
                app.on_msg(msgs.recv().await.unwrap());
                if still_inconclusive {
                    assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
                    assert!(app.attach_attempts.detach_state("made").is_some());
                    app.reconcile_extra_attachments();
                } else {
                    let detach = peer.next().await;
                    assert_eq!(detach["method"], "session.detach");
                    assert_eq!(detach["payload"]["session_id"], "made");
                    peer.answer(&detach, json!({})).await;
                    app.on_msg(msgs.recv().await.unwrap());
                    assert!(app.attach_attempts.detach_state("made").is_none());
                    assert_ne!(app.status.as_deref(), Some(ATTACHMENT_UNCONFIRMED));
                }
                assert!(tokio::time::timeout(Duration::from_millis(350), peer.next()).await.is_err());
                app.attachment.control().close();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn an_unconfirmed_detach_is_checked_after_resume_before_any_new_detach() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for still_attached in [false, true] {
                let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
                app.track_unopened_session(1, 1, "made".into(), false);
                attachment_inventory(&mut first, &["s", "made"]).await;
                app.on_msg(msgs.recv().await.unwrap());
                let detach = first.next().await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "made");
                assert!(app.attach_attempts.detach_state("made").is_some());
                drop(first);
                let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
                app.on_lost(why);
                app.on_msg(msgs.recv().await.unwrap());
                assert!(app.attach_attempts.detach_state("made").is_some());

                let mut next = Peer::accept(&listener, 27, true).await;
                assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
                app.on_back(2, true);
                let ids: &[&str] = if still_attached { &["s", "made"] } else { &["s"] };
                for _ in 0..2 {
                    let read = next.next().await;
                    match read["method"].as_str() {
                        Some("client.list") => {
                            next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":ids}]})).await
                        }
                        Some("session.view") => assert_eq!(read["payload"]["session_id"], "s"),
                        _ => panic!("detached before checking the resumed client: {read}"),
                    }
                }
                app.on_msg(msgs.recv().await.unwrap());
                if still_attached {
                    let detach = next.next().await;
                    assert_eq!(detach["method"], "session.detach");
                    assert_eq!(detach["payload"]["session_id"], "made");
                    next.answer(&detach, json!({})).await;
                    app.on_msg(msgs.recv().await.unwrap());
                }
                assert!(app.attach_attempts.detach_state("made").is_none());
                no_request(&mut next).await;
                app.attachment.control().close();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_successful_switch_reconciles_the_previous_session_after_a_lost_detach() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
            let seq = app.attach_attempts.begin(Some("other"));
            app.on_msg(AppMsg::SessionOpened {
                connection: 1,
                seq,
                session_id: "other".into(),
                created: false,
                view: Ok(json!({"session_id":"other", "revision":1, "windows":[]})),
            });
            let detach = first.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "s");
            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let mut next = Peer::accept(&listener, 27, true).await;
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
            app.on_back(2, true);
            app.on_msg(msgs.recv().await.unwrap());
            for _ in 0..2 {
                let read = next.next().await;
                match read["method"].as_str() {
                    Some("client.list") => {
                        next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "other"]}]}))
                            .await
                    }
                    Some("session.view") => assert_eq!(read["payload"]["session_id"], "other"),
                    _ => panic!("unexpected request {read}"),
                }
            }
            app.on_msg(msgs.recv().await.unwrap());
            let detach = next.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "s");
            next.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert!(!app.attach_attempts.has_cleanups());
            assert_eq!(app.attachment.session(), "other");
            no_request(&mut next).await;
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_timed_out_detach_warns_and_cannot_be_retried_after_resume() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
            app.attach_attempts.seed_pending_detach(1, 1, "extra");
            app.on_msg(AppMsg::AttachmentDetached {
                connection: 1,
                seq: 1,
                session_id: "extra".into(),
                result: Err(control::Unanswered { waited: Duration::from_secs(15) }.into()),
            });
            assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
            no_request(&mut first).await;
            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let mut next = Peer::accept(&listener, 27, true).await;
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
            app.on_back(2, true);
            for _ in 0..2 {
                let read = next.next().await;
                match read["method"].as_str() {
                    Some("client.list") => {
                        next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "extra"]}]}))
                            .await
                    }
                    Some("session.view") => assert_eq!(read["payload"]["session_id"], "s"),
                    _ => panic!("unexpected request {read}"),
                }
            }
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
            assert!(app.attach_attempts.detach_state("extra").is_some());
            no_request(&mut next).await;
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn switching_back_waits_for_a_timed_out_detach_to_take_effect() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            seed_timed_out_detach(&mut app, 0, "old");
            for ids in [json!(["s", "old"]), json!([null]), json!(["s"])] {
                app.switch_from_picker("old".into(), 1, Some(1));
                let list = peer.next().await;
                assert_eq!(list["method"], "client.list");
                peer.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":ids}]})).await;
                app.on_msg(msgs.recv().await.unwrap());
                if ids != json!(["s"]) {
                    assert_eq!(app.priority_notice(), Some(DETACH_UNRESOLVED));
                    assert!(app.attach_attempts.detach_state("old").is_some());
                    no_request(&mut peer).await;
                }
            }
            let attach = peer.next().await;
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "old");
            assert!(app.attach_attempts.detach_state("old").is_none());
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    fn unanswered() -> anyhow::Error {
        control::Unanswered { waited: Duration::from_secs(15) }.into()
    }

    /// A cleanup whose detach was sent on connection 1 and then went unanswered.
    fn seed_timed_out_detach(app: &mut App, seq: u64, id: &str) {
        app.attach_attempts.seed_pending_detach(1, seq, id);
        app.on_msg(AppMsg::AttachmentDetached { connection: 1, seq, session_id: id.into(), result: Err(unanswered()) });
        assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
    }

    /// Receives the next reply and checks which connection, cleanup and session it is for.
    async fn checked(msgs: &mut mpsc::UnboundedReceiver<AppMsg>, at: u64, cleanup: u64, id: &str) -> AppMsg {
        let msg = msgs.recv().await.unwrap();
        match &msg {
            AppMsg::AttachmentChecked { connection, seq, session_id, .. }
            | AppMsg::AttachmentDetached { connection, seq, session_id, .. } => {
                assert_eq!((*connection, *seq, session_id.as_str()), (at, cleanup, id));
            }
            _ => panic!("expected a cleanup reply"),
        }
        msg
    }

    #[tokio::test]
    async fn an_absent_inventory_waits_for_the_late_join_and_then_detaches_once() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            let seq = app.attach_attempts.begin(Some("late"));
            app.on_msg(AppMsg::SessionOpened {
                connection: 1,
                seq,
                session_id: "late".into(),
                created: false,
                view: Err(unanswered()),
            });
            attachment_inventory(&mut peer, &["s"]).await;
            let absent = checked(&mut msgs, 1, seq, "late").await;
            app.on_msg(absent);
            no_request(&mut peer).await;

            let joined = json!({"type":"session_event","payload":{"session_id":"late","event":{
                "type":"client_connected","payload":{"client_id":"fixture"}
            }}});
            app.on_server_event(1, 0, &joined);
            attachment_inventory(&mut peer, &["s", "late"]).await;
            let present = checked(&mut msgs, 1, seq, "late").await;
            app.on_msg(present);
            let detach = expect_session_request(&mut peer, "session.detach", "late").await;
            peer.answer(&detach, json!({})).await;
            let done = checked(&mut msgs, 1, seq, "late").await;
            app.on_msg(done);
            no_request(&mut peer).await;
            assert_ne!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cleanup_replies_for_another_record_or_connection_are_ignored() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            app.track_unopened_session(1, 7, "extra".into(), false);
            let list = peer.next().await;
            assert_eq!(list["method"], "client.list");
            for (connection, seq) in [(1, 6), (0, 7), (2, 7)] {
                let session_id = "extra".to_owned();
                app.on_msg(AppMsg::AttachmentChecked { connection, seq, session_id, attached: Some(true) });
            }
            app.on_msg(AppMsg::AttachmentDetached {
                connection: 1,
                seq: 6,
                session_id: "extra".into(),
                result: Err(unanswered()),
            });
            no_request(&mut peer).await;
            assert!(app.status.is_none());

            peer.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "extra"]}]})).await;
            let present = checked(&mut msgs, 1, 7, "extra").await;
            app.on_msg(present);
            let detach = expect_session_request(&mut peer, "session.detach", "extra").await;
            app.on_msg(AppMsg::AttachmentDetached {
                connection: 1,
                seq: 6,
                session_id: "extra".into(),
                result: Ok(json!({})),
            });
            peer.answer(&detach, json!({})).await;
            let done = checked(&mut msgs, 1, 7, "extra").await;
            app.on_msg(done);
            no_request(&mut peer).await;
            assert!(app.status.is_none());
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cleanup_continues_on_a_resumed_client_and_is_dropped_by_a_fresh_one() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for resumed in [true, false] {
                let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
                app.track_unopened_session(1, 3, "extra".into(), false);
                let mut first = first;
                assert_eq!(first.next().await["method"], "client.list");
                drop(first);
                let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
                app.on_lost(why);
                let failed = checked(&mut msgs, 1, 3, "extra").await;
                assert!(matches!(failed, AppMsg::AttachmentChecked { attached: None, .. }));
                app.on_msg(failed);
                assert_ne!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));

                let mut next = Peer::accept(&listener, 27, resumed).await;
                assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: r }) if r == resumed));
                app.on_back(2, resumed);
                if resumed {
                    for _ in 0..2 {
                        let read = next.next().await;
                        match read["method"].as_str() {
                            Some("client.list") => {
                                next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "extra"]}]}))
                                    .await
                            }
                            Some("session.view") => assert_eq!(read["payload"]["session_id"], "s"),
                            _ => panic!("unexpected request {read}"),
                        }
                    }
                    let present = checked(&mut msgs, 2, 3, "extra").await;
                    app.on_msg(present);
                    let detach = expect_session_request(&mut next, "session.detach", "extra").await;
                    next.answer(&detach, json!({})).await;
                    let done = checked(&mut msgs, 2, 3, "extra").await;
                    app.on_msg(done);
                } else {
                    expect_session_request(&mut next, "session.attach", "s").await;
                }
                no_request(&mut next).await;
                app.attachment.control().close();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_join_during_a_detach_rechecks_only_after_the_detach_is_answered() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for still_attached in [false, true] {
                let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
                app.track_unopened_session(1, 4, "extra".into(), false);
                attachment_inventory(&mut peer, &["s", "extra"]).await;
                let present = checked(&mut msgs, 1, 4, "extra").await;
                app.on_msg(present);
                let detach = expect_session_request(&mut peer, "session.detach", "extra").await;

                let joined = json!({"type":"session_event","payload":{"session_id":"extra","event":{
                    "type":"client_connected","payload":{"client_id":"fixture"}
                }}});
                app.on_server_event(1, 0, &joined);
                no_request(&mut peer).await;

                peer.answer(&detach, json!({})).await;
                let done = checked(&mut msgs, 1, 4, "extra").await;
                app.on_msg(done);
                let ids: &[&str] = if still_attached { &["s", "extra"] } else { &["s"] };
                attachment_inventory(&mut peer, ids).await;
                let recheck = checked(&mut msgs, 1, 4, "extra").await;
                app.on_msg(recheck);
                if still_attached {
                    let detach = expect_session_request(&mut peer, "session.detach", "extra").await;
                    peer.answer(&detach, json!({})).await;
                    let done = checked(&mut msgs, 1, 4, "extra").await;
                    app.on_msg(done);
                }
                no_request(&mut peer).await;
                assert!(app.status.is_none());
                app.attachment.control().close();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn an_inventory_never_detaches_the_shown_or_wanted_session() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            let reopen = app.attach_attempts.begin(Some("s"));
            app.on_msg(AppMsg::SessionOpened {
                connection: 1,
                seq: reopen,
                session_id: "s".into(),
                created: false,
                view: Err(unanswered()),
            });
            no_request(&mut peer).await;
            let wanted = app.attach_attempts.begin(Some("wanted"));
            app.track_unopened_session(1, wanted, "wanted".into(), false);
            no_request(&mut peer).await;

            app.track_unopened_session(1, 9, "other".into(), false);
            for _ in 0..2 {
                attachment_inventory(&mut peer, &["s", "wanted", "other"]).await;
            }
            let mut replies = Vec::new();
            for _ in 0..2 {
                replies.push(msgs.recv().await.unwrap());
            }
            replies.sort_by_key(|msg| match msg {
                AppMsg::AttachmentChecked { seq, session_id, .. } => (*seq, session_id.clone()),
                _ => panic!("expected an inventory reply"),
            });
            assert!(matches!(&replies[0], AppMsg::AttachmentChecked { connection: 1, seq, session_id, .. } if *seq == reopen && session_id == "s"));
            assert!(matches!(&replies[1], AppMsg::AttachmentChecked { connection: 1, seq: 9, session_id, .. } if session_id == "other"));
            for reply in replies {
                app.on_msg(reply);
            }
            let detach = expect_session_request(&mut peer, "session.detach", "other").await;
            peer.answer(&detach, json!({})).await;
            let done = checked(&mut msgs, 1, 9, "other").await;
            app.on_msg(done);
            no_request(&mut peer).await;
            assert_eq!(app.attach_attempts.target(), Some("wanted"));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_timed_out_detach_survives_resume_and_revisits_until_confirmed_absent() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
            seed_timed_out_detach(&mut app, 2, "old");
            no_request(&mut first).await;
            for ids in [json!(["s", "old"]), json!([null])] {
                app.switch_from_picker("old".into(), 1, Some(1));
                let list = first.next().await;
                assert_eq!(list["method"], "client.list");
                first.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":ids}]})).await;
                app.on_msg(msgs.recv().await.unwrap());
                assert_eq!(app.priority_notice(), Some(DETACH_UNRESOLVED));
                no_request(&mut first).await;
            }

            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let mut next = Peer::accept(&listener, 27, true).await;
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
            app.on_back(2, true);
            for _ in 0..2 {
                let read = next.next().await;
                match read["method"].as_str() {
                    Some("client.list") => {
                        next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "old"]}]}))
                            .await
                    }
                    Some("session.view") => {
                        assert_eq!(read["payload"]["session_id"], "s");
                        next.answer(&read, json!({"session_id":"s", "revision":4, "label":"main", "windows":[]})).await
                    }
                    _ => panic!("unexpected request {read}"),
                }
            }
            for _ in 0..2 {
                app.on_msg(msgs.recv().await.unwrap());
            }
            assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
            no_request(&mut next).await;

            app.render_to(&mut Vec::new()).unwrap();
            app.switch_from_picker("old".into(), 2, Some(2));
            let list = next.next().await;
            assert_eq!(list["method"], "client.list");
            next.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":["s"]}]})).await;
            app.on_msg(msgs.recv().await.unwrap());
            expect_session_request(&mut next, "session.attach", "old").await;
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn resuming_a_fresh_client_still_needs_attach_if_its_first_back_was_skipped() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, _msgs, first, listener, mut events) = recovery_fixture().await;
            drop(first);
            let second = Peer::accept(&listener, 27, false).await;
            drop(second);
            let mut third = Peer::accept(&listener, 27, true).await;
            for (expected, expected_resume) in [(2, false), (3, true)] {
                let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
                app.on_lost(why);
                let Some(control::Event::Back { connection, resumed }) = events.recv().await else {
                    panic!("expected Back");
                };
                assert_eq!((connection, resumed), (expected, expected_resume));
                app.on_back(connection, resumed);
                if expected == 2 {
                    assert_eq!(
                        app.attachment.generation(),
                        1,
                        "a superseded Back cannot advance the accepted handshake"
                    );
                    assert!(app.attachment.offline_reason().is_some());
                }
            }
            assert!(app.accepts(3));
            let attach = third.next().await;
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "s");
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_destruction_delivered_before_lost_still_detaches() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let (mut app, _msgs, mut first, listener, mut events) = recovery_fixture().await;
            first
                .send(json!({"type":"event", "payload":{"type":"session_destroyed", "payload":{"session_id":"s"}}}))
                .await;
            let Some(control::Event::Server { connection, event, .. }) = events.recv().await else {
                panic!("expected destruction")
            };
            drop(first);
            let _next = Peer::accept(&listener, 27, false).await;
            assert!(!app.accepts(connection));
            assert_eq!(app.on_server_event(connection, 0, &event).as_deref(), Some("the session was destroyed"));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn destruction_on_a_superseded_resume_still_detaches() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let (mut app, _, first, listener, mut events) = recovery_fixture().await;
            drop(first);
            let mut second = Peer::accept(&listener, 27, true).await;
            second
                .send(json!({"type":"event", "payload":{"type":"session_destroyed", "payload":{"session_id":"s"}}}))
                .await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let Some(control::Event::Back { connection, resumed }) = events.recv().await else {
                panic!("expected Back")
            };
            let Some(control::Event::Server { connection: source, event, .. }) = events.recv().await else {
                panic!("expected destruction")
            };
            drop(second);
            let _third = Peer::accept(&listener, 27, true).await;
            app.on_back(connection, resumed);
            assert_eq!(app.on_server_event(source, 0, &event).as_deref(), Some("the session was destroyed"));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    async fn create_timeout_row(key: Option<char>, method: &str) -> String {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, _events) = connected.unwrap();
        let ctl = ctl.with_short_reply_deadline();
        let (data_tx, _data_rx) = stream::bounded_channel();
        let (msg_tx, mut msgs) = mpsc::unbounded_channel();
        let view = json!({"label":"main", "active_window_id":"a", "windows":[
            splittable_window(), {"window_id":"b", "label":"test"}
        ]});
        let mut app = App::new(endpoint, ctl.clone(), "fixture".into(), (1, view), (80, 24), data_tx, msg_tx);
        app.render_to(&mut Vec::new()).unwrap();
        if let Some(command) = key {
            prefix(&mut app);
            self::key(&mut app, KeyCode::Char(command), KeyModifiers::NONE);
        } else {
            open_new_session_prompt(&mut app, 1);
            self::key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        }
        let request = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
        assert_eq!(request["method"], method);
        // Keep the socket open so the reply wait expires without disconnecting.
        let notice = tokio::time::timeout(Duration::from_secs(4), msgs.recv()).await.unwrap().unwrap();
        app.on_msg(notice);
        let mut frame = Frame::new(80, 1);
        app.draw_status(&mut frame, 0);
        ctl.close();
        let row: String = (0..frame.cols).map(|x| frame.get(x, 0).unwrap().text.as_str()).collect();
        assert!(row.starts_with(" main  1:build  2:test "), "{row:?}");
        row
    }

    #[tokio::test]
    async fn unconfirmed_create_status_is_drawn_at_80_columns() {
        let (split, session) = tokio::join!(
            create_timeout_row(Some('%'), "session.new_split"),
            create_timeout_row(None, "session.create"),
        );
        assert!(split.ends_with(" Rex did not confirm the new pane. Check the tab. "), "{split:?}");
        assert!(session.ends_with(" Session not confirmed. Check the session list. "), "{session:?}");
    }

    #[tokio::test]
    async fn a_refused_create_shows_the_server_reason() {
        tokio::time::timeout(Duration::from_secs(4), async {
            let view = json!({"session_id":"s", "revision":4, "label":"main", "active_window_id":"a",
                "windows":[splittable_window()]});
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_with_view(view).await;
            for command in ['%', '%', 'c', 'n'] {
                if command == 'n' {
                    open_new_session_prompt(&mut app, 1);
                    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                } else {
                    prefix(&mut app);
                    key(&mut app, KeyCode::Char(command), KeyModifiers::NONE);
                }
                let request = peer.next().await;
                peer.send(json!({"type":"response", "id":request["id"],
                    "error":{"code":"forbidden", "message":"session limit\nreached"}}))
                    .await;
                app.on_msg(msgs.recv().await.unwrap());
                assert_eq!(app.status.as_deref(), Some("forbidden: session limit reached"));
                let mut narrow = Frame::new(32, 1);
                app.draw_status(&mut narrow, 0);
                let row: String = (0..narrow.cols).map(|x| narrow.get(x, 0).unwrap().text.as_str()).collect();
                assert!(row.starts_with(" forbidden: session limit"), "{row:?}");
            }
            open_new_session_prompt(&mut app, 1);
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let request = peer.next().await;
            peer.send(json!({"type":"response", "id":request["id"],
                "error":{"code":"forbidden", "message":"session limit reached"}}))
                .await;
            let refused = msgs.recv().await.unwrap();
            app.on_lost("disconnected".into());
            app.on_msg(refused);
            assert_eq!(app.status.as_deref(), Some("forbidden: session limit reached"));
            app.attachment.control().close();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn unconfirmed_new_window_names_the_window_and_where_to_check() {
        let row = create_timeout_row(Some('c'), "session.new_window").await;
        assert!(row.ends_with(" Window not confirmed. Check the window list. "), "{row:?}");
    }

    // A terminal that appears in the tab this client already shows can belong
    // to the client that restored it, so sizing it must not take it.
    #[tokio::test]
    async fn sizing_a_terminal_restored_into_the_shown_tab_does_not_take_it() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let terminal =
                |id: &str| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "owner": "peer"});
            let shown = |revision: u64, layout: Value, blocks: Vec<Value>| {
                json!({
                    "session_id":"s", "revision":revision, "active_window_id":"w",
                    "windows":[{"window_id":"w", "layers":[{"kind":"tiled", "layout":layout, "blocks":blocks}]}]
                })
            };
            let split = json!({"split":{
                "direction":"horizontal", "ratio":0.5,
                "before":{"block_id":"p"}, "after":{"block_id":"q"}
            }});
            let (listener, endpoint) = Peer::listen().await;
            let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
            let (ctl, _events) = connected.unwrap();
            let (data_tx, _data) = stream::bounded_channel();
            let (msg_tx, _msgs) = mpsc::unbounded_channel();
            let attached = shown(1, json!({"block_id":"p"}), vec![terminal("p")]);
            let mut app = App::new(endpoint, ctl.clone(), "s".into(), (1, attached), (80, 24), data_tx, msg_tx);
            app.on_view(1, shown(2, split, vec![terminal("p"), terminal("q")]));
            app.render_to(&mut Vec::new()).unwrap();

            let (mut takes, mut resized) = (Vec::new(), Vec::new());
            while let Ok(request) = tokio::time::timeout(Duration::from_millis(150), peer.next()).await {
                let payload = &request["payload"];
                match request["method"].as_str() {
                    Some("session.own_block") => takes.push(payload["block_ids"][0].as_str().unwrap().to_owned()),
                    Some("block.method") if payload["method"] == "resize" => {
                        resized.push(payload["block_id"].as_str().unwrap().to_owned());
                    }
                    _ => {}
                }
            }
            assert_eq!(takes, ["p"], "the terminal present at attach keeps its first take");
            assert!(resized.contains(&"p".to_owned()), "{resized:?}");
            assert!(resized.contains(&"q".to_owned()), "{resized:?}");
            ctl.close();
        })
        .await
        .unwrap();
    }
}
