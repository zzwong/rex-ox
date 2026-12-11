//! Desktop handoff for server-originated `rex open` requests, and automatic
//! forwards for web links the user activates in terminal output.

use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    pin::pin,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use futures::{
    channel::oneshot,
    future::{Either, select},
};
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, PromptLevel, PromptResponse, Render, Role, SharedString, StatefulInteractiveElement,
    Styled, WeakEntity, Window, div, opaque_grey, white,
};
use rex_core::{
    control::Control,
    open_request::{self, Deadline},
    server, tunnel,
};
use serde_json::Value;
use url::{Host, Url};

use super::{
    Link, Workspace,
    create_notice::{CreatedThing, block_create_unconfirmed},
    link_consent::DirectLink,
    remote_control,
};
use crate::{
    attachments::Attachments,
    forward::{Forward, OpenForward, OpenKey, OpenKind, OpenSlot},
    links, open_download, remote,
    settings::remote_control::HostIdentity,
};

const MAX_URL_BYTES: usize = 16 * 1024;
const TERMINAL_FORWARD_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a sign-in forward waits for the browser's callback.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(10 * 60);
const NO_FORWARD_SLOT: &str = "Stop a port forward before opening another.";
/// Schemes `rex open` acts on. A program that prints a `mailto:` link means
/// it, but a target the server asks for must be something this window can
/// show or hand to the desktop as a file.
const OPEN_SCHEMES: &[&str] = &["http", "https", "file"];

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Url(Url),
    File(String),
}

impl Target {
    fn parse(raw: &str) -> Result<Self> {
        ensure!(raw.len() <= MAX_URL_BYTES && links::openable(raw), "Unsupported URL.");
        let url = Url::parse(raw).context("Invalid URL.")?;
        ensure!(OPEN_SCHEMES.contains(&url.scheme()), "Unsupported URL.");
        if url.scheme() != "file" {
            validate_web_destination(&url)?;
            return Ok(Self::Url(url));
        }
        ensure!(url.host().is_none() && url.query().is_none() && url.fragment().is_none(), "Invalid server file URL.");
        let Ok(path) = url.to_file_path() else { bail!("Invalid server file URL.") };
        let Some(path) = path.to_str().filter(|p| !p.contains('\0')) else { bail!("Invalid server file path.") };
        Ok(Self::File(path.to_owned()))
    }
}

fn validate_web_destination(url: &Url) -> Result<()> {
    ensure!(url.username().is_empty() && url.password().is_none(), "URL credentials are not supported.");
    let target = url.host_str().unwrap_or_else(|| url.path());
    ensure!(!target.is_empty() && target.len() <= 254, "Invalid URL destination.");
    Ok(())
}

fn terminal_forward_job(endpoint: &str, raw: &str) -> Result<Option<Job>> {
    if server::is_local(endpoint) {
        return Ok(None);
    }
    let Ok(url) = Url::parse(raw) else { return Ok(None) };
    let Some((host, port)) = loopback(&url) else { return Ok(None) };
    ensure!(raw.len() <= MAX_URL_BYTES, "The URL is too long.");
    ensure!(links::openable(raw), "Invalid URL.");
    validate_web_destination(&url)?;
    let host = host.to_owned();
    Ok(Some(forward_job(url, host, port)?))
}

fn forward_job(url: Url, host: String, port: u16) -> Result<Job> {
    ensure!(port != 0, "Port 0 cannot be forwarded.");
    Ok(Job::Forward { url, host, port })
}

/// Plans the forward for a sign-in link's redirect. The browser returns to
/// the same port on this computer, so the link opens unchanged.
fn sign_in_job(url: Url, forward: &open_request::Forward) -> Result<Job> {
    let port = forward.port;
    ensure!(
        port >= tunnel::MIN_SIGN_IN_PORT,
        "Port {port} is below {} and can't be forwarded.",
        tunnel::MIN_SIGN_IN_PORT
    );
    let ip = |text: &str| text.trim_matches(['[', ']']).parse::<IpAddr>().ok();
    // Listen where the redirect's host resolves; `localhost` is IPv4 here,
    // as most programs that sign in through a browser expect.
    let bind = match forward.host.and_then(ip) {
        Some(IpAddr::V6(v6)) if v6.is_loopback() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        _ => IpAddr::V4(Ipv4Addr::LOCALHOST),
    };
    // Reach the program where `rex open` found it listening, or else where
    // the redirect points.
    let target = match forward.address.and_then(ip) {
        Some(IpAddr::V4(v4)) if v4.is_unspecified() => Ipv4Addr::LOCALHOST.to_string(),
        Some(IpAddr::V6(v6)) if v6.is_unspecified() => Ipv6Addr::LOCALHOST.to_string(),
        Some(address) => address.to_string(),
        None => forward.host.map_or_else(|| "localhost".to_owned(), |host| host.trim_matches(['[', ']']).to_owned()),
    };
    Ok(Job::SignIn { url, target, port, bind })
}

fn sign_in_reason(error: &anyhow::Error) -> String {
    match error.downcast_ref::<tunnel::PortInUse>() {
        Some(busy) => busy.to_string(),
        None => super::creation_error_toast(error),
    }
}

/// Resolves when a sign-in forward has served its callback or reached its
/// time limit. A forward stopped some other way never reports finishing.
async fn sign_in_over(finished: tokio::sync::oneshot::Receiver<()>, limit: impl Future<Output = ()>) {
    let finished = async {
        if finished.await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    select(pin!(finished), pin!(limit)).await;
}

fn loopback(url: &Url) -> Option<(&str, u16)> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = match url.host()? {
        Host::Domain(name)
            if {
                let name = name.trim_end_matches('.');
                name == "localhost" || name.ends_with(".localhost")
            } =>
        {
            "localhost"
        }
        Host::Ipv4(ip) if ip.is_loopback() => url.host_str()?,
        Host::Ipv4(ip) if ip.is_unspecified() => "127.0.0.1",
        Host::Ipv6(ip) if ip.is_loopback() || ip.is_unspecified() => "::1",
        Host::Ipv6(ip) if ip.to_ipv4_mapped().is_some_and(|v4| v4.is_unspecified()) => "::ffff:7f00:1",
        Host::Ipv6(ip) if ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()) => {
            url.host_str()?.trim_matches(['[', ']'])
        }
        _ => return None,
    };
    Some((host, url.port_or_known_default()?))
}

// GPUI's Linux prompt fits its subtitle on a single fixed-width line.
fn brief(value: &str, limit: usize) -> String {
    value.char_indices().nth(limit).map_or_else(|| value.to_owned(), |(i, _)| format!("{}…", &value[..i]))
}

fn link_detail(url: &Url, host: &str) -> String {
    format!("{}\nFrom {}", link_lines(url), brief(host, 12))
}

fn sign_in_detail(url: &Url, port: u16, host: &str) -> String {
    format!("{}\nListens on port {port}\non this computer\nFrom {}", link_lines(url), brief(host, 12))
}

fn link_lines(url: &Url) -> String {
    let destination = format!("{}://{}", url.scheme(), links::label(url.as_str()));
    // Keep the full authority, including the port, visible in the fixed-width
    // Linux prompt instead of abbreviating two different hosts the same way.
    let mut lines = String::new();
    for (i, c) in destination.chars().enumerate() {
        if i > 0 && i % 22 == 0 {
            lines.push('\n');
        }
        lines.push(c);
    }
    lines
}

fn forwarded_url(mut url: Url, host: &str, port: u16) -> Result<Url> {
    url.set_host(Some(host)).context("Invalid forward address.")?;
    url.set_port(Some(port)).map_err(|()| anyhow::anyhow!("Invalid forward port."))?;
    Ok(url)
}

struct Open {
    source: OpenSource,
    local_server: String,
    call_id: String,
}

struct OpenSource {
    ctl: Control,
    attachments: Attachments,
    epoch: u64,
    incarnation: u64,
    session: String,
    server: String,
    deadline: Deadline,
}

struct Setup {
    job: Job,
    prepared: Option<tunnel::PreparedOpen>,
    replaced: Option<String>,
}

enum SetupError {
    Stale,
    Full,
    Failed(anyhow::Error),
}

#[derive(Debug)]
enum Job {
    Url(Url),
    Reuse { url: Url, block: String },
    Forward { url: Url, host: String, port: u16 },
    SignIn { url: Url, target: String, port: u16, bind: IpAddr },
    Download { block: String, path: String },
}

impl Job {
    fn forwards(&self) -> bool {
        matches!(self, Self::Forward { .. } | Self::SignIn { .. })
    }
}

enum Ready {
    Url(Url),
    Reused(Url, String),
    Forwarded(Url, Box<Forward>),
    Download(open_download::Download),
}

/// The forward a replacement takes the slot of, found by block in the list as
/// it stands once the new forward exists. A position chosen before discovery
/// could name a different forward, and the server may have closed that block.
fn replaced_forward<'a>(mut blocks: impl Iterator<Item = &'a str>, replaced: Option<&str>) -> Option<usize> {
    let replaced = replaced?;
    blocks.position(|block| block == replaced)
}

/// The reply for a failed preparation. A tempfile error names the local
/// Downloads directory and the user running this window, so the server hears
/// only what failed; the detail stays in the local log. A taken sign-in port
/// is named, since the request chose it.
fn prepared_failure(download: bool, error: &anyhow::Error) -> remote::Refusal {
    eprintln!("rex-gui: an open request failed: {error:#}");
    if let Some(busy) = error.downcast_ref::<tunnel::PortInUse>() {
        return remote::Refusal::new(remote::Code::Refused, busy.to_string());
    }
    let message = if download { "Could not save the file." } else { "Could not open the link." };
    remote::Refusal::new(remote::Code::Internal, message)
}

enum Approval {
    Local,
    Ask(Consent),
    Grant(HostIdentity),
}

#[derive(Clone)]
struct Consent {
    question: &'static str,
    detail: String,
    yes: &'static str,
}

struct OpenPrompt {
    consent: Consent,
    focus: FocusHandle,
}

impl Consent {
    fn show(self, window: &mut Window, cx: &mut App) -> (oneshot::Receiver<usize>, WeakEntity<OpenPrompt>) {
        // The Linux fallback's receiver can't dismiss its view. Keep its
        // layout, but own the view so expiration can emit a prompt response.
        let view = cx.new(|cx| OpenPrompt { consent: self.clone(), focus: cx.focus_handle() });
        let prompt = view.downgrade();
        cx.set_prompt_builder(move |_, _, _, _, handle, window, cx| handle.with_view(view.clone(), window, cx));
        let answer = window.prompt(PromptLevel::Warning, self.question, Some(&self.detail), &["Cancel", self.yes], cx);
        cx.reset_prompt_builder();
        (answer, prompt)
    }
}

impl EventEmitter<PromptResponse> for OpenPrompt {}

impl Focusable for OpenPrompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for OpenPrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .id("open-target-dialog")
            .role(Role::Dialog)
            .aria_label(self.consent.question)
            .aria_description(self.consent.detail.clone())
            .cursor_default()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|prompt, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    cx.emit(PromptResponse(0));
                    cx.stop_propagation();
                } else {
                    crate::a11y::dialog_tab(ev, &prompt.focus, window, cx);
                }
            }))
            .w_72()
            .bg(white())
            .rounded_lg()
            .overflow_hidden()
            .p_3()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_around()
                    .child(div().overflow_hidden().child(self.consent.question)),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_around()
                    .text_sm()
                    .mb_2()
                    .child(div().child(self.consent.detail.clone())),
            )
            .children(["Cancel", self.consent.yes].into_iter().enumerate().map(|(index, label)| {
                div()
                    .flex()
                    .flex_row()
                    .justify_around()
                    .border_1()
                    .border_color(opaque_grey(0.2, 0.5))
                    .mt_1()
                    .rounded_xs()
                    .cursor_pointer()
                    .text_sm()
                    .child(label)
                    .id(index)
                    .role(Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(PromptResponse(index));
                        cx.stop_propagation();
                    }))
            }));
        div().size_full().child(div().size_full().bg(opaque_grey(0.5, 0.6)).absolute().top_0().left_0()).child(
            div()
                .size_full()
                .absolute()
                .top_0()
                .left_0()
                .flex()
                .flex_col()
                .justify_around()
                .child(div().w_full().flex().flex_row().justify_around().child(panel)),
        )
    }
}

async fn await_approval(
    answer: oneshot::Receiver<usize>,
    timer: impl Future<Output = ()> + Unpin,
    dismiss: impl FnOnce(),
) -> bool {
    match select(timer, answer).await {
        Either::Left(_) => {
            dismiss();
            false
        }
        Either::Right((answer, _)) => matches!(answer, Ok(1)),
    }
}

impl Open {
    fn permitted(&self, ws: &Workspace, grant: Option<&HostIdentity>) -> bool {
        self.source.current(ws)
            && grant.is_none_or(|grant| {
                ws.remote_control.host() == Some(grant)
                    && remote_control::fresh_permissions(Some(grant), &self.local_server, &self.source.server).is_ok()
            })
            && self.source.deadline.check().is_ok()
    }

    fn reply(&self, result: Result<(), &remote::Refusal>) -> impl Future<Output = Result<()>> + Send + use<> {
        let reply = self.source.ctl.request_on_connection(
            self.source.epoch,
            "client.reply",
            remote::reply(&self.call_id, result),
        );
        async move { reply.await.map(|_| ()) }
    }

    fn cancel(&self) -> impl Future<Output = ()> + Send + use<> {
        let refusal = remote::Refusal::new(remote::Code::Refused, "The open request was cancelled.");
        let reply = self.reply(Err(&refusal));
        async move {
            let _ = reply.await;
        }
    }
}

impl OpenSource {
    fn capture(ws: &Workspace, epoch: u64, deadline: Deadline) -> Option<Self> {
        Some(Self {
            ctl: ws.installed_control()?.clone(),
            attachments: ws.attachments.clone()?,
            epoch,
            incarnation: ws.incarnation(),
            session: ws.shown_id().to_owned(),
            server: ws.endpoint().to_owned(),
            deadline,
        })
    }

    fn current(&self, ws: &Workspace) -> bool {
        ws.current_control(self.epoch)
            && ws.incarnation() == self.incarnation
            && !ws.is_switching()
            && ws.shown_id() == self.session
            && ws.endpoint() == self.server
    }

    fn terminal_current(&self, ws: &Workspace, link: &DirectLink) -> bool {
        self.current(ws)
            && !matches!(ws.status(), Link::Paused { .. } | Link::Disconnected { .. })
            && !ws.settings.is_host_paused(&self.server)
            && ws.path_browser_connection(&self.session, &link.block).is_some()
            // Forward discovery and creation can outlive the window or its pane assignment.
            && ws.pointer_pane_current_on(link.surface, &link.block)
            && self.deadline.check().is_ok()
    }

    async fn setup(
        &self,
        job: Job,
        rt: &tokio::runtime::Handle,
        this: &WeakEntity<Workspace>,
        cx: &mut AsyncApp,
        permitted: impl Fn(&Workspace) -> bool,
    ) -> Result<Setup, SetupError> {
        let choose = |cx: &mut AsyncApp, job| {
            this.update(cx, |ws, _| permitted(ws).then(|| ws.choose_open_forward(job)))
                .ok()
                .flatten()
                .ok_or(SetupError::Stale)?
        };
        let (mut job, mut replaced) = choose(cx, job)?;
        let mut prepared = None;
        if job.forwards() {
            let (ctl, epoch) = (self.ctl.clone(), self.epoch);
            let fixed = match job {
                Job::SignIn { bind, port, .. } => Some((bind, port)),
                _ => None,
            };
            prepared = Some(
                rt.spawn(async move {
                    match fixed {
                        Some((bind, port)) => tunnel::prepare_sign_in(&ctl, epoch, bind, port).await,
                        None => tunnel::prepare_open(&ctl, epoch).await,
                    }
                })
                .await
                .map_err(|e| SetupError::Failed(e.into()))?
                .map_err(SetupError::Failed)?,
            );
            // A block can close while discovery is in flight.
            (job, replaced) = choose(cx, job)?;
        }
        Ok(Setup { job, prepared, replaced })
    }

    async fn prepare(
        &self,
        job: Job,
        prepared: Option<tunnel::PreparedOpen>,
        rt: &tokio::runtime::Handle,
        this: &WeakEntity<Workspace>,
        cx: &mut AsyncApp,
        permitted: impl FnOnce(&Workspace) -> bool,
    ) -> Result<Ready> {
        self.deadline.check()?;
        match job {
            Job::Url(url) => Ok(Ready::Url(url)),
            Job::Reuse { url, block } => Ok(Ready::Reused(url, block)),
            Job::Forward { url, host, port } => {
                let mut attach = self.attachments.begin(self.epoch).await?;
                ensure!(attach.is_showing(&self.session), "the workspace changed sessions");
                ensure!(this.update(cx, |ws, _| permitted(ws)).unwrap_or(false), "the link is no longer current");
                // Browser cookies are not scoped by port. Each forward gets
                // its own RFC 6761 loopback name, not the browser's localhost.
                let name = format!("rex-{}.localhost", rex_core::upload::new_uuid()?);
                let started = tunnel::start_on_connection(
                    &self.ctl,
                    self.epoch,
                    &self.server,
                    &self.session,
                    (&host, port),
                    prepared.context("the local forward is not ready")?,
                    self.deadline,
                );
                let f = rt.spawn(started).await??;
                let attachment = {
                    let _runtime = rt.enter();
                    attach.keep_for_forward(&self.session, f.block.clone())
                };
                drop(attach);
                match forwarded_url(url, &name, f.local.port()) {
                    Ok(url) => {
                        let open = OpenForward { host, port, kind: OpenKind::Link { name }, _attachment: attachment };
                        Ok(Ready::Forwarded(url, Box::new(Forward { tunnel: f, open: Some(open) })))
                    }
                    Err(e) => {
                        self.cleanup(f, rt, this, cx).await;
                        Err(e)
                    }
                }
            }
            Job::SignIn { url, target, port, .. } => {
                let mut attach = self.attachments.begin(self.epoch).await?;
                ensure!(attach.is_showing(&self.session), "the workspace changed sessions");
                ensure!(this.update(cx, |ws, _| permitted(ws)).unwrap_or(false), "the link is no longer current");
                let started = tunnel::start_sign_in(
                    &self.ctl,
                    self.epoch,
                    &self.server,
                    &self.session,
                    (&target, port),
                    prepared.context("the local forward is not ready")?,
                    self.deadline,
                );
                let f = rt.spawn(started).await??;
                let attachment = {
                    let _runtime = rt.enter();
                    attach.keep_for_forward(&self.session, f.block.clone())
                };
                let open = OpenForward { host: target, port, kind: OpenKind::SignIn, _attachment: attachment };
                Ok(Ready::Forwarded(url, Box::new(Forward { tunnel: f, open: Some(open) })))
            }
            Job::Download { block, path } => {
                let (ctl, epoch, server, session, deadline) =
                    (self.ctl.clone(), self.epoch, self.server.clone(), self.session.clone(), self.deadline);
                let file = rt
                    .spawn(async move {
                        open_download::download(&ctl, epoch, &server, &session, &block, &path, deadline).await
                    })
                    .await??;
                Ok(Ready::Download(file))
            }
        }
    }

    async fn cleanup(
        &self,
        tunnel: tunnel::Forward,
        rt: &tokio::runtime::Handle,
        this: &WeakEntity<Workspace>,
        cx: &mut AsyncApp,
    ) {
        let mut tunnel = Some(tunnel);
        let _ = this.update(cx, |ws, _| ws.defer_open_forward_cleanup(&self.ctl, self.epoch, &mut tunnel));
        if let Some(tunnel) = tunnel {
            let (ctl, epoch) = (self.ctl.clone(), self.epoch);
            let _ = rt.spawn(async move { tunnel.stop_on_connection(&ctl, epoch).await }).await;
        }
    }
}

/// Whether an open request may ask now: not over another prompt, nor over
/// the prompt a click on a link to an app opened, which the request would
/// otherwise answer or hide. A request that can't ask is refused.
fn may_ask(prompt_shown: bool, link_prompt_shown: bool) -> bool {
    !prompt_shown && !link_prompt_shown
}

impl Workspace {
    /// Only the already-accepted click authorizes this handoff. A remote
    /// loopback target never reaches the ordinary opener, even on failure.
    pub(super) fn try_open_terminal_forward(&mut self, link: DirectLink, cx: &mut Context<Self>) -> Option<DirectLink> {
        let job = match terminal_forward_job(self.endpoint(), &link.url) {
            Ok(None) => return Some(link),
            Ok(Some(job)) => job,
            Err(error) => {
                self.terminal_forward_failed(error.to_string(), cx);
                return None;
            }
        };
        let deadline = Deadline::after(TERMINAL_FORWARD_TIMEOUT, Instant::now());
        let Some(source) = OpenSource::capture(self, self.accepted_epoch(), deadline)
            .filter(|source| source.terminal_current(self, &link))
        else {
            self.terminal_forward_failed("The remote session is not connected.", cx);
            return None;
        };
        let (rt, gate) = (self.rt.clone(), self.forward_gate.clone());
        cx.spawn(async move |this, cx| {
            let _start = gate.lock().await;
            let permitted = |ws: &Workspace| source.terminal_current(ws, &link);
            let mut ready = Some(
                async {
                    let attach = source.attachments.begin(source.epoch).await.map_err(|_| SetupError::Stale)?;
                    if !attach.is_showing(&source.session) {
                        return Err(SetupError::Stale);
                    }
                    drop(attach);
                    let Setup { job, prepared, replaced } = source.setup(job, &rt, &this, cx, permitted).await?;
                    let ready =
                        source.prepare(job, prepared, &rt, &this, cx, permitted).await.map_err(SetupError::Failed)?;
                    Ok((ready, replaced))
                }
                .await,
            );
            let mut discard = None;
            let _ = this.update(cx, |ws, cx| match ready.take().expect("one handoff per click") {
                Err(SetupError::Failed(error)) if block_create_unconfirmed(&error) => {
                    ws.notice_unconfirmed_create_now(source.incarnation, CreatedThing::LinkBlock.unconfirmed(&error));
                    cx.notify();
                }
                Err(error) => {
                    if ws.incarnation() == source.incarnation && ws.endpoint() == source.server {
                        let message = match error {
                            SetupError::Stale => "The remote session or connection changed.".into(),
                            SetupError::Full => NO_FORWARD_SLOT.into(),
                            SetupError::Failed(error) => super::creation_error_toast(&error),
                        };
                        ws.terminal_forward_failed(message, cx);
                    }
                }
                Ok((ready, replaced)) => {
                    let allowed = source.terminal_current(ws, &link);
                    let url = match ready {
                        Ready::Forwarded(url, forward) => {
                            if !allowed || ws.terminals.is_suppressed(&forward.tunnel.block) {
                                discard = Some(forward.tunnel);
                                if ws.incarnation() == source.incarnation && ws.endpoint() == source.server {
                                    ws.terminal_forward_failed("The forward is no longer available.", cx);
                                }
                                return;
                            }
                            ws.forwards.push(*forward);
                            ws.retire_replaced_forward(source.epoch, replaced.as_deref());
                            url
                        }
                        Ready::Reused(url, block) => {
                            if !allowed || !ws.forwards.iter().any(|f| f.tunnel.block == block) {
                                if ws.incarnation() == source.incarnation && ws.endpoint() == source.server {
                                    ws.terminal_forward_failed("The forward is no longer available.", cx);
                                }
                                return;
                            }
                            url
                        }
                        Ready::Url(_) | Ready::Download(_) => return,
                    };
                    link.handoff(ws, Some(url.as_str()), cx);
                }
            });
            if let Some(Ok((Ready::Forwarded(_, forward), _))) = ready {
                discard = Some(forward.tunnel);
            }
            if let Some(tunnel) = discard {
                source.cleanup(tunnel, &rt, &this, cx).await;
            }
        })
        .detach();
        None
    }

    fn terminal_forward_failed(&mut self, reason: impl std::fmt::Display, cx: &mut Context<Self>) {
        let message = format!("Couldn't open the remote link: {reason}");
        self.toast = Some(super::Toast { wrap: true, ..super::Toast::message(message, true) });
        cx.notify();
    }

    pub(super) fn open_requested(&mut self, epoch: u64, payload: &Value, cx: &mut Context<Self>) {
        let deadline = Deadline::from_payload(payload, Instant::now());
        let (Some(source), Some(call_id)) = (OpenSource::capture(self, epoch, deadline), payload["call_id"].as_str())
        else {
            return;
        };
        if !self.current_control(epoch) {
            return;
        }
        let open = Open { source, local_server: self.local_server.clone(), call_id: call_id.to_owned() };
        if deadline.check().is_err() {
            self.rt.spawn(open.cancel());
            return;
        }
        let local = server::is_local(self.endpoint()) && server::same_server(self.endpoint(), &self.local_server);
        let (job, approval) = match self.plan_open(payload, local) {
            Ok(plan) => plan,
            Err(e) => {
                self.rt.spawn(async move {
                    let _ = open.reply(Err(&e)).await;
                });
                return;
            }
        };
        let download = matches!(&job, Job::Download { .. });
        let sign_in = matches!(&job, Job::SignIn { .. });
        let control_id = self.incarnation();
        let rt = self.rt.clone();
        let gate = self.forward_gate.clone();
        let handle = self.surface.window_handle.downcast::<Workspace>();
        cx.spawn(async move |this, cx| {
            let (consent, grant) = match approval {
                Approval::Local => (None, None),
                Approval::Ask(consent) => (Some(consent), None),
                Approval::Grant(host) => (None, Some(host)),
            };
            let permitted = if let Some(consent) = consent {
                let prompt = handle.and_then(|h| {
                    h.update(cx, |ws, window, cx| {
                        if !open.source.current(ws)
                            || !may_ask(window.has_active_prompt(), ws.pending_terminal_link.is_some())
                            || deadline.check().is_err()
                        {
                            return None;
                        }
                        ws.with_palette_focus_change(window, cx, |_, window, cx| consent.show(window, cx))
                    })
                    .ok()
                    .flatten()
                    .map(|(answer, prompt)| (h, answer, prompt))
                });
                if let Some((h, answer, prompt)) = prompt {
                    let timer = cx.background_executor().timer(deadline.remaining(Instant::now()));
                    await_approval(answer, timer, || {
                        let _ = h.update(cx, |_, window, cx| {
                            let _ = prompt.update(cx, |_, cx| cx.emit(PromptResponse(0)));
                            window.refresh();
                        });
                    })
                    .await
                } else {
                    false
                }
            } else {
                true
            };
            if !permitted || deadline.check().is_err() {
                rt.spawn(open.cancel());
                return;
            }
            // Publish or discard the new forward before another gesture or
            // request can choose a slot.
            let _start = if job.forwards() { Some(gate.lock().await) } else { None };
            let permitted = |ws: &Workspace| open.permitted(ws, grant.as_ref());
            let Setup { job, prepared, replaced } = match open.source.setup(job, &rt, &this, cx, permitted).await {
                Ok(setup) => setup,
                Err(error) => {
                    let (refusal, reason) = match error {
                        SetupError::Stale => {
                            rt.spawn(open.cancel());
                            return;
                        }
                        SetupError::Full => {
                            (remote::Refusal::new(remote::Code::Refused, NO_FORWARD_SLOT), NO_FORWARD_SLOT.into())
                        }
                        SetupError::Failed(error) => (prepared_failure(false, &error), sign_in_reason(&error)),
                    };
                    if sign_in {
                        let _ = this.update(cx, |ws, cx| {
                            if open.source.current(ws) {
                                ws.sign_in_failed(&reason, cx);
                            }
                        });
                    }
                    rt.spawn(async move {
                        let _ = open.reply(Err(&refusal)).await;
                    });
                    return;
                }
            };
            let ready = open.source.prepare(job, prepared, &rt, &this, cx, permitted).await;
            let mut ready = Some(ready);
            let mut provisional = None;
            let reply = this.update(cx, |ws, cx| {
                // The create may have reached Rex. Report it even if the
                // connection, deadline or grant no longer permits the open.
                if !download
                    && let Some(Err(error)) = &ready
                    && block_create_unconfirmed(error)
                {
                    ws.notice_unconfirmed_create_now(control_id, CreatedThing::LinkBlock.unconfirmed(error));
                    cx.notify();
                }
                if !open.permitted(ws, grant.as_ref()) {
                    return None;
                }
                ready = match ready.take() {
                    Some(Ok(Ready::Forwarded(url, mut forward)))
                        if !ws.terminals.is_suppressed(&forward.tunnel.block) =>
                    {
                        let block = forward.tunnel.block.clone();
                        provisional = Some(block.clone());
                        ws.watch_sign_in(open.source.epoch, &mut forward, cx);
                        ws.forwards.push(*forward);
                        Some(Ok(Ready::Reused(url, block)))
                    }
                    result => result,
                };
                // Queue the reply as part of the permission check, but only launch
                // after the server accepts it and the permission is still current.
                match ready.as_ref().expect("the prepared result was retained or registered") {
                    Ok(Ready::Forwarded(_, _)) => None,
                    Ok(_) => Some((open.reply(Ok(())), true)),
                    Err(e) => {
                        if sign_in {
                            ws.sign_in_failed(&sign_in_reason(e), cx);
                        }
                        Some((open.reply(Err(&prepared_failure(download, e))), false))
                    }
                }
            });
            let accepted = match reply {
                Ok(Some((reply, success))) => rt.spawn(reply).await.is_ok_and(|result| result.is_ok()) && success,
                _ => {
                    rt.spawn(open.cancel());
                    false
                }
            };
            let mut ready = ready.and_then(Result::ok);
            let mut tunnel = None;
            let _ = this.update(cx, |ws, cx| {
                if accepted
                    && open.permitted(ws, grant.as_ref())
                    && let Some(target) = ready.take()
                {
                    // The reply is in and the window still shows the session,
                    // so nothing can refuse this request any more. The replaced
                    // forward gives up its slot in the same step that installs
                    // the new one; retiring it any earlier closed a working
                    // endpoint whenever discovery, the tunnel or the reply failed.
                    ws.retire_replaced_forward(open.source.epoch, replaced.as_deref());
                    ws.finish_open(target, cx);
                } else if let Some(block) = provisional
                    && let Some(i) = ws.forwards.iter().position(|f| f.tunnel.block == block)
                {
                    tunnel = Some(ws.forwards.remove(i).tunnel);
                }
            });
            if let Some(Ready::Forwarded(_, forward)) = ready {
                tunnel = Some(forward.tunnel);
            }
            if let Some(tunnel) = tunnel {
                open.source.cleanup(tunnel, &rt, &this, cx).await;
            }
        })
        .detach();
    }

    fn sign_in_failed(&mut self, reason: &str, cx: &mut Context<Self>) {
        let message = format!("Couldn't open the sign-in link: {reason}");
        self.toast = Some(super::Toast { wrap: true, ..super::Toast::message(message, true) });
        cx.notify();
    }

    /// Closes a sign-in forward once it has served the browser's callback,
    /// or after [`SIGN_IN_LIMIT`] without one.
    fn watch_sign_in(&mut self, epoch: u64, forward: &mut Forward, cx: &mut Context<Self>) {
        let Some(finished) = forward.tunnel.take_finished() else { return };
        let block = forward.tunnel.block.clone();
        let limit = cx.background_executor().timer(SIGN_IN_LIMIT);
        cx.spawn(async move |this, cx| {
            sign_in_over(finished, limit).await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(i) = ws.forwards.iter().position(|f| f.tunnel.block == block) {
                    ws.retire_forward(epoch, i);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn retire_replaced_forward(&mut self, epoch: u64, replaced: Option<&str>) {
        if let Some(i) = replaced_forward(self.forwards.iter().map(|f| f.tunnel.block.as_str()), replaced) {
            self.retire_forward(epoch, i);
        }
    }

    /// Identifies a replacement without ending it before the new forward is committed.
    fn choose_open_forward(&self, job: Job) -> Result<(Job, Option<String>), SetupError> {
        let key = match &job {
            Job::Forward { host, port, .. } => OpenKey::Link(host, *port),
            Job::SignIn { port, .. } => OpenKey::SignIn(*port),
            _ => return Ok((job, None)),
        };
        let replaced = match self.open_forward_slot(key) {
            OpenSlot::Reuse(i) => {
                let f = &self.forwards[i];
                let open = f.open.as_ref().expect("the reuse slot belongs to an automatic forward");
                let url = match (job, &open.kind) {
                    (Job::Forward { url, .. }, OpenKind::Link { name }) => {
                        forwarded_url(url, name, f.tunnel.local.port()).map_err(SetupError::Failed)?
                    }
                    (Job::SignIn { url, .. }, OpenKind::SignIn) => url,
                    _ => unreachable!("a slot is reused only by a forward of its own kind"),
                };
                return Ok((Job::Reuse { url, block: f.tunnel.block.clone() }, None));
            }
            OpenSlot::Create => None,
            OpenSlot::Replace(i) => Some(self.forwards[i].tunnel.block.clone()),
            OpenSlot::Full => return Err(SetupError::Full),
        };
        Ok((job, replaced))
    }

    fn plan_open(&self, payload: &Value, local: bool) -> Result<(Job, Approval), remote::Refusal> {
        use remote::{Code, Refusal};
        let revision = self.current_control_revision().unwrap_or(0);
        if revision < open_request::MIN_REVISION {
            return Err(Refusal::new(Code::NotSupported, "Opening on the client requires Rex API r25 or newer."));
        }
        let request = open_request::decode(payload, revision)
            .ok_or_else(|| Refusal::new(Code::Refused, "Run rex open on the server's machine."))?;
        // `/proc/self` belongs to root when this process is not dumpable, so
        // ask the kernel for this user directly.
        if server::is_local(self.endpoint()) && u64::from(rustix::process::getuid().as_raw()) != request.peer_uid {
            return Err(Refusal::new(Code::Refused, "Run rex open as the user who owns this window."));
        }
        let target = Target::parse(request.url).map_err(|e| Refusal::new(Code::Refused, e.to_string()))?;
        let in_session = request.session.is_none_or(|session| session == self.shown_id());
        let host = || self.settings.host_name(self.endpoint()).unwrap_or_else(|| "Remote host".into());
        match target {
            Target::Url(url) => {
                let approval = if local {
                    Approval::Local
                } else if let Some(host) = self.remote_control.host().filter(|host| {
                    remote_control::fresh_permissions(Some(host), &self.local_server, self.endpoint()).is_ok()
                }) {
                    Approval::Grant(host.clone())
                } else if let Some(forward) = request.forward.as_ref().filter(|_| loopback(&url).is_none()) {
                    Approval::Ask(Consent {
                        question: "Open this sign-in link?",
                        detail: sign_in_detail(&url, forward.port, &host()),
                        yes: "Open Link",
                    })
                } else {
                    Approval::Ask(Consent {
                        question: "Open this link?",
                        detail: link_detail(&url, &host()),
                        yes: "Open Link",
                    })
                };
                if !local
                    && loopback(&url).is_none()
                    && let Some(forward) = &request.forward
                {
                    if !in_session {
                        return Err(Refusal::new(
                            Code::Refused,
                            "Run rex open in this window's session to forward a port.",
                        ));
                    }
                    let job = sign_in_job(url, forward).map_err(|e| Refusal::new(Code::Refused, e.to_string()))?;
                    return Ok((job, approval));
                }
                if !local && let Some((host, port)) = loopback(&url) {
                    if !in_session {
                        return Err(Refusal::new(
                            Code::Refused,
                            "Run rex open in this window's session to forward a port.",
                        ));
                    }
                    let host = host.to_owned();
                    let job = forward_job(url, host, port).map_err(|e| Refusal::new(Code::Refused, e.to_string()))?;
                    return Ok((job, approval));
                }
                Ok((Job::Url(url), approval))
            }
            Target::File(path) => {
                // An explicitly targeted client can receive no pane IDs. The
                // path is absolute, so use the focused terminal on this host.
                let block = request
                    .block
                    .map(str::to_owned)
                    .or_else(|| self.focused_block())
                    .filter(|b| {
                        in_session
                            && self.snapshot().block(b).and_then(|block| block.creator())
                                == Some("com.superlogical.terminal")
                    })
                    .ok_or_else(|| {
                        Refusal::new(Code::Refused, "Run rex open from a terminal in this window to download a file.")
                    })?;
                let approval = if local {
                    Approval::Local
                } else {
                    Approval::Ask(Consent {
                        question: "Download and open this file?",
                        detail: format!("{} · {}", open_download::safe_name(&path), brief(&host(), 12)),
                        yes: "Download and Open",
                    })
                };
                Ok((Job::Download { block, path }, approval))
            }
        }
    }

    fn finish_open(&mut self, target: Ready, cx: &mut Context<Self>) {
        let mut message = SharedString::from("Couldn't open the link. Check your default app.");
        let url = match target {
            Ready::Url(url) => url,
            Ready::Reused(url, block) => {
                if !self.forwards.iter().any(|f| f.tunnel.block == block) {
                    return;
                }
                url
            }
            Ready::Forwarded(_, _) => return,
            Ready::Download(file) => match file.publish() {
                Ok(path) => {
                    message = format!("Couldn't open the file. Open it from this path: {}", path.display()).into();
                    match Url::from_file_path(&path) {
                        Ok(url) => url,
                        Err(()) => {
                            self.toast(message, true);
                            cx.notify();
                            return;
                        }
                    }
                }
                Err(e) => {
                    self.toast(format!("Couldn't save the downloaded file: {e:#}"), true);
                    cx.notify();
                    return;
                }
            },
        };
        self.report_link_failure(links::open_with_result(url.as_str(), cx), message, cx);
        cx.notify();
    }
}

#[cfg(test)]
pub(super) mod tests;

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn a_replacement_is_the_block_it_named_at_the_commit_not_a_position() {
        let blocks = ["oldest", "middle", "newest"];
        assert_eq!(replaced_forward(blocks.into_iter(), Some("middle")), Some(1));
        assert_eq!(replaced_forward(["middle", "newest"].into_iter(), Some("middle")), Some(0));
        assert_eq!(replaced_forward(blocks.into_iter(), Some("closed")), None, "nothing left to retire");
        assert_eq!(replaced_forward(blocks.into_iter(), None), None, "a new slot takes nothing");
    }

    #[tokio::test]
    async fn expiry_dismisses_the_confirmation_even_if_approval_is_ready() {
        for late_approval in [false, true] {
            let (send, answer) = oneshot::channel();
            if late_approval {
                send.send(1).unwrap();
            }
            let mut dismissed = false;
            assert!(!await_approval(answer, std::future::ready(()), || dismissed = true).await);
            assert!(dismissed);
        }
    }

    #[tokio::test]
    async fn an_answer_before_expiry_uses_the_users_choice() {
        for (response, approved) in [(0, false), (1, true)] {
            let (send, answer) = oneshot::channel();
            send.send(response).unwrap();
            assert_eq!(
                await_approval(answer, std::future::pending(), || panic!("dismissed a resolved prompt")).await,
                approved
            );
        }
    }

    #[::core::prelude::v1::test]
    fn only_the_server_file_path_is_used_for_download() {
        assert_eq!(
            Target::parse("file:///srv/fixture/odd%0Aname.txt").unwrap(),
            Target::File("/srv/fixture/odd\nname.txt".into())
        );
        for invalid in
            ["file://elsewhere/etc/hosts", "file:///x%00y", "file:///x?q=1", "javascript:1", "https://x/hi\nbye"]
        {
            assert!(Target::parse(invalid).is_err(), "{invalid:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn only_the_three_schemes_a_window_can_show_are_opened() {
        for refused in [
            "mailto:x@example.invalid",
            "mailto:x@example.invalid?attach=/srv/fixture/report.pdf&body=fixture",
            "MAILTO:x@example.invalid",
            "tel:+15550100",
            "javascript:alert(1)",
        ] {
            assert_eq!(
                Target::parse(refused).unwrap_err().to_string(),
                "Unsupported URL.",
                "{refused:?} was not refused as an unsupported scheme"
            );
        }
        for opened in ["http://example.invalid/", "https://example.invalid/a", "file:///srv/fixture/notes.txt"] {
            assert!(Target::parse(opened).is_ok(), "{opened:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn links_to_apps_are_refused_even_once_trusted() {
        // The same URI a terminal click may open after asking, or under
        // Always Open; `rex open` never takes it, and the direct opener
        // doesn't either.
        for refused in ["rex-fixture://example.invalid/a", "REX-FIXTURE://example.invalid/a", "ssh://host"] {
            assert!(crate::links::CustomUri::parse(refused).is_some(), "{refused}");
            assert_eq!(Target::parse(refused).unwrap_err().to_string(), "Unsupported URL.", "{refused:?}");
            assert!(!crate::links::openable(refused), "{refused:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn a_link_prompt_keeps_an_open_request_from_asking() {
        assert!(may_ask(false, false));
        assert!(!may_ask(true, false));
        assert!(!may_ask(false, true));
        assert!(!may_ask(true, true));
    }

    #[::core::prelude::v1::test]
    fn a_failed_download_reaches_the_server_without_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let error = anyhow::Error::from(tempfile::Builder::new().tempfile_in(&missing).unwrap_err());
        let refusal = prepared_failure(true, &error);
        assert_eq!(refusal.code, remote::Code::Internal);
        assert_eq!(refusal.message, "Could not save the file.");
        assert!(!refusal.message.contains('/'), "{}", refusal.message);
        assert!(!refusal.message.contains(dir.path().to_str().unwrap()), "{}", refusal.message);
        assert_eq!(prepared_failure(false, &error).message, "Could not open the link.");
    }

    #[::core::prelude::v1::test]
    fn forwarding_changes_only_the_url_authority() {
        for (raw, target) in [
            ("https://[::1]", Some(("::1", 443))),
            ("http://[::]:7723", Some(("::1", 7723))),
            ("http://0.0.0.0", Some(("127.0.0.1", 80))),
            ("http://127.44.1.2:80", Some(("127.44.1.2", 80))),
            ("http://[::ffff:127.0.0.2]:7723", Some(("::ffff:7f00:2", 7723))),
            ("http://[::ffff:0.0.0.0]:7723", Some(("::ffff:7f00:1", 7723))),
            ("https://LOCALHOST.", Some(("localhost", 443))),
            ("HTTP://SERVICE.LOCALHOST.:7723", Some(("localhost", 7723))),
            ("http://localhost.example.invalid:7723", None),
            ("http://notlocalhost:7723", None),
            ("http://[::ffff:192.0.2.1]:7723", None),
        ] {
            let url = Url::parse(raw).unwrap();
            assert_eq!(loopback(&url), target, "{raw}");
            if target.is_some() {
                let url = Url::parse(&format!("{raw}/callback?code=fixture%2F1#result")).unwrap();
                let expected =
                    format!("{}://rex-fixture.localhost:32101/callback?code=fixture%2F1#result", url.scheme());
                assert_eq!(forwarded_url(url, "rex-fixture.localhost", 32101).unwrap().as_str(), expected);
            }
        }
    }

    #[::core::prelude::v1::test]
    fn terminal_clicks_plan_forwards_only_for_remote_loopback() {
        let loopback = "https://localhost/status";
        for local in ["/lab/alternate.sock", "unix:///lab/alternate.sock"] {
            assert!(terminal_forward_job(local, loopback).unwrap().is_none());
        }
        for remote in ["ssh://fixture.invalid", "http://fixture.invalid", "https://fixture.invalid"] {
            assert!(matches!(terminal_forward_job(remote, loopback).unwrap(),
                Some(Job::Forward { url, host, port: 443 }) if url.as_str() == loopback && host == "localhost"));
            assert!(terminal_forward_job(remote, "https://localhost.example.invalid/path").unwrap().is_none());
            for (raw, message) in [
                ("http://localhost:0/".to_owned(), "Port 0"),
                ("http://user:secret@localhost/".to_owned(), "credentials"),
                (format!("http://localhost/{}", "a".repeat(MAX_URL_BYTES)), "too long"),
            ] {
                assert!(terminal_forward_job(remote, &raw).unwrap_err().to_string().contains(message));
            }
        }
    }

    fn forward<'a>(host: Option<&'a str>, address: Option<&'a str>) -> open_request::Forward<'a> {
        open_request::Forward { port: 48642, host, address }
    }

    #[::core::prelude::v1::test]
    fn a_sign_in_forward_listens_where_the_redirect_points_and_dials_the_listener() {
        let url = Url::parse("https://example.invalid/authorize").unwrap();
        let v4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let v6 = IpAddr::V6(Ipv6Addr::LOCALHOST);
        for (host, address, bind, target) in [
            (Some("localhost"), Some("127.0.0.1"), v4, "127.0.0.1"),
            (Some("localhost"), Some("::1"), v4, "::1"),
            (Some("localhost"), Some("0.0.0.0"), v4, "127.0.0.1"),
            (Some("localhost"), Some("::"), v4, "::1"),
            (Some("127.0.0.1"), None, v4, "127.0.0.1"),
            (Some("::1"), None, v6, "::1"),
            (Some("[::1]"), Some("not an address"), v6, "::1"),
            (None, None, v4, "localhost"),
        ] {
            let job = sign_in_job(url.clone(), &forward(host, address)).unwrap();
            assert!(
                matches!(&job, Job::SignIn { url: u, target: t, port: 48642, bind: b }
                    if *u == url && t == target && *b == bind),
                "{host:?} {address:?}: {job:?}"
            );
        }
        let low = open_request::Forward { port: 1023, host: Some("localhost"), address: None };
        assert_eq!(sign_in_job(url, &low).unwrap_err().to_string(), "Port 1023 is below 1024 and can't be forwarded.");
    }

    #[tokio::test]
    async fn a_sign_in_forward_ends_at_its_callback_or_its_limit_but_not_when_stopped() {
        let (finish, finished) = tokio::sync::oneshot::channel();
        finish.send(()).unwrap();
        sign_in_over(finished, std::future::pending()).await;
        let (_finish, finished) = tokio::sync::oneshot::channel::<()>();
        sign_in_over(finished, std::future::ready(())).await;
        let (stopped, finished) = tokio::sync::oneshot::channel::<()>();
        drop(stopped);
        let over = sign_in_over(finished, std::future::pending());
        assert!(tokio::time::timeout(Duration::from_millis(50), over).await.is_err());
    }

    #[::core::prelude::v1::test]
    fn sign_in_confirmation_names_the_port_here() {
        let url = Url::parse("https://example.invalid/authorize?redirect_uri=x").unwrap();
        assert_eq!(
            sign_in_detail(&url, 48642, "Lab B"),
            "https://example.invali\nd\nListens on port 48642\non this computer\nFrom Lab B"
        );
    }

    #[::core::prelude::v1::test]
    fn link_confirmation_keeps_the_port_and_full_hostname() {
        let url = Url::parse("https://a-long-synthetic-host.example.invalid:12345/q?private=1").unwrap();
        let detail = link_detail(&url, "Lab B");
        let (authority, sender) = detail.rsplit_once('\n').unwrap();
        assert_eq!(authority.replace('\n', ""), "https://a-long-synthetic-host.example.invalid:12345");
        assert_eq!(sender, "From Lab B");
    }
}
