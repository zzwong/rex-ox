//! The Pair Device sheet's pairing-link session: one dedicated control
//! connection for the sheet's life, a status poll each second, and the
//! state that decides what the sheet shows.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use gpui_kit::{prelude::*, *};
use rex_core::{
    server,
    session::{self, DeviceId, PairingFailure, PairingLink, PairingRequest, PairingStatus, ServerStatus, display_name},
};
use serde_json::json;
use tokio::{
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
    time::Instant,
};

use super::{
    Modal, SettingsWindow, can_open_pair,
    model::{Page, Section, ServerLiveLoad},
};
use crate::workspace::write_explicit_clipboard;

pub(super) const SENTENCE_TUNNEL: &str = "This link works through a tunnel operated by Superlogical.";
const POLL_INTERVAL: Duration = Duration::from_secs(1);

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChoiceAction {
    Approve,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SheetPhase {
    Tailscale,
    Opening,
    LinkReady,
    Waiting,
    Approved,
    Rejected,
    DeviceGaveUp,
    Expired,
    OpenUnconfirmed,
    OpenFailed,
    ChoiceChecking,
    LostContact,
    ServerChanged,
    ServerRestarted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SheetStart {
    PollOnly,
    OpenLink,
}

#[derive(Debug)]
enum SheetCommand {
    OpenLink,
    Approve(DeviceId),
    Reject(DeviceId),
    CheckAgain,
    Shutdown { close: bool },
}

#[derive(Clone, Debug)]
struct StatusSnapshot {
    instance_id: String,
    status: PairingStatus,
    expired: bool,
}

#[derive(Debug)]
enum OpenFailure {
    Unknown,
    CouldNotComeOnline { error: Option<String> },
    NotSupported,
}

#[derive(Debug)]
enum ChoiceOutcome {
    Ok(PairingStatus),
    AlreadyHandled(Option<StatusSnapshot>),
    Unconfirmed(Option<StatusSnapshot>),
    Failed,
}

enum SheetEvent {
    Status(StatusSnapshot),
    Opened { instance_id: String, link: PairingLink, status: PairingStatus },
    OpenFailed { failure: OpenFailure, status: Option<StatusSnapshot> },
    ChoiceChecking { action: ChoiceAction },
    ChoiceDone { action: ChoiceAction, outcome: ChoiceOutcome },
    LostContact,
}

struct SheetSession {
    id: u64,
    commands: UnboundedSender<SheetCommand>,
    shutting_down: Arc<AtomicBool>,
}

pub(crate) struct PairingSheet {
    pub(super) endpoint: String,
    pub(super) instance_id: Option<String>,
    pub(super) review: bool,
    pub(super) phase: SheetPhase,
    session: Option<SheetSession>,
    pub(super) link: Option<PairingLink>,
    pub(super) request: Option<PairingRequest>,
    pub(super) approved_name: Option<String>,
    pub(super) open_failed_error: Option<String>,
    pub(super) open_not_supported: bool,
    /// The `open_until` that our successful `server.pairing.open` returned.
    pub(super) our_open_until: Option<String>,
    /// The `open_until` of the latest status read, which another `open` can replace.
    latest_open_until: Option<String>,
    unconfirmed: HashMap<String, ChoiceAction>,
    pending_choice: Option<ChoiceAction>,
    pending_target: Option<DeviceId>,
    announced_request: Option<DeviceId>,
    lost_from: SheetPhase,
    pub(super) notice: Option<(&'static str, u64)>,
}

impl PairingSheet {
    fn new(endpoint: String, instance_id: Option<String>, review: bool, phase: SheetPhase) -> Self {
        Self {
            endpoint,
            instance_id,
            review,
            phase,
            session: None,
            link: None,
            request: None,
            approved_name: None,
            open_failed_error: None,
            open_not_supported: false,
            our_open_until: None,
            latest_open_until: None,
            unconfirmed: HashMap::new(),
            pending_choice: None,
            pending_target: None,
            announced_request: None,
            lost_from: phase,
            notice: None,
        }
    }

    fn owns_window(&self) -> bool {
        !self.review && self.our_open_until.is_some() && self.our_open_until == self.latest_open_until
    }

    pub(super) fn request_disabled(&self, id: &DeviceId) -> bool {
        self.unconfirmed.contains_key(id.as_str())
    }

    pub(super) fn unconfirmed_note(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|request| self.unconfirmed.get(request.device_id.as_str()) == Some(&ChoiceAction::Approve))
    }
}

pub(super) fn approved_copy(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("“{name}” is paired."),
        None => "The device is paired.".to_owned(),
    }
}

pub(super) fn link_expiry_note(open_until: Option<&str>, now: SystemTime) -> Option<String> {
    let at = crate::activity::parse_rfc3339(open_until?)?;
    let secs = at.duration_since(now).map_or(0, |left| left.as_secs());
    if secs < 60 {
        Some("The link works for one device and expires in less than a minute.".to_owned())
    } else {
        Some(format!("The link works for one device and expires in {} min.", secs.div_ceil(60)))
    }
}

fn parse_status_reply(reply: &serde_json::Value) -> anyhow::Result<(String, PairingStatus)> {
    let status = ServerStatus::parse(reply);
    anyhow::ensure!(
        reply["pid"].as_u64().is_some_and(|pid| pid > 0)
            && !status.instance_id.trim().is_empty()
            && reply["session_count"].is_u64(),
        "Invalid server.status reply."
    );
    let pairing = PairingStatus::parse(&reply["pairing"])
        .ok_or_else(|| anyhow::anyhow!("The Rex server didn't report pairing status."))?;
    Ok((status.instance_id, pairing))
}

fn parse_time(raw: Option<&str>) -> Option<SystemTime> {
    raw.and_then(crate::activity::parse_rfc3339)
}

struct Worker {
    endpoint: String,
    ctl: rex_core::control::Control,
    events: UnboundedSender<SheetEvent>,
    instance_id: Option<String>,
    tracked_open_until: Option<SystemTime>,
    polling: bool,
    next_tick: Instant,
    reconnect_until: Option<Instant>,
    shutting_down: Arc<AtomicBool>,
    window_closed_on_shutdown: bool,
}

impl Worker {
    async fn read_status(&self) -> anyhow::Result<(String, PairingStatus)> {
        let connection = self.ctl.connection();
        let reply = self.ctl.call_on_connection(connection, "server.status", json!({})).await?;
        parse_status_reply(&reply)
    }

    async fn read_fresh_status(&self) -> Option<StatusSnapshot> {
        read_status_once(&self.endpoint)
            .await
            .ok()
            .map(|(instance_id, status)| make_snapshot(instance_id, status, self.tracked_open_until))
    }

    fn snapshot(&self, instance_id: String, status: PairingStatus) -> StatusSnapshot {
        make_snapshot(instance_id, status, self.tracked_open_until)
    }

    fn remember_deadline(&mut self, status: &PairingStatus) {
        if let Some(until) = parse_time(status.open_until.as_deref()) {
            self.tracked_open_until = Some(until);
        }
    }

    fn set_polling_from_status(&mut self, status: &PairingStatus, expired: bool) {
        let window_open = parse_time(status.open_until.as_deref()).is_some_and(|until| until > SystemTime::now());
        self.polling = !expired && (status.request.is_some() || window_open);
        if self.polling {
            self.next_tick = Instant::now() + POLL_INTERVAL;
        }
    }

    async fn poll_once(&mut self) {
        let result = match self.read_status().await {
            Ok(result) => result,
            Err(_) => {
                self.polling = false;
                let _ = self.events.send(SheetEvent::LostContact);
                // A server restart drops the dedicated connection while the
                // supervisor backs off. While short-lived connections still
                // fail, watch for the restarted server; the first server that
                // answers either has a new instance or stays LostContact.
                if !self.ctl.is_up() {
                    self.reconnect_until = Some(Instant::now() + Duration::from_secs(6));
                }
                return;
            }
        };
        let (instance_id, status) = result;
        if self.instance_id.as_deref() != Some(instance_id.as_str()) {
            self.polling = false;
            let snapshot = self.snapshot(instance_id, status);
            let _ = self.events.send(SheetEvent::Status(snapshot));
            return;
        }
        self.remember_deadline(&status);
        let expired =
            status.request.is_none() && self.tracked_open_until.is_some_and(|until| SystemTime::now() >= until);
        if expired {
            self.polling = false;
        }
        let snapshot = self.snapshot(instance_id, status);
        let _ = self.events.send(SheetEvent::Status(snapshot));
    }

    async fn watch_reconnect(&mut self) {
        let Some(until) = self.reconnect_until else {
            return;
        };
        let read = if self.ctl.is_up() {
            tokio::time::timeout(Duration::from_millis(500), self.read_status()).await
        } else {
            tokio::time::timeout(Duration::from_millis(500), read_status_once(&self.endpoint)).await
        };
        match read {
            Ok(Ok((instance_id, status))) => {
                self.reconnect_until = None;
                if self.instance_id.as_deref() != Some(instance_id.as_str()) {
                    self.polling = false;
                    let snapshot = self.snapshot(instance_id, status);
                    let _ = self.events.send(SheetEvent::Status(snapshot));
                }
            }
            _ => {
                if Instant::now() >= until {
                    self.reconnect_until = None;
                }
            }
        }
    }

    async fn ensure_up(&self) {
        if !self.ctl.is_up() {
            let _ = tokio::time::timeout(Duration::from_secs(2), self.ctl.wait_up()).await;
        }
    }

    async fn open_link(&mut self) {
        self.ensure_up().await;
        let connection = self.ctl.connection();
        match session::pairing_open(&self.ctl, connection, None).await {
            Ok((link, status)) => {
                if self.shutting_down.load(Ordering::Acquire) {
                    let connection = self.ctl.connection();
                    let _ = session::pairing_close(&self.ctl, connection).await;
                    self.tracked_open_until = None;
                    self.polling = false;
                    self.window_closed_on_shutdown = true;
                    return;
                }
                self.remember_deadline(&status);
                self.polling = true;
                self.next_tick = Instant::now() + POLL_INTERVAL;
                let instance_id = self.instance_id.clone().unwrap_or_default();
                let _ = self.events.send(SheetEvent::Opened { instance_id, link, status });
            }
            Err(err) => {
                let failure = PairingFailure::classify(&err);
                let (failure, status) = match failure {
                    PairingFailure::Unknown => {
                        let status = self.read_fresh_status().await;
                        (OpenFailure::Unknown, status)
                    }
                    PairingFailure::ServerTimeout | PairingFailure::Conflict => {
                        let status = self.read_fresh_status().await;
                        let error = status.as_ref().and_then(|snapshot| snapshot.status.error.clone());
                        (OpenFailure::CouldNotComeOnline { error }, status)
                    }
                    PairingFailure::NotSupported | PairingFailure::Unavailable => (OpenFailure::NotSupported, None),
                    _ => (OpenFailure::CouldNotComeOnline { error: None }, None),
                };
                self.polling = false;
                let _ = self.events.send(SheetEvent::OpenFailed { failure, status });
            }
        }
    }

    async fn choose(&mut self, action: ChoiceAction, id: DeviceId) {
        self.ensure_up().await;
        let connection = self.ctl.connection();
        let result = match action {
            ChoiceAction::Approve => session::pairing_confirm(&self.ctl, connection, &id).await,
            ChoiceAction::Reject => session::pairing_reject(&self.ctl, connection, &id).await,
        };
        match result {
            Ok(status) => {
                self.remember_deadline(&status);
                self.polling = action == ChoiceAction::Reject;
                if self.polling {
                    self.next_tick = Instant::now() + POLL_INTERVAL;
                }
                let _ = self.events.send(SheetEvent::ChoiceDone { action, outcome: ChoiceOutcome::Ok(status) });
            }
            Err(err) => match PairingFailure::classify(&err) {
                PairingFailure::Unknown => {
                    let _ = self.events.send(SheetEvent::ChoiceChecking { action });
                    // Let the sheet show that the choice wasn't confirmed before
                    // the one status read replaces it with the server's state.
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let status = self.read_fresh_status().await;
                    if let Some(snapshot) = &status {
                        self.tracked_open_until =
                            parse_time(snapshot.status.open_until.as_deref()).or(self.tracked_open_until);
                        self.set_polling_from_status(&snapshot.status, snapshot.expired);
                    } else {
                        self.polling = false;
                    }
                    let _ = self
                        .events
                        .send(SheetEvent::ChoiceDone { action, outcome: ChoiceOutcome::Unconfirmed(status) });
                }
                PairingFailure::NotFound => {
                    let status = self.read_fresh_status().await;
                    if let Some(snapshot) = &status {
                        self.tracked_open_until =
                            parse_time(snapshot.status.open_until.as_deref()).or(self.tracked_open_until);
                        self.set_polling_from_status(&snapshot.status, snapshot.expired);
                    } else {
                        self.polling = false;
                    }
                    let _ = self
                        .events
                        .send(SheetEvent::ChoiceDone { action, outcome: ChoiceOutcome::AlreadyHandled(status) });
                }
                _ => {
                    if self.polling {
                        self.next_tick = Instant::now() + POLL_INTERVAL;
                    }
                    let _ = self.events.send(SheetEvent::ChoiceDone { action, outcome: ChoiceOutcome::Failed });
                }
            },
        }
    }

    async fn check_again(&mut self) {
        self.ensure_up().await;
        let result = match self.read_status().await {
            Ok(result) => result,
            Err(_) => {
                let _ = self.events.send(SheetEvent::LostContact);
                return;
            }
        };
        let (instance_id, status) = result;
        if self.instance_id.as_deref() != Some(instance_id.as_str()) {
            self.polling = false;
            let snapshot = self.snapshot(instance_id, status);
            let _ = self.events.send(SheetEvent::Status(snapshot));
            return;
        }
        self.remember_deadline(&status);
        let expired =
            status.request.is_none() && self.tracked_open_until.is_some_and(|until| SystemTime::now() >= until);
        self.set_polling_from_status(&status, expired);
        let snapshot = self.snapshot(instance_id, status);
        let _ = self.events.send(SheetEvent::Status(snapshot));
    }
}

fn make_snapshot(instance_id: String, status: PairingStatus, tracked: Option<SystemTime>) -> StatusSnapshot {
    let deadline = parse_time(status.open_until.as_deref()).or(tracked);
    let expired = status.request.is_none() && deadline.is_some_and(|until| SystemTime::now() >= until);
    StatusSnapshot { instance_id, status, expired }
}

async fn read_status_once(endpoint: &str) -> anyhow::Result<(String, PairingStatus)> {
    let (ctl, _events) = rex_core::control::Control::connect_as(endpoint, "rex-gui").await?;
    let connection = ctl.connection();
    let result = match ctl.call_on_connection(connection, "server.status", json!({})).await {
        Ok(reply) => parse_status_reply(&reply),
        Err(err) => Err(err),
    };
    ctl.close();
    let _ = tokio::time::timeout(Duration::from_millis(140), ctl.wait_closed()).await;
    result
}

fn run_worker(
    endpoint: String,
    mut commands: UnboundedReceiver<SheetCommand>,
    events: UnboundedSender<SheetEvent>,
    start: SheetStart,
    shutting_down: Arc<AtomicBool>,
) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let Ok(rt) = rt else {
        let _ = events.send(SheetEvent::LostContact);
        return;
    };
    rt.block_on(async move {
        let (ctl, _events) = match rex_core::control::Control::connect_as(&endpoint, "rex-gui").await {
            Ok(value) => value,
            Err(_) => {
                let _ = events.send(SheetEvent::LostContact);
                return;
            }
        };
        let mut worker = Worker {
            endpoint,
            ctl,
            events,
            instance_id: None,
            tracked_open_until: None,
            polling: false,
            next_tick: Instant::now() + POLL_INTERVAL,
            reconnect_until: None,
            shutting_down,
            window_closed_on_shutdown: false,
        };
        let initial_ok = match worker.read_status().await {
            Ok((instance_id, status)) => {
                worker.instance_id = Some(instance_id.clone());
                worker.remember_deadline(&status);
                if matches!(start, SheetStart::PollOnly) {
                    let expired = status.request.is_none()
                        && worker.tracked_open_until.is_some_and(|until| SystemTime::now() >= until);
                    worker.polling = !expired;
                    worker.next_tick = Instant::now() + POLL_INTERVAL;
                    let snapshot = worker.snapshot(instance_id, status);
                    let _ = worker.events.send(SheetEvent::Status(snapshot));
                }
                true
            }
            Err(_) => {
                let _ = worker.events.send(SheetEvent::LostContact);
                false
            }
        };
        if matches!(start, SheetStart::OpenLink) && initial_ok {
            worker.open_link().await;
        }

        loop {
            tokio::select! {
                command = commands.recv() => {
                    match command {
                        Some(SheetCommand::OpenLink) => worker.open_link().await,
                        Some(SheetCommand::Approve(id)) => {
                            worker.choose(ChoiceAction::Approve, id).await;
                        }
                        Some(SheetCommand::Reject(id)) => {
                            worker.choose(ChoiceAction::Reject, id).await;
                        }
                        Some(SheetCommand::CheckAgain) => worker.check_again().await,
                        Some(SheetCommand::Shutdown { close }) => {
                            if close && !worker.window_closed_on_shutdown {
                                let connection = worker.ctl.connection();
                                let _ = session::pairing_close(&worker.ctl, connection).await;
                            }
                            worker.ctl.close();
                            let _ = tokio::time::timeout(Duration::from_millis(140), worker.ctl.wait_closed()).await;
                            break;
                        }
                        None => {
                            worker.ctl.close();
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep_until(worker.next_tick), if worker.polling => {
                    worker.next_tick = Instant::now() + POLL_INTERVAL;
                    worker.poll_once().await;
                }
                _ = tokio::time::sleep(Duration::from_millis(150)), if worker.reconnect_until.is_some() => {
                    worker.watch_reconnect().await;
                }
            }
        }
    });
}

fn close_window_best_effort(endpoint: String) {
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return;
        };
        rt.block_on(async move {
            let Ok((ctl, _events)) = rex_core::control::Control::connect_as(&endpoint, "rex-gui").await else {
                return;
            };
            let connection = ctl.connection();
            let _ = session::pairing_close(&ctl, connection).await;
            ctl.close();
            let _ = tokio::time::timeout(Duration::from_millis(140), ctl.wait_closed()).await;
        });
    });
}

impl SettingsWindow {
    pub(super) fn sync_pair_sheet_after_status(&mut self) {
        if self.modal != Some(Modal::Pair) || self.pair_sheet.is_some() {
            return;
        }
        if !server::is_local(&self.server.local_endpoint) {
            return;
        }
        let Some(info) = self.server_state.ready_info() else {
            return;
        };
        if info.pairing.is_none() {
            return;
        }
        let endpoint = self.server.local_endpoint.clone();
        let instance_id = Some(info.status.instance_id.clone()).filter(|id| !id.trim().is_empty());
        self.pair_sheet = Some(PairingSheet::new(endpoint, instance_id, false, SheetPhase::Tailscale));
    }

    pub(super) fn reset_pair_sheet_for_request(&mut self, cx: &mut Context<Self>) {
        if self.modal == Some(Modal::Pair) && self.pair_sheet.is_some() {
            self.stop_sheet_session(true, true, cx);
        }
        self.pair_sheet = None;
    }

    pub(super) fn end_pair_sheet_on_modal_close(&mut self, cx: &mut Context<Self>) {
        if self.modal == Some(Modal::Pair) && self.pair_sheet.is_some() {
            self.stop_sheet_session(true, true, cx);
            self.pair_sheet = None;
        }
    }

    pub(super) fn end_pair_sheet_on_window_release(&mut self, cx: &mut App) {
        if self.modal == Some(Modal::Pair) && self.pair_sheet.is_some() {
            self.stop_sheet_session(true, true, cx);
            self.pair_sheet = None;
        }
    }

    pub(super) fn end_pair_sheet_for_server_change(&mut self, cx: &mut Context<Self>) {
        if self.modal != Some(Modal::Pair) || self.pair_sheet.is_none() {
            return;
        }
        self.stop_sheet_session(true, true, cx);
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.phase = SheetPhase::ServerChanged;
            sheet.instance_id = None;
            sheet.our_open_until = None;
            sheet.latest_open_until = None;
            sheet.request = None;
            sheet.approved_name = None;
            sheet.open_failed_error = None;
            sheet.open_not_supported = false;
            sheet.pending_choice = None;
            sheet.pending_target = None;
            sheet.announced_request = None;
            sheet.notice = None;
        }
        cx.notify();
    }

    fn start_pair_sheet_session(&mut self, start: SheetStart, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        let endpoint = sheet.endpoint.clone();
        let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let shutting_down = Arc::new(AtomicBool::new(false));
        sheet.session =
            Some(SheetSession { id: session_id, commands: command_tx, shutting_down: shutting_down.clone() });
        std::thread::spawn(move || run_worker(endpoint, command_rx, event_tx, start, shutting_down));
        cx.spawn(async move |this, cx| {
            while let Some(event) = event_rx.recv().await {
                let _ = this.update_in(cx, |sw, window, cx| {
                    sw.handle_sheet_event(session_id, event, window, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn stop_sheet_session(&mut self, close_if_owned: bool, drop_link: bool, cx: &mut App) {
        let owned = close_if_owned && self.sheet_owns_window();
        let mut close_endpoint = None;
        if let Some(sheet) = self.pair_sheet.as_mut() {
            if let Some(session) = sheet.session.take() {
                session.shutting_down.store(true, Ordering::Release);
                if session.commands.send(SheetCommand::Shutdown { close: owned }).is_err() {
                    close_endpoint = owned.then(|| sheet.endpoint.clone());
                }
            } else if owned {
                close_endpoint = Some(sheet.endpoint.clone());
            }
        }
        if let Some(endpoint) = close_endpoint {
            close_window_best_effort(endpoint);
        }
        if drop_link {
            self.drop_sheet_link_clearing_clipboard(cx);
        }
    }

    fn sheet_owns_window(&self) -> bool {
        self.pair_sheet.as_ref().is_some_and(PairingSheet::owns_window)
    }

    fn drop_sheet_link_clearing_clipboard(&mut self, cx: &mut App) {
        let Some(link) = self.pair_sheet.as_mut().and_then(|sheet| sheet.link.take()) else {
            return;
        };
        let text = link.as_str();
        if cx.read_from_clipboard().and_then(|item| item.text()).as_deref() == Some(text) {
            write_explicit_clipboard(String::new(), cx);
        }
    }

    fn sheet_session_matches(&self, session_id: u64) -> bool {
        self.pair_sheet
            .as_ref()
            .and_then(|sheet| sheet.session.as_ref())
            .is_some_and(|session| session.id == session_id)
    }

    fn sheet_announce(&mut self, message: &'static str) {
        if let Some(sheet) = self.pair_sheet.as_mut() {
            let seq = sheet.notice.map_or(0, |(_, seq)| seq) + 1;
            sheet.notice = Some((message, seq));
        }
    }

    fn apply_sheet_page_status(&mut self, endpoint: &str, status: &PairingStatus) {
        if self.server.local_endpoint != endpoint {
            return;
        }
        if let ServerLiveLoad::Ready(info) = &mut self.server_state.load {
            info.pairing = Some(status.clone());
        }
    }

    fn ensure_sheet_focus_if_lost(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal == Some(Modal::Pair) && !self.modal_focus.contains_focused(window, cx) {
            self.modal_focus.focus(window, cx);
        }
    }

    pub(super) fn begin_pairing_link(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        if sheet.review || sheet.phase != SheetPhase::Tailscale {
            return;
        }
        let has_session = sheet.session.is_some();
        let mut sent = false;
        if let Some(session) = &sheet.session {
            sent = session.commands.send(SheetCommand::OpenLink).is_ok();
        }
        sheet.phase = SheetPhase::Opening;
        sheet.link = None;
        sheet.request = None;
        sheet.approved_name = None;
        sheet.open_failed_error = None;
        sheet.open_not_supported = false;
        sheet.our_open_until = None;
        sheet.latest_open_until = None;
        sheet.pending_choice = None;
        sheet.pending_target = None;
        sheet.announced_request = None;
        if !has_session || !sent {
            sheet.session = None;
            self.start_pair_sheet_session(SheetStart::OpenLink, cx);
        }
        cx.notify();
    }

    pub(super) fn new_pairing_link(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        if sheet.review
            || !matches!(
                sheet.phase,
                SheetPhase::Expired
                    | SheetPhase::OpenUnconfirmed
                    | SheetPhase::OpenFailed
                    | SheetPhase::ServerRestarted
            )
        {
            return;
        }
        let has_session = sheet.session.is_some();
        let mut sent = false;
        if let Some(session) = &sheet.session {
            sent = session.commands.send(SheetCommand::OpenLink).is_ok();
        }
        sheet.phase = SheetPhase::Opening;
        sheet.link = None;
        sheet.request = None;
        sheet.approved_name = None;
        sheet.open_failed_error = None;
        sheet.open_not_supported = false;
        sheet.our_open_until = None;
        sheet.latest_open_until = None;
        sheet.pending_choice = None;
        sheet.pending_target = None;
        sheet.announced_request = None;
        if !has_session || !sent {
            sheet.session = None;
            self.start_pair_sheet_session(SheetStart::OpenLink, cx);
        }
        cx.notify();
    }

    pub(super) fn use_tailscale_instead(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_ref() else {
            return;
        };
        if sheet.review || sheet.phase == SheetPhase::Tailscale {
            return;
        }
        self.stop_sheet_session(true, true, cx);
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        sheet.phase = SheetPhase::Tailscale;
        sheet.request = None;
        sheet.approved_name = None;
        sheet.open_failed_error = None;
        sheet.open_not_supported = false;
        sheet.our_open_until = None;
        sheet.latest_open_until = None;
        sheet.pending_choice = None;
        sheet.pending_target = None;
        sheet.announced_request = None;
        cx.notify();
    }

    pub(super) fn copy_pairing_link(&mut self, cx: &mut Context<Self>) {
        let Some(text) =
            self.pair_sheet.as_ref().and_then(|sheet| sheet.link.as_ref()).map(|link| link.as_str().to_owned())
        else {
            return;
        };
        write_explicit_clipboard(text, cx);
        self.toast("Copied pairing link", cx);
    }

    pub(super) fn check_pairing_contact(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        if sheet.phase != SheetPhase::LostContact {
            return;
        }
        let sent =
            sheet.session.as_ref().is_some_and(|session| session.commands.send(SheetCommand::CheckAgain).is_ok());
        if !sent {
            let reopen = sheet.lost_from == SheetPhase::Opening;
            sheet.session = None;
            if reopen {
                sheet.phase = SheetPhase::Opening;
                self.start_pair_sheet_session(SheetStart::OpenLink, cx);
            } else {
                self.start_pair_sheet_session(SheetStart::PollOnly, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn pairing_choice(&mut self, action: ChoiceAction, cx: &mut Context<Self>) {
        let mut sent = false;
        let mut failed = false;
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        if sheet.phase != SheetPhase::Waiting || sheet.pending_choice.is_some() {
            return;
        }
        let Some(request) = sheet.request.as_ref() else {
            return;
        };
        if sheet.request_disabled(&request.device_id) {
            return;
        }
        let id = request.device_id.clone();
        sheet.pending_choice = Some(action);
        sheet.pending_target = Some(id.clone());
        let command = match action {
            ChoiceAction::Approve => SheetCommand::Approve(id),
            ChoiceAction::Reject => SheetCommand::Reject(id),
        };
        if let Some(session) = &sheet.session {
            sent = session.commands.send(command).is_ok();
        }
        if !sent {
            sheet.pending_choice = None;
            sheet.pending_target = None;
            sheet.lost_from = SheetPhase::Waiting;
            sheet.phase = SheetPhase::LostContact;
            failed = true;
        }
        if failed {
            cx.notify();
        }
    }

    pub(super) fn request_review_pair(&mut self, request: PairingRequest, window: &mut Window, cx: &mut Context<Self>) {
        if !can_open_pair(self.modal.as_ref(), false, false) {
            self.toast("Close the open dialog first.", cx);
            return;
        }
        if !server::is_local(&self.server.local_endpoint) {
            return;
        }
        if self.nav.current() != Page::Section(Section::Server) {
            self.navigate(Page::Section(Section::Server), cx);
        }
        if self.searching() {
            self.clear_search(window, cx);
        }
        if self.pair_sheet.is_some() {
            self.stop_sheet_session(true, true, cx);
            self.pair_sheet = None;
        }
        self.open_modal(Modal::Pair, window, cx);
        let endpoint = self.server.local_endpoint.clone();
        let instance_id = self
            .server_state
            .ready_info()
            .map(|info| info.status.instance_id.clone())
            .filter(|id| !id.trim().is_empty());
        let mut sheet = PairingSheet::new(endpoint, instance_id, true, SheetPhase::Waiting);
        sheet.announced_request = Some(request.device_id.clone());
        sheet.request = Some(request);
        self.pair_sheet = Some(sheet);
        self.sheet_announce("A device is asking to pair");
        self.start_pair_sheet_session(SheetStart::PollOnly, cx);
        cx.notify();
    }

    fn handle_sheet_event(&mut self, session_id: u64, event: SheetEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sheet_session_matches(session_id) {
            return;
        }
        match event {
            SheetEvent::Status(snapshot) => self.apply_sheet_status(session_id, snapshot, cx),
            SheetEvent::Opened { instance_id, link, status } => {
                if let Some(sheet) = self.pair_sheet.as_mut() {
                    sheet.instance_id = Some(instance_id);
                    sheet.phase = SheetPhase::LinkReady;
                    sheet.link = Some(link);
                    sheet.our_open_until = status.open_until.clone();
                    sheet.latest_open_until = status.open_until.clone();
                    sheet.request = None;
                    sheet.approved_name = None;
                    sheet.open_failed_error = None;
                    sheet.open_not_supported = false;
                    sheet.pending_choice = None;
                    sheet.pending_target = None;
                    sheet.announced_request = None;
                    sheet.unconfirmed.clear();
                }
                cx.notify();
            }
            SheetEvent::OpenFailed { failure, status } => {
                if let Some(snapshot) = &status {
                    self.apply_sheet_snapshot_page(snapshot);
                    if let Some(sheet) = self.pair_sheet.as_mut() {
                        sheet.latest_open_until = snapshot.status.open_until.clone();
                    }
                }
                if let Some(sheet) = self.pair_sheet.as_mut() {
                    sheet.link = None;
                    sheet.our_open_until = None;
                    sheet.request = None;
                    sheet.approved_name = None;
                    sheet.pending_choice = None;
                    sheet.pending_target = None;
                    sheet.announced_request = None;
                    match failure {
                        OpenFailure::Unknown => {
                            sheet.phase = SheetPhase::OpenUnconfirmed;
                            sheet.open_not_supported = false;
                            sheet.open_failed_error = None;
                        }
                        OpenFailure::NotSupported => {
                            sheet.phase = SheetPhase::OpenFailed;
                            sheet.open_not_supported = true;
                            sheet.open_failed_error = None;
                        }
                        OpenFailure::CouldNotComeOnline { error } => {
                            sheet.phase = SheetPhase::OpenFailed;
                            sheet.open_not_supported = false;
                            sheet.open_failed_error = error;
                        }
                    }
                }
                cx.notify();
            }
            SheetEvent::ChoiceChecking { action } => {
                if let Some(sheet) = self.pair_sheet.as_mut()
                    && sheet.pending_choice == Some(action)
                {
                    sheet.phase = SheetPhase::ChoiceChecking;
                }
                self.sheet_announce("Rex didn't confirm that choice");
                cx.notify();
            }
            SheetEvent::ChoiceDone { action, outcome } => {
                self.apply_choice_done(session_id, action, outcome, cx);
            }
            SheetEvent::LostContact => {
                if let Some(sheet) = self.pair_sheet.as_mut() {
                    if !matches!(
                        sheet.phase,
                        SheetPhase::Approved
                            | SheetPhase::Expired
                            | SheetPhase::ServerChanged
                            | SheetPhase::ServerRestarted
                            | SheetPhase::OpenUnconfirmed
                            | SheetPhase::OpenFailed
                    ) {
                        sheet.lost_from = sheet.phase;
                        sheet.phase = SheetPhase::LostContact;
                    }
                    sheet.pending_choice = None;
                    sheet.pending_target = None;
                }
                cx.notify();
            }
        }
        self.ensure_sheet_focus_if_lost(window, cx);
    }

    fn apply_sheet_snapshot_page(&mut self, snapshot: &StatusSnapshot) {
        let endpoint = self.pair_sheet.as_ref().map(|sheet| sheet.endpoint.clone());
        if let Some(endpoint) = endpoint {
            self.apply_sheet_page_status(&endpoint, &snapshot.status);
        }
    }

    fn apply_sheet_status(&mut self, session_id: u64, snapshot: StatusSnapshot, cx: &mut Context<Self>) {
        if !self.sheet_session_matches(session_id) {
            return;
        }
        let expected = self.pair_sheet.as_ref().and_then(|sheet| sheet.instance_id.clone());
        if let Some(expected) = expected {
            if expected != snapshot.instance_id {
                self.end_sheet_on_instance_change(session_id, snapshot, cx);
                return;
            }
        } else if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.instance_id = Some(snapshot.instance_id.clone());
        }
        let endpoint = match self.pair_sheet.as_ref() {
            Some(sheet) => sheet.endpoint.clone(),
            None => return,
        };
        self.apply_sheet_page_status(&endpoint, &snapshot.status);

        let mut announce = None;
        let mut drop_link = false;
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.latest_open_until = snapshot.status.open_until.clone();
            if sheet.phase == SheetPhase::LostContact {
                sheet.phase = sheet.lost_from;
            }
            match sheet.phase {
                SheetPhase::Opening
                | SheetPhase::ChoiceChecking
                | SheetPhase::Approved
                | SheetPhase::Expired
                | SheetPhase::OpenUnconfirmed
                | SheetPhase::OpenFailed
                | SheetPhase::ServerChanged
                | SheetPhase::ServerRestarted => {}
                SheetPhase::Tailscale => {}
                SheetPhase::LinkReady
                | SheetPhase::Waiting
                | SheetPhase::Rejected
                | SheetPhase::DeviceGaveUp
                | SheetPhase::LostContact => {
                    if snapshot.expired {
                        sheet.phase = SheetPhase::Expired;
                        sheet.request = None;
                        sheet.approved_name = None;
                        sheet.pending_choice = None;
                        sheet.pending_target = None;
                        drop_link = true;
                        announce = Some("The pairing link expired");
                    } else if let Some(request) = snapshot.status.request.clone() {
                        let is_new = sheet.announced_request.as_ref() != Some(&request.device_id);
                        sheet.phase = SheetPhase::Waiting;
                        sheet.request = Some(request.clone());
                        sheet.approved_name = None;
                        if is_new {
                            sheet.announced_request = Some(request.device_id.clone());
                            announce = Some("A device is asking to pair");
                        }
                    } else {
                        match sheet.phase {
                            SheetPhase::Waiting => {
                                sheet.phase = SheetPhase::DeviceGaveUp;
                                sheet.request = None;
                                announce = Some("The device stopped asking to pair");
                            }
                            SheetPhase::LostContact => {
                                sheet.phase = SheetPhase::LinkReady;
                                sheet.request = None;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if drop_link {
            self.drop_sheet_link_clearing_clipboard(cx);
        }
        if let Some(message) = announce {
            self.sheet_announce(message);
        }
        cx.notify();
    }

    fn end_sheet_on_instance_change(&mut self, session_id: u64, snapshot: StatusSnapshot, cx: &mut Context<Self>) {
        if !self.sheet_session_matches(session_id) {
            return;
        }
        self.stop_sheet_session(true, true, cx);
        self.apply_sheet_snapshot_page(&snapshot);
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.phase = SheetPhase::ServerRestarted;
            sheet.instance_id = None;
            sheet.our_open_until = None;
            sheet.latest_open_until = None;
            sheet.request = None;
            sheet.approved_name = None;
            sheet.open_failed_error = None;
            sheet.open_not_supported = false;
            sheet.pending_choice = None;
            sheet.pending_target = None;
            sheet.announced_request = None;
            sheet.notice = None;
        }
        cx.notify();
    }

    fn apply_choice_done(
        &mut self,
        session_id: u64,
        action: ChoiceAction,
        outcome: ChoiceOutcome,
        cx: &mut Context<Self>,
    ) {
        if !self.sheet_session_matches(session_id) {
            return;
        }
        let target = self.pair_sheet.as_ref().and_then(|sheet| sheet.pending_target.clone());
        let request = self.pair_sheet.as_ref().and_then(|sheet| sheet.request.clone());
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.pending_choice = None;
            sheet.pending_target = None;
        }
        match outcome {
            ChoiceOutcome::Ok(status) => {
                let mut announce = None;
                let mut toast = None;
                if let Some(sheet) = self.pair_sheet.as_mut() {
                    sheet.latest_open_until = status.open_until.clone();
                    match action {
                        ChoiceAction::Approve => {
                            let name = request.as_ref().and_then(|request| display_name(request.name.as_deref()));
                            sheet.phase = SheetPhase::Approved;
                            sheet.approved_name = name;
                            sheet.request = None;
                            sheet.open_failed_error = None;
                            announce = Some("Device paired");
                            toast = Some("Device paired");
                        }
                        ChoiceAction::Reject => {
                            sheet.phase = SheetPhase::Rejected;
                            sheet.request = None;
                            announce = Some("Request rejected");
                        }
                    }
                }
                if let Some(message) = toast {
                    self.toast(message, cx);
                }
                if let Some(message) = announce {
                    self.sheet_announce(message);
                }
            }
            ChoiceOutcome::AlreadyHandled(status) => {
                self.apply_choice_status(action, target.as_ref(), request.as_ref(), status, cx);
            }
            ChoiceOutcome::Unconfirmed(status) => {
                if let Some(id) = target.clone()
                    && let Some(sheet) = self.pair_sheet.as_mut()
                {
                    sheet.unconfirmed.insert(id.as_str().to_owned(), action);
                }
                if status.is_some() {
                    self.apply_choice_status(action, target.as_ref(), request.as_ref(), status, cx);
                } else if let Some(sheet) = self.pair_sheet.as_mut() {
                    sheet.lost_from = SheetPhase::Waiting;
                    sheet.phase = SheetPhase::LostContact;
                }
            }
            ChoiceOutcome::Failed => {
                if let Some(sheet) = self.pair_sheet.as_mut()
                    && sheet.phase == SheetPhase::ChoiceChecking
                {
                    sheet.phase = SheetPhase::Waiting;
                }
            }
        }
        cx.notify();
    }

    fn apply_choice_status(
        &mut self,
        action: ChoiceAction,
        target: Option<&DeviceId>,
        request: Option<&PairingRequest>,
        snapshot: Option<StatusSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = snapshot else {
            if let Some(sheet) = self.pair_sheet.as_mut() {
                sheet.lost_from = SheetPhase::Waiting;
                sheet.phase = SheetPhase::LostContact;
            }
            return;
        };
        let endpoint = match self.pair_sheet.as_ref() {
            Some(sheet) => sheet.endpoint.clone(),
            None => return,
        };
        self.apply_sheet_page_status(&endpoint, &snapshot.status);

        let mut announce = None;
        let mut toast = None;
        let mut drop_link = false;
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.latest_open_until = snapshot.status.open_until.clone();
            if snapshot.expired {
                sheet.phase = SheetPhase::Expired;
                sheet.request = None;
                sheet.approved_name = None;
                drop_link = true;
                announce = Some("The pairing link expired");
            } else if let Some(waiting) = snapshot.status.request.clone() {
                let is_new = sheet.announced_request.as_ref() != Some(&waiting.device_id);
                sheet.phase = SheetPhase::Waiting;
                sheet.request = Some(waiting.clone());
                sheet.approved_name = None;
                if is_new {
                    sheet.announced_request = Some(waiting.device_id.clone());
                    announce = Some("A device is asking to pair");
                }
            } else if let Some(id) = target
                && let Some(device) = snapshot.status.devices.iter().find(|device| &device.id == id)
            {
                let name = request
                    .and_then(|request| display_name(request.name.as_deref()))
                    .or_else(|| display_name(device.name.as_deref()));
                sheet.phase = SheetPhase::Approved;
                sheet.approved_name = name;
                sheet.request = None;
                sheet.open_failed_error = None;
                announce = Some("Device paired");
                toast = Some("Device paired");
            } else if snapshot.status.open_until.is_some() {
                match action {
                    ChoiceAction::Reject => {
                        sheet.phase = SheetPhase::Rejected;
                        sheet.request = None;
                        announce = Some("Request rejected");
                    }
                    ChoiceAction::Approve => {
                        sheet.phase = SheetPhase::LinkReady;
                        sheet.request = None;
                    }
                }
            } else {
                sheet.phase =
                    if action == ChoiceAction::Reject { SheetPhase::Rejected } else { SheetPhase::DeviceGaveUp };
                sheet.request = None;
            }
        }
        if drop_link {
            self.drop_sheet_link_clearing_clipboard(cx);
        }
        if let Some(message) = toast {
            self.toast(message, cx);
        }
        if let Some(message) = announce {
            self.sheet_announce(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        path::PathBuf,
        sync::{Arc, Mutex},
        time::{Duration, Instant as StdInstant},
    };

    use gpui_kit::{TestApp, TestAppWindow, WindowOptions};
    use rex_core::session::{DeviceId, PairingLink, PairingRequest, PairingStatus};
    use serde_json::Value;

    use crate::{
        settings::Settings,
        settings_window::{Modal, PairRequest, Section, SettingsWindow},
        workspace::tests::with_test_clipboard_workspace,
    };

    const REQUEST_ID: &str = "nodekey:abababababababababababababababababababababababababababababababab";
    const DEVICE_ID: &str = "nodekey:cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
    const LINK: &str = "rex://pair?a=fixture-lab&n=Lab%20Alpha&t=0123456789abcdef012345";
    const LINK_TOKEN: &str = "0123456789abcdef012345";
    const CODE: &str = "604219";
    const OPEN_UNTIL: &str = "2030-01-01T00:00:00Z";
    const PAST_OPEN_UNTIL: &str = "2020-01-01T00:00:00Z";

    fn status_reply_with(pairing: Value, instance: &str) -> Value {
        json!({
            "pid": 999999,
            "instance_id": instance,
            "started_at": "2026-12-17T00:00:00Z",
            "session_count": 0,
            "pairing": pairing,
        })
    }

    fn status_reply(pairing: Value) -> Value {
        status_reply_with(pairing, "lab-alpha")
    }

    fn on_status() -> Value {
        json!({"state": "on", "open_until": OPEN_UNTIL})
    }

    fn waiting_pairing() -> Value {
        json!({
            "state": "on",
            "open_until": OPEN_UNTIL,
            "request": {
                "device_id": REQUEST_ID,
                "name": "lab-beta",
                "code": CODE,
                "requested_at": "2026-12-19T23:50:00Z",
            },
        })
    }

    fn waiting_reply() -> Value {
        status_reply(waiting_pairing())
    }

    fn request_fixture() -> PairingRequest {
        PairingStatus::parse(&waiting_pairing()).unwrap().request.unwrap()
    }

    fn ready_info(reply: Value) -> super::super::model::ServerLiveInfo {
        super::super::model::ServerLiveInfo {
            status: ServerStatus::parse(&reply),
            version: None,
            negotiated_revision: Some(41),
            whoami: None,
            installed: None,
            pairing: PairingStatus::parse(&reply["pairing"]),
        }
    }

    #[derive(Clone)]
    enum Behavior {
        Default,
        Reply(Value),
        Delay(Duration),
        Drop,
    }

    struct ScriptState {
        status_reply: Value,
        link: String,
        behaviors: HashMap<String, Behavior>,
        calls: HashMap<String, usize>,
        log: Vec<(u64, String, StdInstant)>,
        next_connection: u64,
        refuse_connections: bool,
        refuse_fresh_connections: bool,
    }

    struct ScriptedServer {
        path: PathBuf,
        state: Arc<Mutex<ScriptState>>,
        runtime: Option<tokio::runtime::Runtime>,
    }

    impl Drop for ScriptedServer {
        fn drop(&mut self) {
            self.runtime.take();
            let _ = std::fs::remove_file(&self.path);
        }
    }

    impl ScriptedServer {
        fn calls(&self, method: &str) -> usize {
            self.state.lock().unwrap().calls.get(method).copied().unwrap_or(0)
        }

        fn set_status_reply(&self, reply: Value) {
            self.state.lock().unwrap().status_reply = reply;
        }

        fn set_pairing(&self, pairing: Value) {
            self.state.lock().unwrap().status_reply["pairing"] = pairing;
        }

        fn set_behavior(&self, method: &str, behavior: Behavior) {
            self.state.lock().unwrap().behaviors.insert(method.to_owned(), behavior);
        }

        fn set_refuse_connections(&self, refuse: bool) {
            self.state.lock().unwrap().refuse_connections = refuse;
        }

        fn set_refuse_fresh_connections(&self, refuse: bool) {
            self.state.lock().unwrap().refuse_fresh_connections = refuse;
        }

        fn stop(&mut self) {
            self.runtime.take();
        }

        fn link(&self) -> String {
            self.state.lock().unwrap().link.clone()
        }

        fn log(&self) -> Vec<(u64, String, StdInstant)> {
            self.state.lock().unwrap().log.clone()
        }

        fn status_times_on(&self, connection: u64) -> Vec<StdInstant> {
            self.log()
                .into_iter()
                .filter(|(id, method, _)| *id == connection && method == "server.status")
                .map(|(_, _, at)| at)
                .collect()
        }
    }

    fn open_until_from(status: &Value) -> Value {
        status["pairing"]["open_until"].as_str().map(|s| json!(s)).unwrap_or_else(|| json!(OPEN_UNTIL))
    }

    fn default_payload(state: &ScriptState, method: &str) -> Option<Value> {
        match method {
            "server.status" => Some(state.status_reply.clone()),
            "server.version" => Some(json!({"rex_version": "fixture"})),
            "server.whoami" => Some(json!({"principal": {"kind": "local", "transport": "unix"}})),
            "server.pairing.open" => {
                let open_until = open_until_from(&state.status_reply);
                Some(json!({
                    "link": state.link,
                    "pairing": {"state": "on", "open_until": open_until},
                }))
            }
            "server.pairing.confirm" => Some(json!({
                "pairing": {
                    "state": "on",
                    "devices": [{
                        "id": DEVICE_ID,
                        "name": "lab-beta",
                        "paired_at": "2026-12-17T00:00:00Z",
                        "connected": true,
                    }],
                },
            })),
            "server.pairing.reject" => {
                let open_until = open_until_from(&state.status_reply);
                Some(json!({"pairing": {"state": "on", "open_until": open_until}}))
            }
            "server.pairing.close" => Some(json!({"pairing": {"state": "off"}})),
            _ => None,
        }
    }

    async fn handle_scripted_connection(stream: tokio::net::UnixStream, state: Arc<Mutex<ScriptState>>) {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{
            Message,
            handshake::server::{Request, Response},
        };
        #[allow(clippy::result_large_err)]
        let mut ws = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
            response
                .headers_mut()
                .insert("Sec-WebSocket-Protocol", rex_core::control::CONTROL_SUBPROTOCOL.parse().unwrap());
            Ok(response)
        })
        .await
        .unwrap();
        let hello = match ws.next().await {
            Some(Ok(Message::Text(text))) => text,
            _ => return,
        };
        let hello: Value = serde_json::from_str(hello.as_str()).unwrap_or(Value::Null);
        if state.lock().unwrap().refuse_fresh_connections && hello.get("reconnect_token").is_none() {
            return;
        }
        let connection = {
            let mut st = state.lock().unwrap();
            st.next_connection += 1;
            st.next_connection
        };
        let welcome = json!({
            "type": "welcome", "protocol": rex_core::control::CONTROL_SUBPROTOCOL,
            "api_revision": 41, "api_min_revision": 0, "api_server_revision": 41,
            "client": {"id": "fixture", "reconnect_token": "fixture", "resumed": false},
            "limits": {"max_message_bytes": 1_048_576},
        });
        ws.send(Message::text(welcome.to_string())).await.unwrap();
        while let Some(frame) = ws.next().await {
            let Ok(frame) = frame else { break };
            let Message::Text(text) = frame else {
                if matches!(frame, Message::Close(_)) {
                    break;
                }
                continue;
            };
            let request: Value = serde_json::from_str(text.as_str()).unwrap();
            let method = request["method"].as_str().unwrap_or_default().to_owned();
            let reply_id = request["id"].clone();
            let (behavior, payload) = {
                let mut st = state.lock().unwrap();
                *st.calls.entry(method.clone()).or_default() += 1;
                st.log.push((connection, method.clone(), StdInstant::now()));
                let behavior = st.behaviors.get(&method).cloned().unwrap_or(Behavior::Default);
                let payload = default_payload(&st, &method);
                (behavior, payload)
            };
            match behavior {
                Behavior::Drop => break,
                Behavior::Reply(sent) => {
                    let reply = json!({"type": "response", "id": reply_id, "payload": sent});
                    if ws.send(Message::text(reply.to_string())).await.is_err() {
                        break;
                    }
                }
                Behavior::Default | Behavior::Delay(_) => {
                    if let Behavior::Delay(delay) = behavior {
                        tokio::time::sleep(delay).await;
                    }
                    let Some(payload) = payload else {
                        let reply = json!({
                            "type": "response", "id": reply_id,
                            "error": {"code": "method_not_found", "message": "fixture"}
                        });
                        if ws.send(Message::text(reply.to_string())).await.is_err() {
                            break;
                        }
                        continue;
                    };
                    let reply = json!({"type": "response", "id": reply_id, "payload": payload});
                    if ws.send(Message::text(reply.to_string())).await.is_err() {
                        break;
                    }
                }
            }
        }
    }

    fn start_scripted_server(path: PathBuf, status_reply: Value) -> ScriptedServer {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let listener = runtime.block_on(async { tokio::net::UnixListener::bind(&path).unwrap() });
        let state = Arc::new(Mutex::new(ScriptState {
            status_reply,
            link: LINK.to_owned(),
            behaviors: HashMap::new(),
            calls: HashMap::new(),
            log: Vec::new(),
            next_connection: 0,
            refuse_connections: false,
            refuse_fresh_connections: false,
        }));
        let server_state = state.clone();
        runtime.spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                if server_state.lock().unwrap().refuse_connections {
                    drop(stream);
                    continue;
                }
                let state = server_state.clone();
                tokio::spawn(async move { handle_scripted_connection(stream, state).await });
            }
        });
        ScriptedServer { path, state, runtime: Some(runtime) }
    }

    fn open_settings(app: &mut TestApp, endpoint: &str) -> TestAppWindow<SettingsWindow> {
        app.open_window_with_options(WindowOptions::default(), |window, cx| {
            SettingsWindow::new(
                Page::Section(Section::General),
                false,
                Settings::default(),
                Some(endpoint.to_owned()),
                endpoint.to_owned(),
                Default::default(),
                crate::diagnostics::local(endpoint, false, false),
                None,
                window,
                cx,
            )
        })
    }

    fn load_ready(window: &mut TestAppWindow<SettingsWindow>, reply: Value) {
        window.update(|sw, window, cx| {
            window.activate_window();
            sw.server_state.load = ServerLiveLoad::Ready(Box::new(ready_info(reply)));
            sw.nav.push(Page::Section(Section::Server));
            cx.notify();
        });
        window.draw();
    }

    fn wait_for(
        app: &mut TestApp,
        window: &mut TestAppWindow<SettingsWindow>,
        what: &str,
        done: impl Fn(&SettingsWindow) -> bool,
    ) {
        for _ in 0..500 {
            app.run_until_parked();
            if window.read(|sw, _| done(sw)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {what}");
    }

    fn open_pair_sheet(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>) {
        window.update(|sw, window, cx| {
            sw.request_pair(PairRequest::CurrentServer, window, cx);
            cx.notify();
        });
        wait_for(app, window, "the eligible Pair Device sheet", |sw| {
            sw.modal == Some(Modal::Pair)
                && sw
                    .pair_sheet
                    .as_ref()
                    .is_some_and(|sheet| sheet.phase == SheetPhase::Tailscale && sheet.session.is_none())
        });
        window.draw();
    }

    fn open_link_ready(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>) {
        open_pair_sheet(app, window);
        window.update(|sw, _, cx| sw.begin_pairing_link(cx));
        wait_for(app, window, "the pairing link", |sw| {
            sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady && sheet.link.is_some())
        });
        window.draw();
    }

    fn open_waiting(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>, server: &ScriptedServer) {
        open_link_ready(app, window);
        server.set_pairing(waiting_pairing());
        wait_for(app, window, "a device waiting to pair", |sw| {
            sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Waiting && sheet.request.is_some())
        });
        window.draw();
    }

    fn service_path(name: &str) -> PathBuf {
        let _ = name;
        Settings::settings_path().unwrap().with_file_name(format!(
            "pair-sheet-{}-{}.sock",
            std::process::id(),
            NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn with_sheet_test(
        module: &str,
        name: &str,
        initial: Value,
        test: impl FnOnce(&mut TestApp, TestAppWindow<SettingsWindow>, ScriptedServer, String) + 'static,
    ) {
        with_test_clipboard_workspace(module, name, move |_, app| {
            let path = service_path(name);
            let server = start_scripted_server(path.clone(), initial);
            let endpoint = format!("unix://{}", path.display());
            let mut window = open_settings(app, &endpoint);
            load_ready(&mut window, server.state.lock().unwrap().status_reply.clone());
            test(app, window, server, endpoint);
        });
    }

    #[::core::prelude::v1::test]
    fn sheet_never_opens_a_window_until_asked() {
        with_sheet_test(
            module_path!(),
            "sheet_never_opens_a_window_until_asked",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_pair_sheet(app, &mut window);
                std::thread::sleep(Duration::from_millis(1200));
                app.run_until_parked();
                assert_eq!(server.calls("server.pairing.open"), 0, "opening the sheet never opens a window");
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().expect("eligible sheet");
                    assert_eq!(sheet.phase, SheetPhase::Tailscale);
                    assert_eq!(sheet.endpoint, sw.server.local_endpoint);
                });
                window.update(|sw, _, cx| sw.begin_pairing_link(cx));
                wait_for(app, &mut window, "the requested pairing link", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
                });
                assert_eq!(server.calls("server.pairing.open"), 1);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn tailscale_phase_does_not_poll_or_react_to_server_stop() {
        with_sheet_test(
            module_path!(),
            "tailscale_phase_does_not_poll_or_react_to_server_stop",
            status_reply(on_status()),
            |app, mut window, mut server, _| {
                open_pair_sheet(app, &mut window);
                let status_calls = server.calls("server.status");
                let log_len = server.log().len();
                std::thread::sleep(Duration::from_millis(1200));
                app.run_until_parked();
                assert_eq!(server.calls("server.status"), status_calls, "the Tailscale phase makes no status calls");
                assert_eq!(server.log().len(), log_len);
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().expect("sheet");
                    assert_eq!(sheet.phase, SheetPhase::Tailscale);
                    assert!(sheet.session.is_none());
                    assert!(sheet.link.is_none());
                });
                server.stop();
                std::thread::sleep(Duration::from_millis(300));
                app.run_until_parked();
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().expect("sheet");
                    assert_eq!(sheet.phase, SheetPhase::Tailscale);
                    assert!(sheet.session.is_none());
                    assert!(sheet.link.is_none());
                    assert!(sheet.notice.is_none());
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn use_tailscale_instead_stops_the_link_session() {
        with_sheet_test(
            module_path!(),
            "use_tailscale_instead_stops_the_link_session",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_link_ready(app, &mut window);
                window.update(|sw, _, cx| sw.use_tailscale_instead(cx));
                wait_for(app, &mut window, "the Tailscale sheet without a session", |sw| {
                    sw.pair_sheet
                        .as_ref()
                        .is_some_and(|sheet| sheet.phase == SheetPhase::Tailscale && sheet.session.is_none())
                        && server.calls("server.pairing.close") == 1
                });
                let status_calls = server.calls("server.status");
                std::thread::sleep(Duration::from_millis(1200));
                app.run_until_parked();
                assert_eq!(server.calls("server.status"), status_calls, "the Tailscale sheet stops polling");
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().expect("sheet");
                    assert!(sheet.link.is_none());
                    assert!(sheet.our_open_until.is_none());
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn failed_first_connection_exits_worker_and_retry_starts_fresh_session() {
        with_sheet_test(
            module_path!(),
            "failed_first_connection_exits_worker_and_retry_starts_fresh_session",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_pair_sheet(app, &mut window);
                server.set_refuse_connections(true);
                window.update(|sw, _, cx| sw.begin_pairing_link(cx));
                wait_for(app, &mut window, "lost contact after a failed connect", |sw| {
                    sw.pair_sheet
                        .as_ref()
                        .is_some_and(|sheet| sheet.phase == SheetPhase::LostContact && sheet.session.is_some())
                });
                let stale_id = window.read(|sw, _| sw.pair_sheet.as_ref().unwrap().session.as_ref().unwrap().id);
                server.set_refuse_connections(false);
                window.update(|sw, _, cx| sw.check_pairing_contact(cx));
                wait_for(app, &mut window, "the fresh link session", |sw| {
                    sw.pair_sheet
                        .as_ref()
                        .is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady && sheet.link.is_some())
                });
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().unwrap();
                    assert_ne!(
                        sheet.session.as_ref().unwrap().id,
                        stale_id,
                        "a fresh session replaced the dead worker"
                    );
                });
                assert_eq!(server.calls("server.pairing.open"), 1);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn reconnect_reads_status_and_shows_restart_copy() {
        with_sheet_test(
            module_path!(),
            "reconnect_reads_status_and_shows_restart_copy",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_link_ready(app, &mut window);
                server.set_refuse_fresh_connections(true);
                server.set_behavior("server.status", Behavior::Drop);
                wait_for(app, &mut window, "lost contact on the dropped control", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LostContact)
                });
                server.set_status_reply(status_reply_with(on_status(), "lab-beta"));
                server.set_behavior("server.status", Behavior::Default);
                wait_for(app, &mut window, "the restart copy", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::ServerRestarted)
                });
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().unwrap();
                    assert!(sheet.link.is_none(), "the link is dropped after the restart");
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn done_while_opening_closes_the_opened_window() {
        with_sheet_test(
            module_path!(),
            "done_while_opening_closes_the_opened_window",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_pair_sheet(app, &mut window);
                server.set_behavior("server.pairing.open", Behavior::Delay(Duration::from_millis(400)));
                window.update(|sw, _, cx| sw.begin_pairing_link(cx));
                wait_for(app, &mut window, "the in-flight open", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Opening)
                        && server.calls("server.pairing.open") == 1
                });
                window.update(|sw, _, cx| sw.close_modal(cx));
                wait_for(app, &mut window, "the opened window to close", |sw| {
                    sw.modal.is_none() && server.calls("server.pairing.close") == 1
                });
                std::thread::sleep(Duration::from_millis(1200));
                app.run_until_parked();
                assert_eq!(server.calls("server.pairing.open"), 1, "the open is never resent");
                assert_eq!(server.calls("server.pairing.close"), 1, "the window opened after Done is closed");
            },
        );
    }

    #[::core::prelude::v1::test]
    fn pairing_link_button_opens_one_window_and_polls_once_a_second() {
        with_sheet_test(
            module_path!(),
            "pairing_link_button_opens_one_window_and_polls_once_a_second",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_link_ready(app, &mut window);
                assert_eq!(server.calls("server.pairing.open"), 1);
                let open_connection = server
                    .log()
                    .into_iter()
                    .find(|(_, method, _)| method == "server.pairing.open")
                    .map(|(id, _, _)| id)
                    .expect("the open call");
                let opened_at = server
                    .log()
                    .into_iter()
                    .find(|(_, method, _)| method == "server.pairing.open")
                    .map(|(_, _, at)| at)
                    .unwrap();
                std::thread::sleep(Duration::from_millis(2600));
                app.run_until_parked();
                let mut times: Vec<StdInstant> = server
                    .log()
                    .into_iter()
                    .filter(|(id, method, at)| {
                        *id == open_connection
                            && method == "server.status"
                            && *at > opened_at + Duration::from_millis(100)
                    })
                    .map(|(_, _, at)| at)
                    .collect();
                times.sort();
                assert!(times.len() >= 2, "expected about two polls: {times:?}");
                for pair in times.windows(2) {
                    let gap = pair[1].duration_since(pair[0]);
                    assert!(gap >= Duration::from_millis(700), "polls are too close: {gap:?}");
                    assert!(gap <= Duration::from_millis(2200), "polls are too far apart: {gap:?}");
                }
                assert_eq!(server.calls("server.pairing.open"), 1);
                window.read(|sw, _| {
                    assert_eq!(sw.pair_sheet.as_ref().unwrap().phase, SheetPhase::LinkReady);
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn sheet_close_closes_only_its_own_window() {
        with_sheet_test(
            module_path!(),
            "sheet_close_closes_only_its_own_window",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_link_ready(app, &mut window);
                let replaced = "2030-02-02T00:00:00Z";
                server.set_pairing(json!({"state": "on", "open_until": replaced}));
                wait_for(app, &mut window, "the replaced window status", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.latest_open_until.as_deref() == Some(replaced))
                });
                window.update(|sw, _, cx| sw.close_modal(cx));
                std::thread::sleep(Duration::from_millis(250));
                app.run_until_parked();
                assert_eq!(server.calls("server.pairing.close"), 0, "another tool's window is not closed");

                server.set_pairing(on_status());
                window.update(|sw, window, cx| {
                    sw.request_pair(PairRequest::CurrentServer, window, cx);
                    cx.notify();
                });
                wait_for(app, &mut window, "a fresh sheet", |sw| {
                    sw.pair_sheet
                        .as_ref()
                        .is_some_and(|sheet| sheet.phase == SheetPhase::Tailscale && sheet.session.is_none())
                });
                window.update(|sw, _, cx| sw.begin_pairing_link(cx));
                wait_for(app, &mut window, "our fresh link", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
                });
                window.update(|sw, _, cx| sw.close_modal(cx));
                wait_for(app, &mut window, "our window to close", |sw| {
                    sw.modal.is_none() && server.calls("server.pairing.close") == 1
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn review_mode_never_opens_or_closes() {
        with_sheet_test(
            module_path!(),
            "review_mode_never_opens_or_closes",
            waiting_reply(),
            |app, mut window, server, _| {
                let request = request_fixture();
                window.update(|sw, window, cx| {
                    sw.request_review_pair(request.clone(), window, cx);
                    cx.notify();
                });
                window.draw();
                wait_for(app, &mut window, "review mode waiting", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| {
                        sheet.review && sheet.phase == SheetPhase::Waiting && sheet.session.is_some()
                    })
                });
                std::thread::sleep(Duration::from_millis(1100));
                app.run_until_parked();
                assert_eq!(server.calls("server.pairing.open"), 0);
                assert_eq!(server.calls("server.pairing.close"), 0);
                window.update(|sw, _, cx| sw.pairing_choice(ChoiceAction::Reject, cx));
                wait_for(app, &mut window, "the reviewed rejection", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Rejected)
                });
                assert_eq!(server.calls("server.pairing.reject"), 1);
                window.update(|sw, _, cx| sw.close_modal(cx));
                std::thread::sleep(Duration::from_millis(250));
                app.run_until_parked();
                assert_eq!(server.calls("server.pairing.open"), 0);
                assert_eq!(server.calls("server.pairing.close"), 0);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn approve_and_reject_are_never_default_or_initial_focus() {
        with_sheet_test(
            module_path!(),
            "approve_and_reject_are_never_default_or_initial_focus",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_waiting(app, &mut window, &server);
                window.update(|sw, window, cx| {
                    assert!(sw.modal_focus.is_focused(window), "focus starts on the sheet");
                    let reject = sw.control_focus("pair-reject", cx);
                    let approve = sw.control_focus("pair-approve", cx);
                    assert_ne!(window.focused(cx), Some(reject));
                    assert_ne!(window.focused(cx), Some(approve));
                });
                window.simulate_keystrokes("enter");
                std::thread::sleep(Duration::from_millis(150));
                app.run_until_parked();
                assert_eq!(server.calls("server.pairing.confirm"), 0);
                assert_eq!(server.calls("server.pairing.reject"), 0);
                window.update(|sw, window, _cx| {
                    assert!(sw.modal_focus.is_focused(window), "Enter on the sheet chooses nothing");
                });
                window.simulate_keystrokes("tab");
                window.draw();
                window.update(|sw, window, cx| {
                    assert!(sw.control_focus("pair-reject", cx).is_focused(window), "Reject comes first");
                });
                window.simulate_keystrokes("tab");
                window.draw();
                window.update(|sw, window, cx| {
                    assert!(sw.control_focus("pair-approve", cx).is_focused(window), "Approve comes second");
                });
                window.simulate_keystrokes("tab");
                window.draw();
                window.update(|sw, window, cx| {
                    assert!(sw.control_focus("pair-done", cx).is_focused(window), "Done comes last");
                });
                window.simulate_keystrokes("shift-tab");
                window.draw();
                window.update(|sw, window, cx| {
                    assert!(sw.control_focus("pair-approve", cx).is_focused(window), "Shift+Tab reverses");
                });
                window.simulate_keystrokes("shift-tab");
                window.draw();
                window.update(|sw, window, cx| {
                    assert!(sw.control_focus("pair-reject", cx).is_focused(window));
                });
                assert_eq!(server.calls("server.pairing.confirm"), 0);
                assert_eq!(server.calls("server.pairing.reject"), 0);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn unknown_approve_is_not_resent_and_disables_the_request() {
        with_sheet_test(
            module_path!(),
            "unknown_approve_is_not_resent_and_disables_the_request",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_waiting(app, &mut window, &server);
                server.set_behavior("server.pairing.confirm", Behavior::Drop);
                window.update(|sw, _, cx| sw.pairing_choice(ChoiceAction::Approve, cx));
                wait_for(app, &mut window, "the unconfirmed choice", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| {
                        let id = DeviceId::parse(REQUEST_ID).unwrap();
                        sheet.phase == SheetPhase::Waiting && sheet.request_disabled(&id) && sheet.unconfirmed_note()
                    })
                });
                window.update(|sw, _, cx| sw.pairing_choice(ChoiceAction::Approve, cx));
                std::thread::sleep(Duration::from_millis(1300));
                app.run_until_parked();
                assert_eq!(server.calls("server.pairing.confirm"), 1, "the unknown approve is never resent");
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().unwrap();
                    let request = &sheet.request.as_ref().unwrap();
                    assert!(sheet.request_disabled(&request.device_id));
                    assert_eq!(sw.server_state.last_error, None);
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn unknown_open_offers_new_link_without_resending() {
        with_sheet_test(
            module_path!(),
            "unknown_open_offers_new_link_without_resending",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_pair_sheet(app, &mut window);
                server.set_behavior("server.pairing.open", Behavior::Drop);
                window.update(|sw, _, cx| sw.begin_pairing_link(cx));
                wait_for(app, &mut window, "the unconfirmed open", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::OpenUnconfirmed)
                });
                std::thread::sleep(Duration::from_millis(1200));
                app.run_until_parked();
                assert_eq!(server.calls("server.pairing.open"), 1, "an unknown open is not resent");
                window.draw();
                window.read(|sw, _| {
                    assert!(sw.rendered_control_focus("pair-new-link").is_some());
                });
                server.set_behavior("server.pairing.open", Behavior::Default);
                window.update(|sw, _, cx| sw.new_pairing_link(cx));
                wait_for(app, &mut window, "a new pairing link", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
                });
                assert_eq!(server.calls("server.pairing.open"), 2);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn expiry_stops_polling_and_offers_new_link() {
        with_sheet_test(
            module_path!(),
            "expiry_stops_polling_and_offers_new_link",
            status_reply(json!({"state": "on", "open_until": PAST_OPEN_UNTIL})),
            |app, mut window, server, _| {
                open_link_ready(app, &mut window);
                let open_connection = server
                    .log()
                    .into_iter()
                    .find(|(_, method, _)| method == "server.pairing.open")
                    .map(|(id, _, _)| id)
                    .expect("the open call");
                wait_for(app, &mut window, "the expired link", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Expired)
                });
                let polls = server.status_times_on(open_connection).len();
                std::thread::sleep(Duration::from_millis(1400));
                app.run_until_parked();
                assert_eq!(server.status_times_on(open_connection).len(), polls, "expired links stop polling");
                window.draw();
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().unwrap();
                    assert_eq!(sheet.phase, SheetPhase::Expired);
                    assert!(sheet.link.is_none());
                    assert!(sw.rendered_control_focus("pair-new-link").is_some());
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn device_withdrawal_returns_to_the_code() {
        with_sheet_test(
            module_path!(),
            "device_withdrawal_returns_to_the_code",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_waiting(app, &mut window, &server);
                server.set_pairing(on_status());
                wait_for(app, &mut window, "the device to give up", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::DeviceGaveUp)
                });
                window.draw();
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().unwrap();
                    assert!(sheet.link.is_some(), "the link remains for another device");
                    assert_eq!(sheet.phase, SheetPhase::DeviceGaveUp);
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn instance_change_ends_the_session() {
        with_sheet_test(
            module_path!(),
            "instance_change_ends_the_session",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_link_ready(app, &mut window);
                server.set_status_reply(status_reply_with(
                    json!({"state": "on", "open_until": "2030-01-01T00:00:00Z"}),
                    "lab-beta",
                ));
                wait_for(app, &mut window, "the server restart", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::ServerRestarted)
                });
                wait_for(app, &mut window, "our old window to close", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.session.is_none())
                        && server.calls("server.pairing.close") == 1
                });
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().unwrap();
                    assert!(sheet.link.is_none(), "the link is dropped");
                });
                let log_before = server.log().len();
                std::thread::sleep(Duration::from_millis(1300));
                app.run_until_parked();
                assert_eq!(server.log().len(), log_before, "the restarted sheet stops polling");
                window.update(|sw, _, cx| sw.new_pairing_link(cx));
                wait_for(app, &mut window, "the new session's link", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
                });
                assert_eq!(server.calls("server.pairing.open"), 2);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn server_change_closes_our_window_on_the_old_endpoint() {
        with_test_clipboard_workspace(
            module_path!(),
            "server_change_closes_our_window_on_the_old_endpoint",
            |_, app| {
                let old_path = service_path("old");
                let new_path = service_path("new");
                let old_server = start_scripted_server(old_path.clone(), status_reply(on_status()));
                let new_server = start_scripted_server(new_path.clone(), status_reply(on_status()));
                let old_endpoint = format!("unix://{}", old_path.display());
                let new_endpoint = format!("unix://{}", new_path.display());
                let mut window = open_settings(app, &old_endpoint);
                load_ready(&mut window, status_reply(on_status()));
                open_link_ready(app, &mut window);
                assert_eq!(old_server.calls("server.pairing.open"), 1);
                window.update(|sw, _, cx| {
                    sw.set_server_context(&new_endpoint, crate::diagnostics::local(&new_endpoint, false, false), cx);
                    cx.notify();
                });
                window.draw();
                wait_for(app, &mut window, "the old window to close", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::ServerChanged)
                        && old_server.calls("server.pairing.close") == 1
                });
                window.read(|sw, _| {
                    let sheet = sw.pair_sheet.as_ref().unwrap();
                    assert!(sheet.session.is_none());
                    assert!(sheet.link.is_none());
                    assert_eq!(sw.modal, Some(Modal::Pair));
                });
                std::thread::sleep(Duration::from_millis(1200));
                app.run_until_parked();
                assert_eq!(old_server.calls("server.pairing.open"), 1);
                assert_eq!(new_server.calls("server.pairing.open"), 0);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn copy_link_clears_clipboard_on_close_if_unchanged() {
        with_sheet_test(
            module_path!(),
            "copy_link_clears_clipboard_on_close_if_unchanged",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_link_ready(app, &mut window);
                window.update(|sw, _, cx| sw.copy_pairing_link(cx));
                let link = server.link();
                let clipboard = app.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
                assert_eq!(clipboard.as_deref(), Some(link.as_str()));
                window.read(|sw, _| {
                    assert_eq!(sw.toast.as_ref().map(|(m, _)| m.as_ref()), Some("Copied pairing link"));
                });
                window.update(|sw, _, cx| sw.close_modal(cx));
                let mut cleared = false;
                for _ in 0..100 {
                    app.run_until_parked();
                    let clip = app.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
                    if window.read(|sw, _| sw.modal.is_none()) && clip.as_deref() != Some(link.as_str()) {
                        cleared = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                assert!(cleared, "closing the sheet clears an unchanged copied link");

                server.set_pairing(on_status());
                window.update(|sw, window, cx| {
                    sw.request_pair(PairRequest::CurrentServer, window, cx);
                    cx.notify();
                });
                wait_for(app, &mut window, "a fresh sheet", |sw| {
                    sw.pair_sheet
                        .as_ref()
                        .is_some_and(|sheet| sheet.phase == SheetPhase::Tailscale && sheet.session.is_none())
                });
                window.update(|sw, _, cx| sw.begin_pairing_link(cx));
                wait_for(app, &mut window, "a fresh link", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
                });
                window.update(|sw, _, cx| sw.copy_pairing_link(cx));
                app.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("newer copy".to_owned())));
                window.update(|sw, _, cx| sw.close_modal(cx));
                std::thread::sleep(Duration::from_millis(250));
                app.run_until_parked();
                let clipboard = app.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
                assert_eq!(clipboard.as_deref(), Some("newer copy"));
            },
        );
    }

    #[::core::prelude::v1::test]
    fn link_and_code_never_reach_toasts_titles_or_last_error() {
        with_sheet_test(
            module_path!(),
            "link_and_code_never_reach_toasts_titles_or_last_error",
            status_reply(on_status()),
            |app, mut window, server, _| {
                open_waiting(app, &mut window, &server);
                server.set_behavior(
                    "server.pairing.confirm",
                    Behavior::Reply(json!({
                        "pairing": {
                            "state": "on",
                            "devices": [{
                                "id": DEVICE_ID,
                                "name": "Zyxwv Lab",
                                "paired_at": "2026-12-17T00:00:00Z",
                                "connected": true,
                            }],
                        },
                    })),
                );
                window.update(|sw, _, cx| sw.copy_pairing_link(cx));
                window.read(|sw, _| {
                    let toast = sw.toast.as_ref().map(|(m, _)| m.as_ref().to_owned()).unwrap_or_default();
                    assert_eq!(toast, "Copied pairing link");
                    assert!(!toast.contains(LINK_TOKEN));
                    assert_eq!(sw.server_state.last_error, None);
                });
                window.update(|sw, _, cx| sw.pairing_choice(ChoiceAction::Approve, cx));
                wait_for(app, &mut window, "the paired state", |sw| {
                    sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Approved)
                });
                window.draw();
                window.read(|sw, _| {
                    let toast = sw.toast.as_ref().map(|(m, _)| m.as_ref().to_owned()).unwrap_or_default();
                    assert_eq!(toast, "Device paired");
                    for secret in [LINK, LINK_TOKEN, CODE, REQUEST_ID, DEVICE_ID] {
                        assert!(!toast.contains(secret), "toast leaked {secret}: {toast}");
                    }
                    assert_eq!(sw.server_state.last_error, None);
                    let sheet = sw.pair_sheet.as_ref().unwrap();
                    assert_eq!(sheet.approved_name.as_deref(), Some("lab-beta"));
                });
                window.read(|sw, _| {
                    assert_eq!(sw.server_state.last_error, None);
                    assert_eq!(sw.modal, Some(Modal::Pair));
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn ineligible_server_keeps_tailnet_sheet() {
        if !crate::workspace::tests::test_workspace_child(
            module_path!(),
            "ineligible_server_keeps_tailnet_sheet",
            |_, _| {},
        ) {
            return;
        }
        let platform = gpui_linux::linux_platform(gpui_kit::WindowingModes::HEADLESS);
        let app = gpui_kit::TestAppContext::build_with_text_system(
            gpui_kit::TestDispatcher::new(0),
            None,
            platform.text_system(),
        );
        let endpoint = "unix:///fixture/lab-alpha.sock";
        let settings = app.update(|cx| {
            gpui_kit::init(cx);
            crate::settings_window::open_window(
                Section::General,
                Settings::default(),
                Some(endpoint.to_owned()),
                endpoint.to_owned(),
                crate::diagnostics::local(endpoint, false, false),
                cx,
            )
            .unwrap()
        });
        let mut view = gpui_kit::VisualTestContext::from_window(settings.into(), &app);
        view.simulate_accessibility_activation();
        settings
            .update(&mut view, |sw, window, cx| {
                window.activate_window();
                let reply = status_reply(json!(null));
                sw.nav.push(Page::Section(Section::Server));
                sw.server_state.busy = None;
                sw.server_state.load = ServerLiveLoad::Ready(Box::new(ready_info(reply)));
                sw.server.pairing = Ok("https://lab-alpha.tailfixture.ts.net".to_owned());
                sw.modal = Some(Modal::Pair);
                sw.modal_focus.focus(window, cx);
                sw.sync_pair_sheet_after_status();
                assert!(sw.pair_sheet.is_none());
                cx.notify();
            })
            .unwrap();
        view.run_until_parked();
        view.update(|window, cx| {
            window.draw(cx).clear(cx);
            let tree: Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
            let labels: Vec<String> = tree["nodes"]
                .as_object()
                .unwrap()
                .values()
                .filter_map(|node| node["aria"]["label"].as_str().map(str::to_owned))
                .collect();
            assert!(labels.iter().any(|label| label == "Copy Address"), "legacy tailnet sheet: {labels:?}");
            assert!(!labels.iter().any(|label| label == "Use a Pairing Link Instead"));
            assert!(!labels.iter().any(|label| label == "Copy Link"));
        });
    }

    #[::core::prelude::v1::test]
    fn qr_view_has_image_role_and_fixed_name() {
        if !crate::workspace::tests::test_workspace_child(
            module_path!(),
            "qr_view_has_image_role_and_fixed_name",
            |_, _| {},
        ) {
            return;
        }
        let platform = gpui_linux::linux_platform(gpui_kit::WindowingModes::HEADLESS);
        let app = gpui_kit::TestAppContext::build_with_text_system(
            gpui_kit::TestDispatcher::new(0),
            None,
            platform.text_system(),
        );
        let endpoint = "unix:///fixture/lab-alpha.sock";
        let settings = app.update(|cx| {
            gpui_kit::init(cx);
            crate::settings_window::open_window(
                Section::General,
                Settings::default(),
                Some(endpoint.to_owned()),
                endpoint.to_owned(),
                crate::diagnostics::local(endpoint, false, false),
                cx,
            )
            .unwrap()
        });
        let mut view = gpui_kit::VisualTestContext::from_window(settings.into(), &app);
        view.simulate_accessibility_activation();
        settings
            .update(&mut view, |sw, window, cx| {
                window.activate_window();
                let reply = status_reply(on_status());
                sw.nav.push(Page::Section(Section::Server));
                sw.server_state.busy = None;
                sw.server_state.load = ServerLiveLoad::Ready(Box::new(ready_info(reply)));
                let mut sheet =
                    PairingSheet::new(endpoint.to_owned(), Some("lab-alpha".to_owned()), false, SheetPhase::LinkReady);
                sheet.link = Some(PairingLink::new(LINK));
                sheet.our_open_until = Some(OPEN_UNTIL.to_owned());
                sheet.latest_open_until = Some(OPEN_UNTIL.to_owned());
                sw.pair_sheet = Some(sheet);
                sw.modal = Some(Modal::Pair);
                sw.modal_focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        view.run_until_parked();
        view.update(|window, cx| {
            window.draw(cx).clear(cx);
            let raw = window.debug_a11y_tree_json().unwrap();
            let tree: Value = serde_json::from_str(&raw).unwrap();
            let labels: Vec<(String, String)> = tree["nodes"]
                .as_object()
                .unwrap()
                .values()
                .map(|node| {
                    (
                        node["aria"]["role"].as_str().unwrap_or_default().to_owned(),
                        node["aria"]["label"].as_str().unwrap_or_default().to_owned(),
                    )
                })
                .collect();
            assert!(
                labels.iter().any(|(role, label)| role == "Image" && label == "Pairing QR code"),
                "missing QR image role: {labels:?}"
            );
            for secret in [LINK, LINK_TOKEN] {
                assert!(!raw.contains(secret), "tree contains the link: {secret}");
            }
        });
    }
}
