//! Desktop handoff for server-originated `rex open` requests, and automatic
//! forwards for web links the user activates in terminal output.

use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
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
/// How long a sign-in forward keeps accepting after its callback. Tests use
/// a shorter one; `rex_core::tunnel`'s tests check the full rule.
#[cfg(not(test))]
const SIGN_IN_GRACE: Duration = tunnel::SIGN_IN_GRACE;
#[cfg(test)]
const SIGN_IN_GRACE: Duration = Duration::from_millis(300);
/// How long a replaced sign-in forward may take to free its port.
const PORT_RELEASE_LIMIT: Duration = Duration::from_secs(2);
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

/// Where a sign-in link sends the browser back to: one of its query values
/// is a loopback URL on the port `rex open` named. A link that names the port
/// nowhere gets no forward, so the prompt always matches what it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Redirect {
    bind: IpAddr,
    /// The other family a browser may try for `localhost`.
    also: Option<IpAddr>,
}

fn sign_in_redirect(url: &Url, port: u16) -> Option<Redirect> {
    url.query_pairs().find_map(|(_, value)| {
        let redirect = Url::parse(&value).ok()?;
        let (host, redirect_port) = loopback(&redirect)?;
        if redirect_port != port {
            return None;
        }
        Some(match host.parse::<IpAddr>() {
            Ok(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
                Some(v4) => Redirect { bind: v4.into(), also: None },
                None => Redirect { bind: Ipv6Addr::LOCALHOST.into(), also: None },
            },
            Ok(v4) => Redirect { bind: v4, also: None },
            Err(_) => Redirect { bind: Ipv4Addr::LOCALHOST.into(), also: Some(Ipv6Addr::LOCALHOST.into()) },
        })
    })
}

/// A loopback address on the server's machine, with an unspecified one
/// standing for loopback, as a program listening on all addresses is.
fn host_loopback(text: &str, unspecified: bool) -> Option<IpAddr> {
    match text.trim_matches(['[', ']']).parse::<IpAddr>().ok()? {
        IpAddr::V6(v6) if let Some(v4) = v6.to_ipv4_mapped() => host_loopback(&v4.to_string(), unspecified),
        IpAddr::V6(v6) if v6.is_loopback() || (unspecified && v6.is_unspecified()) => Some(Ipv6Addr::LOCALHOST.into()),
        IpAddr::V4(v4) if v4.is_loopback() => Some(v4.into()),
        IpAddr::V4(v4) if unspecified && v4.is_unspecified() => Some(Ipv4Addr::LOCALHOST.into()),
        _ => None,
    }
}

/// Plans the forward for a sign-in link's redirect. The browser returns to
/// the same port on this computer, so the link opens unchanged. The server
/// side reaches only the program's loopback listener.
fn sign_in_job(url: Url, forward: &open_request::Forward, redirect: Redirect) -> Result<Job> {
    let port = forward.port;
    ensure!(
        port >= tunnel::MIN_SIGN_IN_PORT,
        "Port {port} is below {} and can't be forwarded.",
        tunnel::MIN_SIGN_IN_PORT
    );
    const NOT_LOOPBACK: &str = "The sign-in forward must reach a loopback address on the host.";
    let host_ok = forward.host.is_none_or(|host| {
        host.trim_end_matches('.').eq_ignore_ascii_case("localhost") || host_loopback(host, false).is_some()
    });
    ensure!(host_ok, NOT_LOOPBACK);
    let target = forward.address.and_then(|address| host_loopback(address, true)).context(NOT_LOOPBACK)?;
    Ok(Job::SignIn { url, target: target.to_string(), port, bind: redirect.bind, also: redirect.also })
}

fn sign_in_reason(error: &anyhow::Error) -> String {
    match error.downcast_ref::<tunnel::PortInUse>() {
        Some(busy) => busy.to_string(),
        None => super::creation_error_toast(error),
    }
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

fn sign_in_consent(url: &Url, port: u16, host: &str) -> Consent {
    Consent {
        question: "Open this sign-in link?",
        detail: format!(
            "{}\nPort {port} on this computer\nforwards to the program on\n{}",
            link_lines(url),
            brief(host, 12)
        ),
        yes: "Open Link",
    }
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
    /// Keeps a reused sign-in forward from closing until the request ends.
    hold: Option<tunnel::SignInHold>,
}

/// A job, the forward it replaces and, for a reuse, the hold on it.
type Chosen = (Job, Option<String>, Option<tunnel::SignInHold>);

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
    SignIn { url: Url, target: String, port: u16, bind: IpAddr, also: Option<IpAddr> },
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
                .occlude()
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
        let (mut job, mut replaced, mut hold) = choose(cx, job)?;
        // A sign-in forward to a different target on the same port must
        // give the port up before its replacement can listen there.
        if let (Job::SignIn { port, .. }, Some(block)) = (&job, &replaced) {
            let (port, epoch) = (*port, self.epoch);
            let released = this.update(cx, |ws, _| ws.release_sign_in_port(epoch, block, port)).ok().flatten();
            if let Some(released) = released {
                let _ = rt.spawn(async move { tokio::time::timeout(PORT_RELEASE_LIMIT, released).await }).await;
                replaced = None;
            }
        }
        let mut prepared = None;
        if job.forwards() {
            let (ctl, epoch) = (self.ctl.clone(), self.epoch);
            let fixed = match job {
                Job::SignIn { bind, port, also, .. } => Some((bind, port, also)),
                _ => None,
            };
            prepared = Some(
                rt.spawn(async move {
                    match fixed {
                        Some((bind, port, also)) => tunnel::prepare_sign_in(&ctl, epoch, bind, port, also).await,
                        None => tunnel::prepare_open(&ctl, epoch).await,
                    }
                })
                .await
                .map_err(|e| SetupError::Failed(e.into()))?
                .map_err(SetupError::Failed)?,
            );
            // A block can close while discovery is in flight.
            (job, replaced, hold) = choose(cx, job)?;
        }
        Ok(Setup { job, prepared, replaced, hold })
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
            Job::SignIn { url, target, port, bind, .. } => {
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
                    (self.deadline, SIGN_IN_GRACE),
                );
                let f = rt.spawn(started).await??;
                let attachment = {
                    let _runtime = rt.enter();
                    attach.keep_for_forward(&self.session, f.block.clone())
                };
                let open = OpenForward {
                    host: target,
                    port,
                    kind: OpenKind::SignIn { bind, limit: 0, expired: false },
                    _attachment: attachment,
                };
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
        let (rt, gate) = (self.rt.clone(), self.claim_forward_gate(cx));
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
                    let Setup { job, prepared, replaced, .. } = source.setup(job, &rt, &this, cx, permitted).await?;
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
        let gate = self.claim_forward_gate(cx);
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
            let Setup { job, prepared, replaced, hold } = match open.source.setup(job, &rt, &this, cx, permitted).await
            {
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
            let mut hold = hold;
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
                    let reused = match &target {
                        Ready::Reused(_, block) if hold.is_some() => Some(block.clone()),
                        _ => None,
                    };
                    ws.finish_open(target, cx);
                    // The desktop has the link, so the forward now waits for
                    // this request's callback, with a full time limit.
                    if let (Some(hold), Some(block)) = (hold.take(), reused) {
                        hold.commit();
                        ws.renew_sign_in(open.source.epoch, &block, cx);
                    }
                } else if let Some(block) = provisional
                    && let Some(i) = ws.forwards.iter().position(|f| f.tunnel.block == block)
                {
                    tunnel = Some(ws.forwards.remove(i).tunnel);
                }
            });
            // A reuse that didn't reach the desktop leaves the forward as it
            // would be without the request: a callback or the limit that
            // ended meanwhile closes it.
            if let Some(hold) = hold.take() {
                drop(hold);
                let epoch = open.source.epoch;
                let _ = this.update(cx, |ws, cx| ws.retire_expired_sign_ins(epoch, cx));
            }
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
        self.arm_sign_in_limit(epoch, block.clone(), 0, cx);
        cx.spawn(async move |this, cx| {
            // A forward stopped some other way never reports finishing.
            if finished.await.is_ok() {
                let _ = this.update(cx, |ws, cx| ws.retire_sign_in(epoch, &block, None, cx));
            }
        })
        .detach();
    }

    fn arm_sign_in_limit(&self, epoch: u64, block: String, limit: u64, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(SIGN_IN_LIMIT);
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |ws, cx| ws.retire_sign_in(epoch, &block, Some(limit), cx));
        })
        .detach();
    }

    /// Ends a sign-in forward; with `limit`, only if no later request
    /// restarted its time limit.
    fn retire_sign_in(&mut self, epoch: u64, block: &str, limit: Option<u64>, cx: &mut Context<Self>) {
        let Some(i) = self.forwards.iter().position(|f| {
            f.tunnel.block == block
                && matches!(f.open.as_ref().map(|o| &o.kind),
                    Some(OpenKind::SignIn { limit: l, .. }) if limit.is_none_or(|limit| limit == *l))
        }) else {
            return;
        };
        // A request that holds the forward decides: it restarts the limit
        // once its link reaches the desktop, or the forward closes then.
        if limit.is_some() && self.forwards[i].tunnel.is_held() {
            if let Some(OpenKind::SignIn { expired, .. }) = self.forwards[i].open.as_mut().map(|o| &mut o.kind) {
                *expired = true;
            }
            return;
        }
        self.retire_forward(epoch, i);
        cx.notify();
    }

    /// Closes the sign-in forwards whose limit ran out while a request that
    /// has since failed held them.
    fn retire_expired_sign_ins(&mut self, epoch: u64, cx: &mut Context<Self>) {
        while let Some(i) = self.forwards.iter().position(|f| {
            !f.tunnel.is_held()
                && matches!(f.open.as_ref().map(|o| &o.kind), Some(OpenKind::SignIn { expired: true, .. }))
        }) {
            self.retire_forward(epoch, i);
            cx.notify();
        }
    }

    /// A request that reuses a sign-in forward gets the full time limit again.
    fn renew_sign_in(&mut self, epoch: u64, block: &str, cx: &mut Context<Self>) {
        let Some(OpenKind::SignIn { limit, expired, .. }) = self
            .forwards
            .iter_mut()
            .find(|f| f.tunnel.block == block)
            .and_then(|f| f.open.as_mut())
            .map(|o| &mut o.kind)
        else {
            return;
        };
        *expired = false;
        *limit += 1;
        let limit = *limit;
        self.arm_sign_in_limit(epoch, block.to_owned(), limit, cx);
    }

    /// Retires the sign-in forward holding `port` now, and resolves once the
    /// port is free. `None` when `block` is no such forward.
    fn release_sign_in_port(
        &mut self,
        epoch: u64,
        block: &str,
        port: u16,
    ) -> Option<impl Future<Output = ()> + Send + use<>> {
        let i = self.forwards.iter().position(|f| {
            f.tunnel.block == block
                && f.open.as_ref().is_some_and(|o| matches!(o.kind, OpenKind::SignIn { .. }) && o.port == port)
        })?;
        let released = self.forwards[i].tunnel.port_released();
        self.retire_forward(epoch, i);
        Some(released)
    }

    fn retire_replaced_forward(&mut self, epoch: u64, replaced: Option<&str>) {
        if let Some(i) = replaced_forward(self.forwards.iter().map(|f| f.tunnel.block.as_str()), replaced) {
            self.retire_forward(epoch, i);
        }
    }

    /// Identifies a replacement without ending it before the new forward is
    /// committed. A reused sign-in forward comes with a hold on it.
    fn choose_open_forward(&self, job: Job) -> Result<Chosen, SetupError> {
        let key = match &job {
            Job::Forward { host, port, .. } => OpenKey::Link(host, *port),
            Job::SignIn { port, .. } => OpenKey::SignIn(*port),
            _ => return Ok((job, None, None)),
        };
        let replaced = match self.open_forward_slot(key) {
            OpenSlot::Reuse(i) => {
                let f = &self.forwards[i];
                let open = f.open.as_ref().expect("the reuse slot belongs to an automatic forward");
                let block = f.tunnel.block.clone();
                if let Job::SignIn { target, port, bind, also, .. } = &job {
                    let same = *target == open.host
                        && matches!(open.kind, OpenKind::SignIn { bind: held, .. } if held == *bind);
                    // A `localhost` redirect may reach the other loopback
                    // family, which this forward doesn't hold.
                    if same && let Some(also) = also {
                        tunnel::ensure_free(*also, *port).map_err(SetupError::Failed)?;
                    }
                    // A forward to another target, or one that has begun to
                    // close after its callback, gives the port to a new one.
                    let Some(hold) = same.then(|| f.tunnel.hold_open()).flatten() else {
                        return Ok((job, Some(block), None));
                    };
                    let Job::SignIn { url, .. } = job else { unreachable!() };
                    return Ok((Job::Reuse { url, block }, None, Some(hold)));
                }
                let url = match (job, &open.kind) {
                    (Job::Forward { url, .. }, OpenKind::Link { name }) => {
                        forwarded_url(url, name, f.tunnel.local.port()).map_err(SetupError::Failed)?
                    }
                    _ => unreachable!("a slot is reused only by a forward of its own kind"),
                };
                return Ok((Job::Reuse { url, block }, None, None));
            }
            OpenSlot::Create => None,
            OpenSlot::Replace(i) => Some(self.forwards[i].tunnel.block.clone()),
            OpenSlot::Full => return Err(SetupError::Full),
        };
        Ok((job, replaced, None))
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
                // Only a program `rex open` found listening, on the port the
                // link itself redirects to, gets a sign-in forward. A local
                // server's programs already share this computer's loopback.
                if !server::is_local(self.endpoint())
                    && loopback(&url).is_none()
                    && let Some(forward) = request.forward.as_ref().filter(|f| f.address.is_some())
                    && let Some(redirect) = sign_in_redirect(&url, forward.port)
                {
                    if !in_session {
                        return Err(Refusal::new(
                            Code::Refused,
                            "Run rex open in this window's session to forward a port.",
                        ));
                    }
                    // A port the server chooses is a new listener here, so even
                    // an allowed host asks, as for a file.
                    let consent = sign_in_consent(&url, forward.port, &host());
                    let job =
                        sign_in_job(url, forward, redirect).map_err(|e| Refusal::new(Code::Refused, e.to_string()))?;
                    return Ok((job, Approval::Ask(consent)));
                }
                let approval = if local {
                    Approval::Local
                } else if let Some(host) = self.remote_control.host().filter(|host| {
                    remote_control::fresh_permissions(Some(host), &self.local_server, self.endpoint()).is_ok()
                }) {
                    Approval::Grant(host.clone())
                } else {
                    Approval::Ask(Consent {
                        question: "Open this link?",
                        detail: link_detail(&url, &host()),
                        yes: "Open Link",
                    })
                };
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

    fn authorize(redirect: &str) -> Url {
        let mut url = Url::parse("https://example.invalid/authorize?client_id=fixture").unwrap();
        url.query_pairs_mut().append_pair("redirect_uri", redirect);
        url
    }

    #[::core::prelude::v1::test]
    fn a_sign_in_forward_listens_where_the_links_redirect_points() {
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let localhost = Redirect { bind: v4(127, 0, 0, 1), also: Some(Ipv6Addr::LOCALHOST.into()) };
        for (redirect, expected) in [
            ("http://localhost:48642/callback", Some(localhost)),
            ("http://LOCALHOST.:48642/", Some(localhost)),
            ("http://127.0.0.1:48642/callback", Some(Redirect { bind: v4(127, 0, 0, 1), also: None })),
            ("http://127.0.0.2:48642/callback", Some(Redirect { bind: v4(127, 0, 0, 2), also: None })),
            ("http://[::1]:48642/callback", Some(Redirect { bind: Ipv6Addr::LOCALHOST.into(), also: None })),
            ("http://[::ffff:127.0.0.3]:48642/", Some(Redirect { bind: v4(127, 0, 0, 3), also: None })),
            ("http://0.0.0.0:48642/", Some(Redirect { bind: v4(127, 0, 0, 1), also: None })),
            ("http://localhost:48643/callback", None),
            ("http://localhost/callback", None),
            ("http://localhost:48642@example.invalid:48642/", None),
            ("http://localhost.example.invalid:48642/", None),
            ("https://example.invalid:48642/", None),
            ("ftp://localhost:48642/", None),
            ("not a url", None),
        ] {
            assert_eq!(sign_in_redirect(&authorize(redirect), 48642), expected, "{redirect}");
        }
        let unrelated = Url::parse("https://accounts.example.invalid/").unwrap();
        assert_eq!(sign_in_redirect(&unrelated, 48642), None, "a link that never names the port");
    }

    #[::core::prelude::v1::test]
    fn a_sign_in_forward_dials_only_a_loopback_listener() {
        let url = authorize("http://localhost:48642/callback");
        let redirect = sign_in_redirect(&url, 48642).unwrap();
        for (host, address, target) in [
            (Some("localhost"), Some("127.0.0.1"), Some("127.0.0.1")),
            (Some("localhost"), Some("::1"), Some("::1")),
            (Some("localhost"), Some("[::1]"), Some("::1")),
            (Some("localhost"), Some("0.0.0.0"), Some("127.0.0.1")),
            (Some("localhost"), Some("::"), Some("::1")),
            (Some("localhost"), Some("::ffff:0.0.0.0"), Some("127.0.0.1")),
            (Some("localhost"), Some("::ffff:127.0.0.2"), Some("127.0.0.2")),
            (Some("127.0.0.1"), Some("127.0.0.5"), Some("127.0.0.5")),
            (Some("::1"), Some("::1"), Some("::1")),
            (None, Some("127.0.0.1"), Some("127.0.0.1")),
            (Some("localhost"), Some("192.0.2.10"), None),
            (Some("localhost"), Some("2001:db8::1"), None),
            (Some("localhost"), Some("db.example.invalid"), None),
            (Some("localhost"), None, None),
            (Some("db.example.invalid"), Some("127.0.0.1"), None),
            (Some("0.0.0.0"), Some("127.0.0.1"), None),
            (Some("localhost:1"), Some("127.0.0.1"), None),
        ] {
            let result = sign_in_job(url.clone(), &forward(host, address), redirect);
            match target {
                Some(target) => assert!(
                    matches!(&result, Ok(Job::SignIn { url: u, target: t, port: 48642, bind, also })
                        if *u == url && t == target && (*bind, *also) == (redirect.bind, redirect.also)),
                    "{host:?} {address:?}: {result:?}"
                ),
                None => assert_eq!(
                    result.unwrap_err().to_string(),
                    "The sign-in forward must reach a loopback address on the host.",
                    "{host:?} {address:?}"
                ),
            }
        }
        let low = open_request::Forward { port: 1023, host: Some("localhost"), address: Some("127.0.0.1") };
        assert_eq!(
            sign_in_job(url, &low, redirect).unwrap_err().to_string(),
            "Port 1023 is below 1024 and can't be forwarded."
        );
    }

    #[::core::prelude::v1::test]
    fn sign_in_confirmation_names_the_port_and_where_it_leads() {
        let consent = sign_in_consent(&authorize("http://localhost:48642/"), 48642, "Lab B");
        assert_eq!(consent.question, "Open this sign-in link?");
        assert_eq!(consent.yes, "Open Link");
        assert_eq!(
            consent.detail,
            "https://example.invali\nd\nPort 48642 on this computer\nforwards to the program on\nLab B"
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
