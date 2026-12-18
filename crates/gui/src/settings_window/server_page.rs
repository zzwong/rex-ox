//! Settings > Server: reads server status, version and identity over the
//! control socket, gates local server and Tailscale changes behind confirmation
//! sheets, and edits this client's label.

use std::time::{Duration, Instant, SystemTime};

use gpui_kit::{prelude::*, *};
use rex_core::{
    control::Control,
    server,
    session::{
        self, TailscaleHttpsState, TailscaleState, TailscaleStatus, validate_client_label, validate_tailscale_hostname,
    },
};
use serde_json::json;

use super::{
    PairRequest, SettingsWindow,
    kit::{self, ButtonStyle, TileSize, text_field_box},
    listeners::{LISTENER_LIMIT, ListenerRow, display_address, reported_listeners},
    model::{
        Modal, Page, Section, ServerAction, ServerCheckFailure, ServerCompatibility, ServerLiveInfo, ServerLiveLoad,
        ServerSnapshot, StartOffer, format_server_uptime, next_server_uptime_update, server_confirm_copy,
        ssh_start_message, stop_server_target,
    },
    pages_core::detail_kv,
    server_binary::read_local_installation,
};
use crate::{
    glyphs::{self, Glyph, Grid},
    server_start::{self, Failure, Launcher, Plan},
    theme::{Theme, alpha, color},
    workspace::write_explicit_clipboard,
};

const CHECKING_SERVER_STATUS: &str = "Checking…";
const STARTING_SERVER: &str = "Starting…";
const CONFIRM_POLL: Duration = Duration::from_millis(200);
const FOUND_SERVER: &str = "Another Rex server was already answering at the socket, so Start Server didn't start one.";
const OTHER_SERVER: &str = "A Rex server is answering, but Start Server couldn't confirm it's the one it started.";

/// Which server answered after a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answered {
    /// The server this start launched.
    Ours,
    /// A server that was already at the socket, so nothing was launched.
    Found,
    /// A server the launch may or may not have started: its build or start
    /// time didn't match.
    Other,
}

enum ServerOpResult {
    Stopped,
    Updated { toast: &'static str, info: Box<ServerLiveInfo> },
}

fn sync_tailscale_snapshot(server_snap: &mut ServerSnapshot, ts: Option<&TailscaleStatus>) {
    server_snap.tailscale_user = ts.and_then(|t| t.account_login.clone());
    if server::is_local(&server_snap.local_endpoint) {
        server_snap.remote_address = ts.and_then(TailscaleStatus::reachable_url);
        server_snap.pairing = ts.map_or(Err("Turn on Tailscale to pair another device."), TailscaleStatus::pairing_url);
    } else {
        server_snap.pairing = Err(super::model::NOT_HERE);
    }
}

fn run_on_endpoint<T: Send + 'static>(
    endpoint: String,
    work: impl FnOnce(Control) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<T>> + Send>>
    + Send
    + 'static,
) -> futures::channel::oneshot::Receiver<anyhow::Result<T>> {
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let res = match rt {
            Ok(rt) => rt.block_on(async move {
                let (ctl, _events) = Control::connect_as(&endpoint, "rex-gui").await?;
                let close_ctl = ctl.clone();
                let out = work(ctl).await;
                close_ctl.close();
                // Allow the close frame to flush before the runtime drops so the
                // server doesn't hold the short-lived client waiting to reconnect.
                tokio::time::sleep(std::time::Duration::from_millis(140)).await;
                out
            }),
            Err(e) => Err(e.into()),
        };
        let _ = tx.send(res);
    });
    rx
}

fn run_detached<T: Send + 'static>(
    work: impl FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>> + Send + 'static,
    stopped: T,
) -> futures::channel::oneshot::Receiver<T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let res = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt.block_on(work()),
            Err(_) => stopped,
        };
        let _ = tx.send(res);
    });
    rx
}

/// Launches once, then waits for the server that launch created to answer.
async fn start_and_confirm(
    launcher: &Launcher,
    socket: &std::path::Path,
    endpoint: &str,
    background: &BackgroundExecutor,
    launched_tx: futures::channel::oneshot::Sender<()>,
) -> Result<ServerLiveInfo, Failure> {
    let launched = server_start::launch(launcher, socket, server_start::LAUNCH_WITHIN).await?;
    let _ = launched_tx.send(());
    let deadline = Instant::now() + server_start::CONFIRM_WITHIN;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let Ok(Ok(info)) = tokio::time::timeout(left, read_started(endpoint, launcher, launched, background)).await {
            return Ok(info);
        }
        if Instant::now() + CONFIRM_POLL >= deadline {
            return Err(Failure::Unconfirmed);
        }
        tokio::time::sleep(CONFIRM_POLL).await;
    }
}

async fn read_started(
    endpoint: &str,
    launcher: &Launcher,
    launched: server_start::Launched,
    background: &BackgroundExecutor,
) -> anyhow::Result<ServerLiveInfo> {
    let (ctl, _events) = Control::connect_as(endpoint, "rex-gui").await?;
    let result = async {
        let info = read_live_info(&ctl, background).await?;
        let pid = u32::try_from(info.status.pid)?;
        // Running means the process that answers is the one this start created,
        // not a server another program started at the same moment.
        anyhow::ensure!(
            ctl.local_peer_pid(ctl.connection()) == Some(pid) && launched.started(pid, launcher),
            "Another process answered at the server socket."
        );
        Ok(info)
    }
    .await;
    ctl.close();
    // Allow the close frame to flush before the runtime drops so the server
    // doesn't hold the short-lived client waiting to reconnect.
    tokio::time::sleep(Duration::from_millis(140)).await;
    result
}

/// Runs the launcher once on an SSH host, then waits for a server to answer
/// through the forward. The [`Answered`] value says which server answered:
/// [`Answered::Found`] when one was already at the socket and nothing ran,
/// [`Answered::Ours`] when it reports the checked build and started after
/// the launch by the host's clock, and [`Answered::Other`] otherwise.
async fn start_and_confirm_ssh(
    checked: &server_start::ssh::Checked,
    endpoint: &str,
    background: &BackgroundExecutor,
    launched_tx: futures::channel::oneshot::Sender<()>,
) -> Result<(ServerLiveInfo, Answered), Failure> {
    let launched = match server_start::ssh::launch(checked, server_start::LAUNCH_WITHIN).await {
        Ok(launched) => launched,
        Err(Failure::Occupied) => {
            // Something took the path after the check. Report a server that
            // answers there rather than a bare refusal.
            let found = tokio::time::timeout(server_start::CONFIRM_WITHIN, read_status(endpoint, background)).await;
            return match found {
                Ok(Ok(info)) => Ok((info, Answered::Found)),
                _ => Err(Failure::Occupied),
            };
        }
        Err(failure) => return Err(failure),
    };
    let _ = launched_tx.send(());
    let deadline = Instant::now() + server_start::CONFIRM_WITHIN;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let Ok(Ok(info)) = tokio::time::timeout(left, read_status(endpoint, background)).await {
            let answered = answered_after_launch(&info, &checked.build, &launched);
            return Ok((info, answered));
        }
        if Instant::now() + CONFIRM_POLL >= deadline {
            return Err(Failure::Unconfirmed);
        }
        tokio::time::sleep(CONFIRM_POLL).await;
    }
}

/// Whether the server that answered after a launch is the one it started.
fn answered_after_launch(info: &ServerLiveInfo, build: &str, launched: &server_start::ssh::Launched) -> Answered {
    let ours = info.running_version() == Some(build)
        && crate::activity::parse_rfc3339(&info.status.started_at).is_some_and(|at| launched.started(at));
    if ours { Answered::Ours } else { Answered::Other }
}

async fn read_status(endpoint: &str, background: &BackgroundExecutor) -> anyhow::Result<ServerLiveInfo> {
    let (ctl, _events) = Control::connect_as(endpoint, "rex-gui").await?;
    let result = read_live_info(&ctl, background).await;
    ctl.close();
    // Allow the close frame to flush before the runtime drops.
    tokio::time::sleep(Duration::from_millis(140)).await;
    result
}

fn checked_status(reply: &serde_json::Value) -> anyhow::Result<session::ServerStatus> {
    let status = session::ServerStatus::parse(reply);
    // Optional capabilities vary by revision. The identity and session count
    // also feed the local installation check and Stop confirmation.
    anyhow::ensure!(
        status.pid > 0 && !status.instance_id.trim().is_empty() && reply["session_count"].is_u64(),
        "Invalid server.status reply."
    );
    Ok(status)
}

async fn read_live_info(ctl: &Control, background: &BackgroundExecutor) -> anyhow::Result<ServerLiveInfo> {
    let connection = ctl.connection();
    let negotiated_revision = ctl.connection_info().map(|i| i.revision);
    let status = checked_status(&ctl.call_on_connection(connection, "server.status", json!({})).await?)?;
    let version = session::server_version(ctl).await.ok();
    let whoami = session::server_whoami(ctl).await.ok();
    anyhow::ensure!(ctl.connection() == connection, "The server connection changed while reading status.");
    let installed = read_local_installation(ctl, connection, status.pid, background).await;
    anyhow::ensure!(
        ctl.is_up() && ctl.connection() == connection,
        "The server connection changed while reading status."
    );
    Ok(ServerLiveInfo { status, version, negotiated_revision, whoami, installed })
}

#[derive(Debug, PartialEq, Eq)]
struct TailscaleErrorFootnote {
    text: String,
    danger: bool,
}

fn tailscale_error_footnote(status: &TailscaleStatus) -> Option<TailscaleErrorFootnote> {
    let err = status.error.as_deref()?;
    Some(if status.state == TailscaleState::Starting {
        TailscaleErrorFootnote { text: err.to_owned(), danger: false }
    } else {
        TailscaleErrorFootnote { text: format!("Tailscale error: {err}"), danger: true }
    })
}

fn ts_state_pill(state: TailscaleState, theme: &Theme) -> Div {
    let (bg, border, fg) = match state {
        TailscaleState::Running => (alpha(theme.ok, 0.14), alpha(theme.ok, 0.35), color(theme.ok)),
        TailscaleState::Starting | TailscaleState::NeedsLogin | TailscaleState::NeedsMachineApproval => {
            (alpha(theme.accent, 0.14), alpha(theme.accent, 0.35), color(theme.accent))
        }
        TailscaleState::Disabled => (kit::control_bg(theme), kit::hairline(theme), color(theme.muted)),
    };
    div()
        .px(px(8.0))
        .py(px(2.5))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(state.label())
}

fn detail_address_row(kind: &str, value: String, note: Option<String>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(12.0))
        .text_size(px(12.0))
        .text_color(color(theme.muted))
        .child(div().flex_shrink_0().child(kind.to_owned()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .child(div().text_color(color(theme.text)).child(value))
                .children(note.map(|note| div().text_size(px(11.0)).child(note))),
        )
}

fn render_listener_group(load: &ServerLiveLoad, theme: &Theme, cx: &Context<SettingsWindow>) -> impl IntoElement {
    let group = div()
        .id("server-reported-listeners")
        .mt(px(4.0))
        .max_h(px(140.0))
        .overflow_y_scroll()
        .pr(super::scrollbars::TRACK_WIDTH)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .text_size(px(12.0))
        .text_color(color(theme.muted))
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Listeners reported by this server"));
    let viewport = match reported_listeners(load) {
        Ok(listeners) => group
            .children(listeners.iter().take(LISTENER_LIMIT).map(|listener| {
                let row = ListenerRow::from_listener(listener);
                detail_address_row(
                    row.kind,
                    row.bound,
                    row.configured.map(|addr| format!("Configured as {addr}")),
                    theme,
                )
            }))
            .when(listeners.len() > LISTENER_LIMIT, |group| group.child("More listeners not shown")),
        Err(message) => group.child(message),
    };
    super::scrollbars::region(viewport, theme, cx.listener(SettingsWindow::dismiss_menus_on_press))
}

impl SettingsWindow {
    pub(crate) fn server_connection_restored(&mut self, endpoint: &str, cx: &mut Context<Self>) {
        if self.nav.current() == Page::Section(Section::Server)
            && server::same_server(&self.server.local_endpoint, endpoint)
            && !matches!(self.server_state.load, ServerLiveLoad::Unchecked)
            && matches!(self.server_state.busy, None | Some(CHECKING_SERVER_STATUS))
        {
            self.check_server_status(cx);
        }
    }

    pub fn maybe_refresh_server_status(&mut self, cx: &mut Context<Self>) {
        if self.server_state.busy.is_none() {
            self.refresh_server_status(cx);
        }
    }

    pub fn refresh_server_status(&mut self, cx: &mut Context<Self>) {
        if self.server_state.busy.is_some() {
            return;
        }
        self.server_state.last_error = None;
        self.check_server_status(cx);
    }

    fn check_server_status(&mut self, cx: &mut Context<Self>) {
        self.server_state.op_seq += 1;
        let seq = self.server_state.op_seq;
        let tailscale_events = self.server_state.tailscale_events;
        // Read before the check, so a start that finishes during it makes the
        // resulting offer stale.
        let flights = server_start::Flight::finished();
        self.server_state.busy = Some(CHECKING_SERVER_STATUS);
        self.server_state.load = ServerLiveLoad::Loading;
        self.server_uptime_task = None;
        let endpoint = self.server.local_endpoint.clone();
        let background = cx.background_executor().clone();
        cx.notify();

        let rx = run_on_endpoint(endpoint.clone(), move |ctl| {
            Box::pin(async move { read_live_info(&ctl, &background).await })
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Status check stopped.")));
            let _ = this.update(cx, |sw, cx| {
                sw.finish_server_check(&endpoint, seq, tailscale_events, flights, res, cx);
            });
        })
        .detach();
    }

    fn finish_server_check(
        &mut self,
        endpoint: &str,
        seq: u64,
        tailscale_events: u64,
        flights: u64,
        result: anyhow::Result<ServerLiveInfo>,
        cx: &mut Context<Self>,
    ) {
        if self.server.local_endpoint != endpoint || self.server_state.op_seq != seq {
            return;
        }
        self.server_state.busy = None;
        // The status reply can predate a Tailscale event delivered on the workspace connection.
        if self.server_state.tailscale_events != tailscale_events {
            self.check_server_status(cx);
            return;
        }
        match result {
            Ok(info) => self.apply_live_server_info(info, cx),
            Err(err) => self.apply_server_load_error(&err),
        }
        self.offer_server_start(flights, cx);
        cx.notify();
    }

    fn apply_server_load_error(&mut self, err: &anyhow::Error) {
        self.server_uptime_task = None;
        self.server = ServerSnapshot::detect(Some(&self.server.local_endpoint));
        self.server_state.load = ServerLiveLoad::from_error(err);
        self.server_state.start = StartOffer::DEFAULT;
    }

    fn apply_live_server_info(&mut self, info: ServerLiveInfo, cx: &Context<Self>) {
        if self.server_state.ready_info().is_none_or(|old| old.status.started_at != info.status.started_at) {
            self.server_uptime_task = None;
        }
        if let Some(v) = &info.version {
            self.report.server = Some(v.clone());
        }
        if server_start::default_endpoint(&self.server.local_endpoint, &self.local_server).is_some()
            && let Some(installed) = &info.installed
            && let Some(image) = installed.image
        {
            server_start::remember_running(&installed.path, image);
        }
        self.server_state.start = StartOffer::DEFAULT;
        sync_tailscale_snapshot(&mut self.server, info.status.tailscale.as_ref());
        self.server_state.load = ServerLiveLoad::Ready(Box::new(info));
        self.sync_server_uptime_timer(cx);
    }

    pub(super) fn sync_server_uptime_timer(&mut self, cx: &Context<Self>) {
        let Some(info) =
            self.server_state.ready_info().filter(|_| self.nav.current() == Page::Section(Section::Server))
        else {
            self.server_uptime_task = None;
            return;
        };
        if self.server_uptime_task.is_some() {
            return;
        }
        let Some(started_at) = crate::activity::parse_rfc3339(&info.status.started_at) else {
            return;
        };
        self.server_uptime_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let delay = next_server_uptime_update(started_at, SystemTime::now());
                cx.background_executor().timer(delay).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    pub(crate) fn invalidate_tailscale_status(&mut self, endpoint: &str, cx: &mut Context<Self>) {
        if server::same_server(&self.server.local_endpoint, endpoint) {
            self.server_state.tailscale_events += 1;
            self.maybe_refresh_server_status(cx);
        }
    }

    pub fn apply_tailscale_status(&mut self, endpoint: &str, ts: TailscaleStatus, cx: &mut Context<Self>) {
        if !server::same_server(&self.server.local_endpoint, endpoint) {
            return;
        }
        self.server_state.tailscale_events += 1;
        sync_tailscale_snapshot(&mut self.server, Some(&ts));
        if let ServerLiveLoad::Ready(info) = &mut self.server_state.load {
            info.status.tailscale = Some(ts);
        }
        cx.notify();
    }

    /// Decides what **Start Server** offers after a status check. Only a
    /// **No listener** result at This Computer's default socket, or a **No
    /// server** result for an `ssh://` host without a socket, can lead to an
    /// enabled button, and only once a qualified launcher is identified.
    /// `flights` is `Flight::finished()` when the status check began.
    fn offer_server_start(&mut self, flights: u64, cx: &mut Context<Self>) {
        if server_start::ssh::target(&self.server.local_endpoint).is_some() {
            let stopped = matches!(
                self.server_state.load,
                ServerLiveLoad::Unavailable { reason: ServerCheckFailure::NoServer, .. }
            );
            self.server_state.start = if stopped {
                let endpoint = self.server.local_endpoint.clone();
                self.identify_start_plan(flights, cx, move || {
                    Box::pin(async move { server_start::ssh::check(&endpoint).await.map(Plan::Ssh) })
                });
                StartOffer::Unavailable(server_start::Unavailable::CheckingHost)
            } else {
                StartOffer::DEFAULT
            };
            return;
        }
        let this_computer = server_start::default_endpoint(&self.server.local_endpoint, &self.local_server).is_some();
        let stopped = matches!(
            self.server_state.load,
            ServerLiveLoad::Unavailable { reason: ServerCheckFailure::NoListener, .. }
        );
        self.server_state.start = if !this_computer {
            StartOffer::Unavailable(server_start::Unavailable::NotThisComputer)
        } else if !stopped {
            StartOffer::DEFAULT
        } else {
            match server_start::precheck(&self.server.local_endpoint, &self.local_server) {
                Err(why) => StartOffer::Unavailable(why),
                Ok(socket) => {
                    self.identify_start_plan(flights, cx, move || {
                        Box::pin(async move {
                            server_start::identify().await.map(|launcher| Plan::Local { launcher, socket })
                        })
                    });
                    StartOffer::Unavailable(server_start::Unavailable::Checking)
                }
            }
        };
    }

    fn identify_start_plan(
        &mut self,
        flights: u64,
        cx: &mut Context<Self>,
        identify: impl FnOnce() -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Plan, server_start::Unavailable>> + Send>,
        > + Send
        + 'static,
    ) {
        let seq = self.server_state.op_seq;
        let endpoint = self.server.local_endpoint.clone();
        let rx = run_detached(identify, Err(server_start::Unavailable::UnknownBuild));
        cx.spawn(async move |this, cx| {
            let result = rx.await.unwrap_or(Err(server_start::Unavailable::UnknownBuild));
            let _ = this.update(cx, |sw, cx| {
                if sw.server.local_endpoint != endpoint
                    || sw.server_state.op_seq != seq
                    || !matches!(
                        sw.server_state.start,
                        StartOffer::Unavailable(
                            server_start::Unavailable::Checking | server_start::Unavailable::CheckingHost
                        )
                    )
                {
                    return;
                }
                sw.server_state.start = match result {
                    Ok(plan) => StartOffer::Ready { plan, flights },
                    Err(why) => StartOffer::Unavailable(why),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Replaces a **Start Server** offer that a finished start made stale.
    /// Returns whether the offer can still start.
    fn start_offer_current(&mut self) -> bool {
        match self.server_state.start {
            StartOffer::Ready { flights, .. } if server_start::Flight::current(flights) => true,
            StartOffer::Ready { .. } if !server_start::Flight::active() => {
                self.server_state.start = StartOffer::Unavailable(server_start::Unavailable::Stale);
                false
            }
            _ => false,
        }
    }

    pub(super) fn commit_server_start(&mut self, cx: &mut Context<Self>) {
        if self.server_state.busy.is_some() {
            return;
        }
        let StartOffer::Ready { plan, flights } = self.server_state.start.clone() else {
            self.modal = None;
            cx.notify();
            return;
        };

        let current = match &plan {
            Plan::Local { socket, .. } => {
                server_start::default_endpoint(&self.server.local_endpoint, &self.local_server).as_ref() == Some(socket)
            }
            Plan::Ssh(checked) => checked.is_for(&self.server.local_endpoint),
        };
        if !current {
            self.modal = None;
            self.server_state.start = StartOffer::Unavailable(server_start::Unavailable::NotThisComputer);
            cx.notify();
            return;
        }
        let flight = match server_start::Flight::begin(flights) {
            Ok(flight) => flight,
            Err(server_start::NotBegun::Busy) => {
                self.toast("Another Start Server is still running.", cx);
                return;
            }
            Err(server_start::NotBegun::Stale) => {
                self.server_state.start = StartOffer::Unavailable(server_start::Unavailable::Stale);
                self.modal = None;
                cx.notify();
                return;
            }
        };
        self.modal = None;
        self.server_modal_error = None;
        self.server_state.op_seq += 1;
        let seq = self.server_state.op_seq;
        self.server_state.busy = Some(STARTING_SERVER);
        self.server_state.start = StartOffer::Launching;
        self.server_state.last_error = None;
        self.server_uptime_task = None;
        let endpoint = self.server.local_endpoint.clone();
        let background = cx.background_executor().clone();
        cx.notify();

        let (launched_tx, launched_rx) = futures::channel::oneshot::channel();
        cx.spawn(async move |this, cx| {
            if launched_rx.await.is_ok() {
                let _ = this.update(cx, |sw, cx| {
                    if sw.server_state.op_seq == seq && sw.server_state.start == StartOffer::Launching {
                        sw.server_state.start = StartOffer::Confirming;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        let rx = {
            let endpoint = endpoint.clone();
            run_detached(
                move || {
                    Box::pin(async move {
                        let result = match &plan {
                            Plan::Local { launcher, socket } => {
                                start_and_confirm(launcher, socket, &endpoint, &background, launched_tx)
                                    .await
                                    .map(|info| (info, Answered::Ours))
                            }
                            Plan::Ssh(checked) => {
                                start_and_confirm_ssh(checked, &endpoint, &background, launched_tx).await
                            }
                        };
                        // The next start may begin once this one has fully finished.
                        drop(flight);
                        result
                    })
                },
                Err(Failure::Spawn),
            )
        };
        cx.spawn(async move |this, cx| {
            let result = rx.await.unwrap_or(Err(Failure::Unconfirmed));
            let _ = this.update(cx, |sw, cx| sw.finish_server_start(&endpoint, seq, result, cx));
        })
        .detach();
    }

    fn finish_server_start(
        &mut self,
        endpoint: &str,
        seq: u64,
        result: Result<(ServerLiveInfo, Answered), Failure>,
        cx: &mut Context<Self>,
    ) {
        if self.server.local_endpoint != endpoint || self.server_state.op_seq != seq {
            return;
        }
        self.server_state.busy = None;
        match result {
            Ok((info, answered)) => {
                self.apply_live_server_info(info, cx);
                match answered {
                    Answered::Ours => self.toast("Started the Rex server", cx),
                    Answered::Found => self.server_state.last_error = Some(FOUND_SERVER.to_owned()),
                    Answered::Other => self.server_state.last_error = Some(OTHER_SERVER.to_owned()),
                }
                // A window that couldn't attach to this server tries again,
                // as its Retry does.
                let endpoint = endpoint.to_owned();
                cx.defer(move |cx| {
                    for ws in crate::workspace::workspace_windows(cx) {
                        let _ = ws.update(cx, |ws, _, cx| ws.retry_after_server_start(&endpoint, cx));
                    }
                });
            }
            Err(failure) => {
                self.server_state.start = StartOffer::Failed;
                self.server_state.last_error = Some(failure.message());
            }
        }
        cx.notify();
    }

    fn open_server_confirm(&mut self, action: ServerAction, window: &mut Window, cx: &mut Context<Self>) {
        let ssh_start = action == ServerAction::Start
            && matches!(self.server_state.start, StartOffer::Ready { plan: Plan::Ssh(_), .. });
        if !server::is_local(&self.server.local_endpoint) && !ssh_start {
            self.toast("Server settings can only be changed on the local socket.", cx);
            return;
        }
        if self.server_state.busy.is_some() {
            return;
        }
        if action == ServerAction::Start && !self.start_offer_current() {
            cx.notify();
            return;
        }
        self.enter_modal_focus(window, cx);
        self.server_modal_error = None;
        let current_ts = self.server_state.ready_info().and_then(|i| i.status.tailscale.as_ref());
        match action {
            ServerAction::TailscaleEnable => {
                self.ts_enable_limit_access = current_ts.is_none_or(TailscaleStatus::limit_access);
                let host = current_ts.and_then(TailscaleStatus::short_hostname).unwrap_or("");
                self.ts_hostname_input.update(cx, |s, cx| s.set_value(host, window, cx));
            }
            ServerAction::TailscaleRename => {
                let host = current_ts.and_then(TailscaleStatus::short_hostname).unwrap_or("");
                self.ts_hostname_input.update(cx, |s, cx| {
                    s.set_value(host, window, cx);
                    s.focus(window, cx);
                });
            }
            _ => {}
        }
        self.modal = Some(Modal::ConfirmServer(action));
        cx.notify();
    }

    pub fn commit_server_action(&mut self, action: ServerAction, cx: &mut Context<Self>) {
        if action == ServerAction::Start {
            self.commit_server_start(cx);
            return;
        }
        let endpoint = self.server.local_endpoint.clone();
        if !server::is_local(&endpoint) {
            self.modal = None;
            self.toast("Server settings can only be changed on the local socket.", cx);
            return;
        }
        if self.server_state.busy.is_some() {
            return;
        }

        let validated_hostname = match action {
            ServerAction::TailscaleEnable => {
                let raw = self.ts_hostname_input.read(cx).value().trim().to_owned();
                if raw.is_empty() {
                    None
                } else {
                    match validate_tailscale_hostname(&raw) {
                        Ok(h) => Some(h),
                        Err(msg) => {
                            self.server_modal_error = Some(msg.to_owned());
                            cx.notify();
                            return;
                        }
                    }
                }
            }
            ServerAction::TailscaleRename => {
                let raw = self.ts_hostname_input.read(cx).value().to_string();
                match validate_tailscale_hostname(&raw) {
                    Ok(h) => Some(h),
                    Err(msg) => {
                        self.server_modal_error = Some(msg.to_owned());
                        cx.notify();
                        return;
                    }
                }
            }
            _ => None,
        };
        let allow_tailnet_members = !self.ts_enable_limit_access;

        self.modal = None;
        self.server_modal_error = None;
        self.server_state.op_seq += 1;
        let seq = self.server_state.op_seq;
        self.server_state.busy = Some(match action {
            ServerAction::Start => STARTING_SERVER,
            ServerAction::Stop => "Stopping…",
            _ => "Updating Tailscale…",
        });
        let tailscale_events = self.server_state.tailscale_events;
        self.server_state.last_error = None;
        let background = cx.background_executor().clone();
        cx.notify();

        let rx = run_on_endpoint(endpoint, move |ctl| {
            Box::pin(async move {
                match action {
                    ServerAction::Start => anyhow::bail!("Start Server runs without a connection."),
                    ServerAction::Stop => {
                        session::server_stop(&ctl, false).await?;
                        Ok(ServerOpResult::Stopped)
                    }
                    ServerAction::TailscaleEnable => {
                        session::server_tailscale_enable(&ctl, validated_hostname.as_deref(), allow_tailnet_members)
                            .await?;
                        let info = Box::new(read_live_info(&ctl, &background).await?);
                        Ok(ServerOpResult::Updated { toast: "Enabled built-in Tailscale", info })
                    }
                    ServerAction::TailscaleDisable => {
                        session::server_tailscale_disable(&ctl).await?;
                        let info = Box::new(read_live_info(&ctl, &background).await?);
                        Ok(ServerOpResult::Updated { toast: "Disabled built-in Tailscale", info })
                    }
                    ServerAction::TailscaleSetLimitAccess { limit_to_account } => {
                        session::server_tailscale_enable(&ctl, None, !limit_to_account).await?;
                        let info = Box::new(read_live_info(&ctl, &background).await?);
                        Ok(ServerOpResult::Updated {
                            toast: if limit_to_account {
                                "Limited Tailscale access to your account"
                            } else {
                                "Allowed tailnet members"
                            },
                            info,
                        })
                    }
                    ServerAction::TailscaleLogin => {
                        session::server_tailscale_login(&ctl).await?;
                        let info = Box::new(read_live_info(&ctl, &background).await?);
                        Ok(ServerOpResult::Updated { toast: "Requested Tailscale sign-in link", info })
                    }
                    ServerAction::TailscaleLogout => {
                        session::server_tailscale_logout(&ctl).await?;
                        let info = Box::new(read_live_info(&ctl, &background).await?);
                        Ok(ServerOpResult::Updated { toast: "Signed out of Tailscale", info })
                    }
                    ServerAction::TailscaleRename => {
                        let host = validated_hostname.as_deref().unwrap_or_default();
                        session::server_tailscale_rename(&ctl, host).await?;
                        let info = Box::new(read_live_info(&ctl, &background).await?);
                        Ok(ServerOpResult::Updated { toast: "Renamed Tailscale device", info })
                    }
                }
            })
        });

        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Server action stopped.")));
            let _ = this.update(cx, |sw, cx| {
                if sw.server_state.op_seq != seq {
                    return;
                }
                sw.server_state.busy = None;
                match res {
                    Ok(ServerOpResult::Stopped) => {
                        // A Stop acknowledgement is not a status observation. Probing a
                        // socket-activated service here could immediately start it again.
                        sw.server_uptime_task = None;
                        sw.server = ServerSnapshot::detect(Some(&sw.server.local_endpoint));
                        sw.server_state.load = ServerLiveLoad::Unchecked;
                        sw.server_state.start = StartOffer::DEFAULT;
                        sw.toast("Stop requested. Refresh to check server status.", cx);
                    }
                    Ok(ServerOpResult::Updated { toast, info }) => {
                        if sw.server_state.tailscale_events == tailscale_events {
                            sw.apply_live_server_info(*info, cx);
                        }
                        sw.toast(toast, cx);
                    }
                    Err(err) => {
                        let lost_status = matches!(
                            ServerCheckFailure::from_error(&err),
                            ServerCheckFailure::NoListener | ServerCheckFailure::Incompatible(_)
                        );
                        if lost_status {
                            sw.apply_server_load_error(&err);
                        }
                        if !lost_status || sw.modal == Some(Modal::Pair) {
                            sw.server_state.last_error = Some(format!("{err:#}"));
                        }
                        sw.toast("Server action failed", cx);
                    }
                }
                if !matches!(action, ServerAction::Stop)
                    && (sw.server_state.tailscale_events != tailscale_events || sw.modal == Some(Modal::Pair))
                    && !matches!(sw.server_state.load, ServerLiveLoad::Unchecked)
                {
                    // Recheck the current state without clearing an action error or retrying the action.
                    sw.check_server_status(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn commit_client_label(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.client_label_input.read(cx).value().to_string();
        match validate_client_label(&raw) {
            Ok(clean) => {
                self.client_label_error = None;
                if raw != clean {
                    self.client_label_input.update(cx, |s, cx| s.set_value(clean.clone(), window, cx));
                }
                self.data.client_label = clean.clone();
                if self.save_and_notify(cx) {
                    self.toast(if clean.is_empty() { "Cleared client label" } else { "Saved client label" }, cx);
                }
            }
            Err(msg) => {
                self.client_label_error = Some(msg.to_owned());
                cx.notify();
            }
        }
    }

    fn toggle_server_details(&mut self, cx: &mut Context<Self>) {
        self.show_server_details = !self.show_server_details;
        cx.notify();
    }

    pub fn render_server_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let srv = &self.server;
        let local = server::is_local(&srv.local_endpoint);
        let busy = self.server_state.busy;
        let idle = busy.is_none();
        let live = self.server_state.ready_info();
        let server_running = live.is_some();

        let refresh_btn = self
            .secondary_button(
                "srv-refresh",
                "Refresh",
                ButtonStyle::Neutral,
                idle,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| sw.refresh_server_status(cx)),
            )
            .into_any_element();

        let start = &self.server_state.start;
        let start_running = matches!(start, StartOffer::Launching | StartOffer::Confirming | StartOffer::Failed);
        let start_shown = if server_start::ssh::target(&srv.local_endpoint).is_some() {
            start_running
                || matches!(
                    self.server_state.load,
                    ServerLiveLoad::Unavailable { reason: ServerCheckFailure::NoServer, .. }
                )
        } else {
            local && (matches!(self.server_state.load, ServerLiveLoad::Unavailable { .. }) || start_running)
        };
        let start_ready = matches!(start, StartOffer::Ready { flights, .. } if server_start::Flight::current(*flights));
        let start_note = match start {
            StartOffer::Unavailable(why) => Some(why.message()),
            StartOffer::Ready { .. } if !start_ready && !server_start::Flight::active() => {
                Some(server_start::Unavailable::Stale.message())
            }
            StartOffer::Launching => Some("Running rex server start…".to_owned()),
            StartOffer::Confirming => Some("Waiting for the new server to answer…".to_owned()),
            StartOffer::Ready { .. } | StartOffer::Failed => None,
        };
        let stop_btn = if server_running {
            Some(
                self.secondary_button(
                    "srv-stop-btn",
                    "Stop Server",
                    ButtonStyle::Danger,
                    local && idle,
                    theme,
                    cx,
                    cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::Stop, w, cx)),
                )
                .into_any_element(),
            )
        } else if start_shown {
            Some(
                self.secondary_button(
                    "srv-start",
                    "Start Server",
                    ButtonStyle::Primary,
                    idle && start_ready,
                    theme,
                    cx,
                    cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::Start, w, cx)),
                )
                .into_any_element(),
            )
        } else {
            None
        };

        let status_action = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(self.primary_button(
                "Rex Server",
                "srv-details-btn",
                if self.show_server_details { "Hide Details" } else { "Details" },
                ButtonStyle::Neutral,
                true,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| sw.toggle_server_details(cx)),
            ))
            .children(stop_btn);

        let status_subtitle = match &self.server_state.load {
            ServerLiveLoad::Ready(info) => format_server_uptime(&info.status.started_at, SystemTime::now()),
            load => load.label().to_owned(),
        };

        let mut server_rows = vec![
            self.control_cell(
                "Rex Server",
                theme,
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(kit::symbol_tile(0xe05d44, Glyph::Server, TileSize::Large, &self.icons(theme)))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(color(theme.text))
                                            .child("Rex Server"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(color(if server_running { theme.ok } else { theme.muted }))
                                            .child(status_subtitle),
                                    ),
                            ),
                    )
                    .child(status_action),
            )
            .into_any_element(),
        ];

        if let ServerLiveLoad::Unavailable { message, .. } = &self.server_state.load {
            server_rows.push(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .bg(kit::well_bg(theme))
                    .text_size(px(11.5))
                    .text_color(color(theme.muted))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(message.clone())
                    .children(start_note.filter(|_| start_shown).map(|note| format!("Start Server · {note}")))
                    .into_any_element(),
            );
        }

        if let Some(err) = &self.server_state.last_error
            && !matches!(&self.server_state.load, ServerLiveLoad::Unavailable { message, .. } if message == err)
        {
            server_rows.push(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .bg(alpha(theme.danger, 0.1))
                    .text_size(px(11.5))
                    .text_color(color(theme.danger))
                    .child(err.clone())
                    .into_any_element(),
            );
        }

        let server_version = live.and_then(ServerLiveInfo::running_version).unwrap_or("Unknown");
        if self.show_server_details {
            let api_revision = live.and_then(|i| i.negotiated_revision).map_or_else(
                || "Unknown".to_owned(),
                |rev| format!("r{rev} (rex-gui speaks {})", crate::diagnostics::offered_api_range()),
            );
            let mut details = div()
                .px(px(14.0))
                .py(px(8.0))
                .bg(kit::well_bg(theme))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(detail_kv("Server Version", server_version, theme))
                .child(detail_kv("API Revision", &api_revision, theme))
                .child(detail_address_row("Endpoint", display_address(&srv.local_endpoint), None, theme));
            if let Some(info) = live {
                details = details
                    .child(detail_kv("PID", &info.status.pid.to_string(), theme))
                    .child(detail_kv("Sessions", &info.status.session_count.to_string(), theme))
                    .child(detail_kv("Config Generation", &info.status.config_generation.to_string(), theme));
                if let Some(w) = &info.whoami {
                    let who = match &w.account {
                        Some(acc) => format!("{} ({}, {})", acc, w.principal_kind, w.transport),
                        None => format!("{} ({})", w.display, w.transport),
                    };
                    details = details.child(detail_kv("Identity", &who, theme));
                }
            }
            details = details.child(render_listener_group(&self.server_state.load, theme, cx));
            let id = "srv-binary-diagnostics";
            let binary_link = self
                .detail_focus(self.control_focus(id, cx))
                .track(div().id(id))
                .role(Role::Link)
                .aria_label("Open Binary Diagnostics")
                .self_start()
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(color(theme.accent))
                .hover(|s| s.underline())
                .focus_visible(|s| s.underline())
                .on_click(cx.listener(|sw, _, _, cx| {
                    if let Err(error) =
                        crate::diagnostics_window::open_binary(&sw.server.local_endpoint, sw.theme.clone(), cx)
                    {
                        sw.toast(crate::window_open::report_failure("Binary Diagnostics", &error), cx);
                    }
                }))
                .child("Open Binary Diagnostics");
            server_rows.push(details.child(binary_link).into_any_element());
        }

        let compatibility = self.server_state.load.compatibility();
        let indicator = match compatibility {
            ServerCompatibility::Full => theme.ok,
            ServerCompatibility::Limited(_) => theme.ansi[3],
            ServerCompatibility::Unqualified(_) => theme.danger,
            ServerCompatibility::Unknown => theme.muted,
        };
        let compatibility_row = div()
            .px(px(14.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().size(px(8.0)).flex_shrink_0().rounded_full().bg(color(indicator)))
            .child(div().text_size(px(12.0)).text_color(color(theme.text)).child(compatibility.label()));

        match &self.server_state.load {
            ServerLiveLoad::Unavailable { message, .. } => self.search_summary("Running", message),
            _ => self.search_summary("Running", server_version),
        }
        let mut version_rows = vec![
            self.row("Running", None, div().text_color(color(theme.muted)).child(server_version.to_owned()), theme)
                .into_any_element(),
            compatibility_row.into_any_element(),
        ];
        if let Some((path, label)) = live.and_then(ServerLiveInfo::installed_row) {
            version_rows.push(
                self.row(
                    "Installed",
                    Some(&path.to_string_lossy()),
                    div().text_color(color(theme.muted)).child(label.to_owned()),
                    theme,
                )
                .into_any_element(),
            );
        }

        let mut col = div()
            .flex()
            .flex_col()
            .child(kit::section_heading_with_action(
                "Rex Server",
                busy.filter(|&action| action != CHECKING_SERVER_STATUS),
                refresh_btn,
                false,
                theme,
            ))
            .child(kit::card(theme, server_rows))
            .child(kit::section_heading("Server Version", true, theme))
            .child(kit::card(theme, version_rows));

        let addr = srv.remote_address.as_deref();
        let copy_button = addr.map(|addr| {
            let addr = addr.to_owned();
            self.secondary_button(
                "srv-copy-addr",
                "Copy",
                ButtonStyle::Neutral,
                true,
                theme,
                cx,
                cx.listener(move |sw, _, _, cx| {
                    write_explicit_clipboard(addr.clone(), cx);
                    sw.toast("Copied address", cx);
                }),
            )
        });
        let pair_button = self.primary_button(
            "Remote Address",
            "srv-pair",
            "Pair",
            ButtonStyle::Primary,
            true,
            theme,
            cx,
            cx.listener(|sw, _, window, cx| sw.request_pair(PairRequest::CurrentServer, window, cx)),
        );
        let pairing_row = self.row_with_search_mark(
            "Remote Address",
            if addr.is_some() { "Remote Address" } else { "Pair Device" },
            addr,
            div().flex().items_center().gap(px(6.0)).children(copy_button).child(pair_button),
            theme,
        );
        let pairing_note = if !local && server_start::ssh::target(&srv.local_endpoint).is_some() {
            "Connected to an SSH host. Apart from Start Server, server and Tailscale controls require a local socket."
        } else if !local {
            "Connected to a remote host. Server and Tailscale controls require a local socket."
        } else if !server_running {
            "Pairing is unavailable until this app connects to the server."
        } else {
            match &srv.pairing {
                Ok(_) => "Pair shows a code that Rex on another device on your tailnet can scan.",
                Err(why) => why,
            }
        };
        col = col
            .child(div().h(px(12.0)))
            .child(kit::card(theme, vec![pairing_row.into_any_element()]))
            .child(kit::footnote(pairing_note, theme));

        // Tailscale section
        let ts = live.and_then(|i| i.status.tailscale.as_ref());
        let ts_ready = ts.filter(|t| t.state == TailscaleState::Running);
        let ts_controls_active = local && idle;
        let ts_account_sub = match ts {
            Some(t) => match t.state {
                TailscaleState::Running => match (t.account_login.as_deref(), t.tailnet_name.as_deref()) {
                    (Some(login), Some(net)) => format!("Signed in as {login} ({net})"),
                    (Some(login), None) => format!("Signed in as {login}"),
                    (None, _) => "Connected to your tailnet".to_owned(),
                },
                TailscaleState::NeedsLogin => "Sign in with Tailscale to connect".to_owned(),
                TailscaleState::NeedsMachineApproval => "Waiting for tailnet admin machine approval".to_owned(),
                TailscaleState::Starting => "Connecting to Tailscale…".to_owned(),
                TailscaleState::Disabled => "Built-in Tailscale is off".to_owned(),
            },
            None if server_running => "Built-in Tailscale is unavailable on this server".to_owned(),
            None => "Connect to the server to inspect Tailscale".to_owned(),
        };

        let disabled_reason = if !local {
            "Tailscale controls require a local connection."
        } else {
            "Wait for the current server operation to finish."
        };
        if !ts_controls_active {
            let summary = format!("{ts_account_sub}. {disabled_reason}");
            for mark in ["Tailscale", "Signed in to Tailscale"] {
                self.search_summary(mark, &summary);
            }
        }
        let mut ts_header_actions = div().flex().items_center().gap(px(6.0));
        if let Some(t) = ts {
            if matches!(
                t.state,
                TailscaleState::Starting | TailscaleState::NeedsMachineApproval | TailscaleState::Running
            ) {
                ts_header_actions = ts_header_actions.child(ts_state_pill(t.state, theme));
            }
            if local && t.state == TailscaleState::NeedsLogin {
                if let Some(url) = &t.auth_url {
                    let open_url = url.clone();
                    let copy_url = url.clone();
                    ts_header_actions = ts_header_actions
                        .child(self.primary_button(
                            "Tailscale",
                            "srv-ts-open-auth",
                            "Open Sign-In",
                            ButtonStyle::Primary,
                            idle,
                            theme,
                            cx,
                            cx.listener(move |sw, _, _, cx| {
                                if crate::links::open(&open_url, cx) {
                                    sw.toast("Opened Tailscale sign-in link", cx);
                                } else {
                                    sw.toast("Could not open sign-in URL", cx);
                                }
                            }),
                        ))
                        .child(self.secondary_button(
                            "srv-ts-copy-auth",
                            "Copy Link",
                            ButtonStyle::Neutral,
                            idle,
                            theme,
                            cx,
                            cx.listener(move |sw, _, _, cx| {
                                write_explicit_clipboard(copy_url.clone(), cx);
                                sw.toast("Copied sign-in link", cx);
                            }),
                        ));
                } else {
                    ts_header_actions = ts_header_actions.child(self.primary_button(
                        "Tailscale",
                        "srv-ts-login",
                        "Sign In",
                        ButtonStyle::Primary,
                        idle,
                        theme,
                        cx,
                        cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::TailscaleLogin, w, cx)),
                    ));
                }
            }
            let (id, label, style, action) = match t.state {
                TailscaleState::Disabled => {
                    ("srv-ts-enable", "Enable Tailscale", ButtonStyle::Primary, ServerAction::TailscaleEnable)
                }
                TailscaleState::Running => {
                    ("srv-ts-logout", "Sign Out", ButtonStyle::Danger, ServerAction::TailscaleLogout)
                }
                _ => ("srv-ts-disable", "Turn Off", ButtonStyle::Neutral, ServerAction::TailscaleDisable),
            };
            let status_control = kit::button(
                id,
                label,
                style,
                ts_controls_active,
                theme,
                cx.listener(move |sw, _, w, cx| sw.open_server_confirm(action, w, cx)),
            );
            let mark = if t.state == TailscaleState::Running && t.account_login.is_some() {
                "Signed in to Tailscale"
            } else {
                "Tailscale"
            };
            let status_control = if t.state == TailscaleState::NeedsLogin && local {
                self.secondary_control(status_control, cx)
            } else {
                self.primary_control(mark, status_control, cx)
            };
            ts_header_actions = ts_header_actions.child(status_control);
            if t.state == TailscaleState::NeedsMachineApproval {
                ts_header_actions = ts_header_actions.child(self.secondary_button(
                    "srv-ts-logout",
                    "Sign Out",
                    ButtonStyle::Danger,
                    ts_controls_active,
                    theme,
                    cx,
                    cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::TailscaleLogout, w, cx)),
                ));
            }
        }

        let mut ts_rows = vec![
            self.row(
                if ts_ready.is_some_and(|t| t.account_login.is_some()) {
                    "Signed in to Tailscale"
                } else {
                    "Tailscale"
                },
                Some(&ts_account_sub),
                ts_header_actions,
                theme,
            )
            .into_any_element(),
        ];

        if let Some(t) = ts_ready {
            let limit = t.limit_access();
            let limit_sub = match t.account_login.as_deref() {
                Some(u) => format!("Rex verifies callers are signed in as {u}."),
                None => "Restrict access to the signing Tailscale account.".to_owned(),
            };
            let dns = t.dns_name.as_deref().unwrap_or("Not assigned").to_owned();
            let https = match t.https.as_ref() {
                Some(h) if h.state == TailscaleHttpsState::Available => h.url.as_deref().unwrap_or("Available"),
                Some(_) => "Pending…",
                None => "Off",
            }
            .to_owned();
            let tags = if t.tags.is_empty() { "None".to_owned() } else { t.tags.join(", ") };
            self.search_summary("DNS Name", &dns);
            self.search_summary("HTTPS", &https);
            self.search_summary("Tags", &tags);
            let device_name = t.short_hostname().unwrap_or("rex (default)");
            if !ts_controls_active {
                self.search_summary("Serve over Tailscale", &format!("On. {disabled_reason}"));
                let limit_state = if limit { "On" } else { "Off" };
                self.search_summary(
                    "Limit access to your Tailscale account",
                    &format!("{limit_state}. {disabled_reason}"),
                );
                self.search_summary("Device Name", &format!("{device_name}. {disabled_reason}"));
            }
            let value = |text: String| div().text_color(color(theme.muted)).child(text);

            ts_rows.extend([
                self.row(
                    "Serve over Tailscale",
                    Some("Expose this local Rex server over your tailnet."),
                    div().when(!ts_controls_active, |d| d.opacity(0.45)).child(self.primary_control(
                        "Serve over Tailscale",
                        kit::toggle_switch_when(
                            "srv-ts-serve",
                            "Serve over Tailscale",
                            true,
                            ts_controls_active,
                            theme,
                            cx.listener(move |sw, _, w, cx| {
                                if ts_controls_active {
                                    sw.open_server_confirm(ServerAction::TailscaleDisable, w, cx);
                                }
                            }),
                        ),
                        cx,
                    )),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Limit access to your Tailscale account",
                    Some(&limit_sub),
                    div().when(!ts_controls_active, |d| d.opacity(0.45)).child(self.primary_control(
                        "Limit access to your Tailscale account",
                        kit::toggle_switch_when(
                            "srv-ts-limit-access",
                            "Limit access to your Tailscale account",
                            limit,
                            ts_controls_active,
                            theme,
                            cx.listener(move |sw, _, w, cx| {
                                if ts_controls_active {
                                    sw.open_server_confirm(
                                        ServerAction::TailscaleSetLimitAccess { limit_to_account: !limit },
                                        w,
                                        cx,
                                    );
                                }
                            }),
                        ),
                        cx,
                    )),
                    theme,
                )
                .into_any_element(),
                self.row("DNS Name", None, value(dns), theme).into_any_element(),
                self.row("HTTPS", None, value(https), theme).into_any_element(),
                self.row("Tags", None, value(tags), theme).into_any_element(),
                self.row(
                    "Device Name",
                    Some("MagicDNS hostname on your tailnet."),
                    div().flex().items_center().gap(px(8.0)).child(value(device_name.to_owned())).child(
                        self.primary_button(
                            "Device Name",
                            "srv-ts-rename",
                            "Rename",
                            ButtonStyle::Neutral,
                            ts_controls_active,
                            theme,
                            cx,
                            cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::TailscaleRename, w, cx)),
                        ),
                    ),
                    theme,
                )
                .into_any_element(),
            ]);
        }

        col = col.child(kit::section_heading("Tailscale", true, theme)).child(kit::card(theme, ts_rows)).children(
            ts.and_then(tailscale_error_footnote).map(|note| {
                let footnote = kit::footnote(&note.text, theme);
                if note.danger { footnote.text_color(color(theme.danger)) } else { footnote }
            }),
        );

        col.into_any_element()
    }

    pub fn render_server_confirm_modal(
        &self,
        action: ServerAction,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let endpoint = &self.server.local_endpoint;
        let (title, confirm_label, is_danger, mut message) = server_confirm_copy(action, endpoint);
        let start_plan = match &self.server_state.start {
            StartOffer::Ready { plan, .. } if action == ServerAction::Start => Some(plan),
            _ => None,
        };
        if let Some(Plan::Ssh(checked)) = start_plan {
            message = ssh_start_message(&checked.host, &checked.socket);
        }

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().text_size(px(12.5)).text_color(color(theme.text)).child(message));

        match action {
            ServerAction::Start => {
                if let Some(plan) = start_plan {
                    body = body.child(div().text_size(px(11.5)).text_color(color(theme.muted)).child(format!(
                        "Rex {} · {}",
                        plan.build(),
                        plan.launcher_path()
                    )));
                }
            }
            ServerAction::Stop => {
                let count = self.server_state.ready_info().map(|info| info.status.session_count);
                body = body.child(
                    div().text_size(px(11.5)).text_color(color(theme.muted)).child(stop_server_target(endpoint, count)),
                );
            }
            ServerAction::TailscaleEnable => {
                body = body
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(color(theme.muted))
                                    .child("Device name (optional)"),
                            )
                            .child(text_field_box(
                                "srv-modal-ts-host",
                                "Device name (optional)",
                                420.0,
                                &self.ts_hostname_input,
                                theme,
                            )),
                    )
                    .child(self.row(
                        "Limit access to your Tailscale account",
                        Some("Only your signing Tailscale account may connect."),
                        self.toggle_switch(
                            "srv-modal-ts-limit",
                            "Limit access to your Tailscale account",
                            self.ts_enable_limit_access,
                            theme,
                            cx,
                            cx.listener(|sw, _, _, cx| {
                                sw.ts_enable_limit_access = !sw.ts_enable_limit_access;
                                cx.notify();
                            }),
                        ),
                        theme,
                    ));
            }
            ServerAction::TailscaleRename => {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div().text_size(px(12.0)).text_color(color(theme.muted)).child("New Tailscale device name"),
                        )
                        .child(text_field_box(
                            "srv-modal-ts-host",
                            "New Tailscale device name",
                            420.0,
                            &self.ts_hostname_input,
                            theme,
                        )),
                );
            }
            _ => {}
        }

        if let Some(err) = &self.server_modal_error {
            body = body.child(div().text_size(px(11.5)).text_color(color(theme.danger)).child(err.clone()));
        }

        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "srv-confirm-cancel",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(kit::dialog_button(
                "srv-confirm-ok",
                confirm_label,
                if is_danger { ButtonStyle::Danger } else { ButtonStyle::Primary },
                true,
                theme,
                cx.listener(move |sw, _, _, cx| sw.commit_server_action(action, cx)),
            ))
            .into_any_element();

        Some(
            kit::modal_sheet(
                "modal-server-confirm",
                decorations,
                if is_danger { 0xe8705f } else { 0xe05d44 },
                Glyph::Server,
                title,
                // Stop and Start name the socket in their message.
                if matches!(action, ServerAction::Stop | ServerAction::Start) { "" } else { endpoint },
                &self.modal_focus,
                body.into_any_element(),
                footer,
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )
            .into_any_element(),
        )
    }
}

impl SettingsWindow {
    /// The code another device scans: the server's tailnet address and
    /// nothing else, as `rex server tailscale pair` shows it.
    pub fn render_pair_modal(&self, theme: &Theme, decorations: Decorations, cx: &mut Context<Self>) -> AnyElement {
        let note =
            |text: &'static str| div().text_center().text_size(px(12.0)).text_color(color(theme.muted)).child(text);
        let mut body = div().flex().flex_col().items_center().gap(px(10.0));
        let mut footer = div().flex().items_center().gap(px(8.0));
        let mut subtitle = "Tap “Pair via QR Code” in Rex on your other device.";
        let ts_state = self.server_state.ready_info().and_then(|info| info.status.tailscale.as_ref()).map(|t| t.state);
        match self.server.pairing.as_deref() {
            _ if !server::is_local(&self.server.local_endpoint) => body = body.child(note(super::model::NOT_HERE)),
            _ if self.server_state.busy.is_some_and(|busy| busy != CHECKING_SERVER_STATUS) => {
                body = body.child(note("Waiting for the server action to finish…"));
            }
            _ if self.server_state.busy == Some(CHECKING_SERVER_STATUS)
                || matches!(self.server_state.load, ServerLiveLoad::Loading) =>
            {
                body = body.child(note("Checking server status…"));
            }
            _ if matches!(self.server_state.load, ServerLiveLoad::Unchecked) => {
                body = body.child(note("Close Pair Device and select Refresh to check server status."));
            }
            _ if matches!(
                self.server_state.load,
                ServerLiveLoad::Unavailable { reason: ServerCheckFailure::NoListener, .. }
            ) =>
            {
                body = body.child(note("No listener answered at the server socket."));
            }
            _ if matches!(self.server_state.load, ServerLiveLoad::Unavailable { .. }) => {
                body = body.child(note("Pairing is unavailable until this app connects to the server."));
            }
            Err(_) if ts_state == Some(TailscaleState::NeedsLogin) => {
                body = body
                    .child(svg().path(glyphs::path(Glyph::Globe, Grid::Px20)).size(px(20.0)).text_color(color(theme.muted)))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme.text))
                            .child("Sign In to Tailscale"),
                    )
                    .child(note(
                        "Rex Server has its own Tailscale connection, separate from the Tailscale app. Sign in to pair your other devices.",
                    ))
                    .child(kit::dialog_button(
                        "pair-sign-in",
                        "Sign In",
                        ButtonStyle::Primary,
                        true,
                        theme,
                        cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::TailscaleLogin, w, cx)),
                    ));
            }
            Err(why) => body = body.child(note(why)),
            Ok(url) => {
                subtitle = url;
                if let Some(m) = crate::qr::matrix(url) {
                    body = body.child(crate::qr::view(m, 6.0, color(0x000000), color(0xffffff)));
                }
                body = body
                    .child(note("Scan this with Rex on your other device. It has to be on the same tailnet."))
                    .child(note("The code holds this server's address, not a password or key."));
                let copy = url.to_owned();
                footer = footer.child(kit::dialog_button(
                    "pair-copy",
                    "Copy Address",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(move |sw, _, _, cx| {
                        write_explicit_clipboard(copy.clone(), cx);
                        sw.toast("Copied address", cx);
                    }),
                ));
            }
        }
        footer = footer.child(kit::dialog_button(
            "pair-done",
            "Done",
            ButtonStyle::Primary,
            true,
            theme,
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        ));
        kit::modal_sheet(
            "modal-pair",
            decorations,
            0x3b82f6,
            Glyph::Laptop,
            "Pair Device",
            subtitle,
            &self.modal_focus,
            body.into_any_element(),
            footer.into_any_element(),
            theme,
            &self.icons(theme),
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod listener_render_tests {
    use super::*;
    use crate::workspace::tests::with_test_workspace_then;
    use rex_core::session::ServerStatus;

    fn live(address: &str) -> ServerLiveLoad {
        ServerLiveLoad::Ready(Box::new(ServerLiveInfo {
            status: ServerStatus::parse(
                &json!({"listeners": [{"endpoint": "http://127.0.0.1:0", "addresses": [address]}]}),
            ),
            version: None,
            negotiated_revision: Some(25),
            whoami: None,
            installed: None,
        }))
    }

    #[::core::prelude::v1::test]
    fn only_the_checked_build_started_after_the_launch_is_ours() {
        let launched = server_start::ssh::Launched::at(1796900000);
        let info = |version: &str, started_at: &str| ServerLiveInfo {
            status: ServerStatus::parse(&json!({"started_at": started_at})),
            version: Some(rex_core::session::ServerVersion::parse(&json!({"rex_version": version}))),
            negotiated_revision: Some(31),
            whoami: None,
            installed: None,
        };
        let after = "2026-12-10T10:53:21Z";
        assert_eq!(answered_after_launch(&info("1.0.1", after), "1.0.1", &launched), Answered::Ours);
        assert_eq!(answered_after_launch(&info("1.0.1", "2026-12-10T10:53:20Z"), "1.0.1", &launched), Answered::Ours);
        for (version, started_at) in
            [("1.0.2-snapshot.3099", after), ("", after), ("1.0.1", "2026-12-10T10:53:19Z"), ("1.0.1", "")]
        {
            assert_eq!(
                answered_after_launch(&info(version, started_at), "1.0.1", &launched),
                Answered::Other,
                "{version} {started_at}"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn running_requires_identity_and_session_count_on_the_status_reply() {
        for reply in [
            json!(null),
            json!([]),
            json!({}),
            json!({"pid": "42", "instance_id": "fixture", "session_count": 0}),
            json!({"pid": 42, "instance_id": " ", "session_count": 0}),
            json!({"pid": 42, "instance_id": "fixture"}),
        ] {
            let err = checked_status(&reply).unwrap_err();
            assert_eq!(ServerLiveLoad::from_error(&err).label(), "Status unknown");
        }
        assert!(checked_status(&json!({"pid": 42, "instance_id": "fixture", "session_count": 0})).is_ok());
    }

    #[::core::prelude::v1::test]
    fn tailscale_starting_error_is_a_muted_notice_and_other_states_are_failures() {
        let status = |value: serde_json::Value| TailscaleStatus::parse(&value);
        assert_eq!(
            tailscale_error_footnote(&status(json!({"state": "starting", "error": "fixture notice"}))),
            Some(TailscaleErrorFootnote { text: "fixture notice".into(), danger: false })
        );
        assert_eq!(
            tailscale_error_footnote(&status(json!({"state": "disabled", "error": "fixture error detail"}))),
            Some(TailscaleErrorFootnote { text: "Tailscale error: fixture error detail".into(), danger: true })
        );
        assert_eq!(
            tailscale_error_footnote(&status(json!({"state": "needs_login", "error": "fixture error detail"}))),
            Some(TailscaleErrorFootnote { text: "Tailscale error: fixture error detail".into(), danger: true })
        );
        assert_eq!(tailscale_error_footnote(&status(json!({"state": "starting"}))), None);
    }

    #[::core::prelude::v1::test]
    fn pair_device_address_depends_on_tailnet_and_certificate_not_local_pairing() {
        for (tailscale, expected) in [
            (json!({"state": "disabled"}), Err("Turn on Tailscale to pair another device.")),
            (
                json!({"state": "running", "https": {"state": "pending"}}),
                Err("Waiting for the tailnet HTTPS certificate."),
            ),
            (
                json!({"state": "running", "https": {"state": "available", "url": "https://fixture.tail.test"}}),
                Ok("https://fixture.tail.test"),
            ),
        ] {
            let status = checked_status(&json!({
                "pid": 42, "instance_id": "fixture", "session_count": 0, "tailscale": tailscale,
                "pairing": {"state": "on", "request": {"code": "123456"}, "devices": [{"id": "fixture-device"}]}
            }))
            .unwrap();
            let mut local = ServerSnapshot::detect(Some("/fixture/server.sock"));
            sync_tailscale_snapshot(&mut local, status.tailscale.as_ref());
            assert_eq!(local.pairing.as_deref().map_err(|why| *why), expected);
            let mut remote = ServerSnapshot::detect(Some("https://fixture.test"));
            sync_tailscale_snapshot(&mut remote, status.tailscale.as_ref());
            assert_eq!(remote.pairing, Err(super::super::model::NOT_HERE));
        }
    }

    #[::core::prelude::v1::test]
    fn details_render_and_toggle_never_connect_and_switch_discards_old_rows() {
        with_test_workspace_then(
            module_path!(),
            "details_render_and_toggle_never_connect_and_switch_discards_old_rows",
            true,
            |ws, cx| {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.set_nonblocking(true).unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                ws.update(cx, |ws, window, cx| ws.open_settings(Some(Section::General), window, cx)).unwrap();
                move |cx| {
                    let settings = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>()).unwrap();
                    settings
                        .update(cx, |sw, _, cx| {
                            sw.server.local_endpoint = endpoint.clone();
                            sw.server_state.load = live("127.0.0.1:1111");
                            let theme = sw.theme.clone();
                            let before = sw.server_state.op_seq;
                            let _ = sw.render_server_page(&theme, cx);
                            sw.toggle_server_details(cx);
                            let _ = sw.render_server_page(&theme, cx);
                            assert!(sw.show_server_details);
                            assert_eq!(sw.server_state.op_seq, before);
                            let rows = reported_listeners(&sw.server_state.load).unwrap();
                            assert_eq!(ListenerRow::from_listener(&rows[0]).bound, "127.0.0.1:1111");

                            let report = sw.report.clone();
                            sw.set_server_context("unix:///fixture/new.sock", report, cx);
                            let shown = sw.report.server.clone();
                            let version = rex_core::session::ServerVersion {
                                rex_version: "fixture".into(),
                                ..Default::default()
                            };
                            sw.set_server_version(&endpoint, version.clone(), cx);
                            assert_eq!(sw.report.server, shown, "another endpoint cannot update the Developer report");
                            sw.set_server_version("/fixture/new.sock", version.clone(), cx);
                            assert_eq!(sw.report.server, Some(version), "the displayed endpoint can update its report");
                            let _ = sw.render_server_page(&theme, cx);
                            assert_eq!(sw.server_state.load, ServerLiveLoad::Unchecked);
                            sw.finish_server_check(
                                &endpoint,
                                sw.server_state.op_seq,
                                0,
                                0,
                                Err(anyhow::anyhow!("old host")),
                                cx,
                            );
                            assert_eq!(sw.server_state.load, ServerLiveLoad::Unchecked);
                            let endpoint = sw.server.local_endpoint.clone();
                            sw.server_state.load = live("127.0.0.1:2222");
                            sw.finish_server_check(&endpoint, before, 0, 0, Err(anyhow::anyhow!("older check")), cx);
                            let _ = sw.render_server_page(&theme, cx);
                            let [listener] = reported_listeners(&sw.server_state.load).unwrap() else {
                                panic!("expected only the new server's listener");
                            };
                            assert_eq!(ListenerRow::from_listener(listener).bound, "127.0.0.1:2222");

                            sw.server.local_endpoint = endpoint.clone();
                            sw.server_state.load = ServerLiveLoad::Unchecked;
                            sw.nav.push(Page::Section(Section::Server));
                            let before = sw.server_state.op_seq;
                            sw.server_connection_restored(&endpoint, cx);
                            assert_eq!(sw.server_state.op_seq, before);
                            assert_eq!(sw.server_state.load, ServerLiveLoad::Unchecked);
                        })
                        .unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
                }
            },
        );
    }
}

#[cfg(test)]
mod start_tests {
    use std::os::unix::fs::PermissionsExt;

    use gpui_kit::{TestApp, TestAppWindow, WindowOptions};

    use super::*;
    use crate::{
        server_start::Unavailable, settings::Settings, workspace::tests::with_test_clipboard_workspace_configured,
    };

    const FAKE_REX: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case "$*" in
  *"version --json"*) exec cat "$dir/version.json" ;;
  *"server start"*) echo "$*" >> "$dir/launches.log"; exit 0 ;;
esac
exit 64
"#;

    fn open(app: &mut TestApp, socket: &str) -> TestAppWindow<SettingsWindow> {
        app.open_window_with_options(WindowOptions::default(), |window, cx| {
            SettingsWindow::new(
                Page::Section(Section::Server),
                false,
                Settings::default(),
                Some(socket.to_owned()),
                socket.to_owned(),
                Default::default(),
                crate::diagnostics::local(socket, false, false),
                None,
                window,
                cx,
            )
        })
    }

    fn wait_for(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>, done: impl Fn(&SettingsWindow) -> bool) {
        for _ in 0..200 {
            app.run_until_parked();
            if window.read(|sw, _| done(sw)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("timed out: {:?}", window.read(|sw, _| sw.server_state.start.clone()));
    }

    /// This Computer's socket lives in the test's own folder, and a fake `rex`
    /// that reports 1.0.1 comes first on `PATH`. The real socket is never used.
    fn with_fake_rex(child: &mut std::process::Command, home: &std::path::Path) {
        let run = home.join("run");
        let fake = home.join("fake");
        std::fs::create_dir_all(&fake).unwrap();
        std::fs::create_dir(&run).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(fake.join("rex"), FAKE_REX).unwrap();
        std::fs::set_permissions(fake.join("rex"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(fake.join("version.json"), r#"{"rex_version": "1.0.1", "api_revision": 31}"#).unwrap();
        let path = std::env::join_paths(
            std::iter::once(fake).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
        )
        .unwrap();
        child.env("REX_RUNTIME_DIR", &run).env("PATH", path).env_remove("FLATPAK_ID");
    }

    #[::core::prelude::v1::test]
    fn a_start_that_finishes_during_a_status_check_makes_its_offer_stale() {
        with_test_clipboard_workspace_configured(
            module_path!(),
            "a_start_that_finishes_during_a_status_check_makes_its_offer_stale",
            with_fake_rex,
            |_, app| {
                let socket = server::local_socket();
                let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap();
                let mut window = open(app, &socket);
                window.update(|sw, _, cx| {
                    sw.refresh_server_status(cx);
                    assert_eq!(sw.server_state.busy, Some(CHECKING_SERVER_STATUS));
                    // A start in another window finishes while this check runs.
                    drop(server_start::Flight::begin(server_start::Flight::finished()).unwrap());
                });
                wait_for(app, &mut window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
                window.update(|sw, window, cx| {
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    assert_eq!(sw.modal, None);
                    assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::Stale));
                    sw.refresh_server_status(cx);
                });
                wait_for(app, &mut window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
                window.update(|sw, window, cx| {
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    assert_eq!(
                        sw.modal,
                        Some(Modal::ConfirmServer(ServerAction::Start)),
                        "a check after it is current"
                    );
                });
                assert!(!home.join("fake/launches.log").exists());
            },
        );
    }

    #[::core::prelude::v1::test]
    fn one_confirmed_start_runs_one_launcher_and_an_unanswered_start_offers_only_refresh() {
        with_test_clipboard_workspace_configured(
            module_path!(),
            "one_confirmed_start_runs_one_launcher_and_an_unanswered_start_offers_only_refresh",
            with_fake_rex,
            |_, app| {
                let socket = server::local_socket();
                let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap();
                assert_eq!(socket, home.join("run/server.sock").to_str().unwrap());
                let log = home.join("fake/launches.log");
                let mut window = open(app, &socket);
                let mut other = open(app, &socket);
                for window in [&mut window, &mut other] {
                    window.update(|sw, _, cx| sw.refresh_server_status(cx));
                    wait_for(app, window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
                }

                window.update(|sw, window, cx| {
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    assert_eq!(sw.modal, Some(Modal::ConfirmServer(ServerAction::Start)));
                    sw.commit_server_action(ServerAction::Start, cx);
                    assert_eq!(sw.server_state.start, StartOffer::Launching);
                    // A second confirmation, a repeated button action and a Refresh during the flight do nothing.
                    sw.commit_server_action(ServerAction::Start, cx);
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    assert_eq!(sw.modal, None);
                    sw.refresh_server_status(cx);
                    assert_eq!(sw.server_state.busy, Some(STARTING_SERVER));
                });
                // Another window can't start while this one is in flight.
                other.update(|sw, window, cx| {
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    assert_eq!(sw.modal, None);
                });
                wait_for(app, &mut window, |sw| sw.server_state.start == StartOffer::Confirming);
                wait_for(app, &mut window, |sw| sw.server_state.start == StartOffer::Failed);
                window.read(|sw, _| {
                    assert_eq!(sw.server_state.busy, None, "Refresh is available");
                    assert_eq!(sw.server_state.last_error, Some(Failure::Unconfirmed.message()));
                });
                assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
                assert!(std::fs::symlink_metadata(&socket).is_err(), "the placeholder was removed");

                // The other window's offer predates the finished start, so it needs Refresh too.
                other.update(|sw, window, cx| {
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    assert_eq!(sw.modal, None);
                    assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::Stale));
                    sw.commit_server_action(ServerAction::Start, cx);
                    let theme = sw.theme.clone();
                    let _ = sw.render_server_page(&theme, cx);
                });
                app.run_until_parked();
                assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);

                // Start stays unavailable until Refresh finds no listener again.
                window.update(|sw, window, cx| {
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    sw.commit_server_action(ServerAction::Start, cx);
                    assert_eq!(sw.modal, None);
                    sw.refresh_server_status(cx);
                });
                wait_for(app, &mut window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
                assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1, "Refresh never starts");

                // Something appearing at the path after the check refuses at the click.
                std::fs::write(&socket, "sentinel").unwrap();
                window.update(|sw, _, cx| sw.commit_server_action(ServerAction::Start, cx));
                wait_for(app, &mut window, |sw| sw.server_state.start == StartOffer::Failed);
                window.read(|sw, _| assert_eq!(sw.server_state.last_error, Some(Failure::Occupied.message())));
                assert_eq!(std::fs::read(&socket).unwrap(), b"sentinel");
                assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
                window.update(|sw, _, cx| sw.refresh_server_status(cx));
                wait_for(app, &mut window, |sw| {
                    sw.server_state.start == StartOffer::Unavailable(Unavailable::Occupied)
                });
            },
        );
    }

    /// Stands in for ssh: answers the Start Server check with `answer` from
    /// its folder and fails like ssh for anything else, such as a forward.
    const FAKE_SSH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
for last; do :; done
case "$last" in
  *version_exit*) echo "$last" >> "$dir/checks.log"; exec cat "$dir/answer" ;;
esac
echo 'ssh: connect to host build-01.example.invalid port 22: Connection refused' >&2
exit 255
"#;

    fn ssh_answer(launcher_mode: &str) -> String {
        format!(
            "rex-start-check\nos=Linux\nuid=1001\nnow=1796900000\nruntime=/run/user/1001\n\
             runtime_dir=directory/1001/700/42/1/2\nfolder=absent\nsocket=absent\nlistener=no\n\
             launcher=/home/lab-alpha/.local/bin/rex\nlauncher_file=regular file/1001/{launcher_mode}/42/3/4\n\
             kill_user_processes=no\nversion_exit=0\nversion\n\
             {{\"rex_version\": \"1.0.1\", \"platform\": \"linux_amd64\", \"api_revision\": 31}}"
        )
    }

    #[::core::prelude::v1::test]
    fn an_ssh_host_without_a_socket_offers_start_only_after_no_server() {
        with_test_clipboard_workspace_configured(
            module_path!(),
            "an_ssh_host_without_a_socket_offers_start_only_after_no_server",
            |child, home| {
                let fake = home.join("fake");
                std::fs::create_dir_all(&fake).unwrap();
                std::fs::write(fake.join("ssh"), FAKE_SSH).unwrap();
                std::fs::set_permissions(fake.join("ssh"), std::fs::Permissions::from_mode(0o755)).unwrap();
                std::fs::write(fake.join("answer"), ssh_answer("755")).unwrap();
                child.env("REX_SSH_COMMAND", fake.join("ssh"));
            },
            |_, app| {
                let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap();
                let host = "ssh://lab-alpha@build-01.example.invalid";
                let mut window = open(app, host);
                wait_for(app, &mut window, |sw| sw.server_state.busy.is_none());
                let failure = |reason| ServerLiveLoad::Unavailable { reason, message: String::new() };
                window.update(|sw, _, cx| {
                    sw.local_server = "/var/tmp/lab-alpha/local.sock".into();
                    for reason in [ServerCheckFailure::Unverified, ServerCheckFailure::TimedOut] {
                        sw.server_state.load = failure(reason);
                        sw.offer_server_start(server_start::Flight::finished(), cx);
                        assert_eq!(sw.server_state.start, StartOffer::DEFAULT, "{reason:?}");
                    }
                    sw.server_state.load = failure(ServerCheckFailure::NoServer);
                    sw.offer_server_start(server_start::Flight::finished(), cx);
                    assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::CheckingHost));
                });
                wait_for(app, &mut window, |sw| matches!(sw.server_state.start, StartOffer::Ready { .. }));
                window.update(|sw, window, cx| {
                    let StartOffer::Ready { plan: Plan::Ssh(checked), .. } = &sw.server_state.start else {
                        panic!("{:?}", sw.server_state.start)
                    };
                    assert_eq!(checked.host, "build-01.example.invalid");
                    assert_eq!(checked.socket, "/run/user/1001/rex/server.sock");
                    assert_eq!(checked.build, "1.0.1");
                    // Start opens its confirmation even though the endpoint isn't a Unix socket.
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    assert_eq!(sw.modal, Some(Modal::ConfirmServer(ServerAction::Start)));
                    sw.modal = None;
                    let theme = sw.theme.clone();
                    let _ = sw.render_server_page(&theme, cx);
                });
                assert_eq!(std::fs::read_to_string(home.join("fake/checks.log")).unwrap().lines().count(), 1);

                // A launcher others can write to keeps the button disabled with the reason.
                std::fs::write(home.join("fake/answer"), ssh_answer("757")).unwrap();
                window.update(|sw, _, cx| sw.offer_server_start(server_start::Flight::finished(), cx));
                wait_for(app, &mut window, |sw| {
                    sw.server_state.start
                        == StartOffer::Unavailable(Unavailable::UntrustedLauncher(server_start::Untrusted::Writable))
                });

                // An address that names a socket never offers Start.
                window.update(|sw, window, cx| {
                    sw.server.local_endpoint = format!("{host}/run/user/1001/rex/server.sock");
                    sw.server_state.load = failure(ServerCheckFailure::NoServer);
                    sw.offer_server_start(server_start::Flight::finished(), cx);
                    assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::NotThisComputer));
                    sw.open_server_confirm(ServerAction::Start, window, cx);
                    assert_eq!(sw.modal, None);
                    let theme = sw.theme.clone();
                    let _ = sw.render_server_page(&theme, cx);
                });
                app.run_until_parked();
                assert_eq!(std::fs::read_to_string(home.join("fake/checks.log")).unwrap().lines().count(), 2);

                // A server that answers but isn't confirmed as the one started says so.
                window.update(|sw, _, cx| {
                    let endpoint = sw.server.local_endpoint.clone();
                    let seq = sw.server_state.op_seq;
                    let info = ServerLiveInfo {
                        status: rex_core::session::ServerStatus::parse(&json!({"started_at": "2026-12-10T10:53:19Z"})),
                        version: None,
                        negotiated_revision: Some(31),
                        whoami: None,
                        installed: None,
                    };
                    sw.finish_server_start(&endpoint, seq, Ok((info, Answered::Other)), cx);
                    assert_eq!(sw.server_state.last_error.as_deref(), Some(OTHER_SERVER));
                });
                app.run_until_parked();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn non_default_or_answering_endpoints_never_offer_start() {
        with_test_clipboard_workspace_configured(
            module_path!(),
            "non_default_or_answering_endpoints_never_offer_start",
            |child, home| {
                let run = home.join("run");
                std::fs::create_dir(&run).unwrap();
                std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
                child.env("REX_RUNTIME_DIR", &run);
            },
            |_, app| {
                let socket = server::local_socket();
                let mut window = open(app, &socket);
                let failure = |reason| ServerLiveLoad::Unavailable { reason, message: String::new() };
                window.update(|sw, _, cx| {
                    for reason in [
                        ServerCheckFailure::AccessDenied,
                        ServerCheckFailure::TimedOut,
                        ServerCheckFailure::Incompatible(Some(19)),
                        ServerCheckFailure::Unverified,
                    ] {
                        sw.server_state.load = failure(reason);
                        sw.offer_server_start(server_start::Flight::finished(), cx);
                        assert_eq!(sw.server_state.start, StartOffer::DEFAULT, "{reason:?}");
                    }
                    for endpoint in ["unix:///var/tmp/lab-alpha/custom.sock", "https://build-01.example.invalid"] {
                        sw.server.local_endpoint = endpoint.into();
                        sw.server_state.load = failure(ServerCheckFailure::NoListener);
                        sw.offer_server_start(server_start::Flight::finished(), cx);
                        assert_eq!(
                            sw.server_state.start,
                            StartOffer::Unavailable(Unavailable::NotThisComputer),
                            "{endpoint}"
                        );
                    }
                    sw.server.local_endpoint = socket.clone();
                    sw.local_server = "/var/tmp/lab-alpha/custom.sock".into();
                    sw.offer_server_start(server_start::Flight::finished(), cx);
                    assert_eq!(sw.server_state.start, StartOffer::Unavailable(Unavailable::NotThisComputer));
                    let theme = sw.theme.clone();
                    let _ = sw.render_server_page(&theme, cx);
                });
                app.run_until_parked();
            },
        );
    }
}
