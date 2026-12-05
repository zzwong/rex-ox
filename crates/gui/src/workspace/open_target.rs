//! Opens only targets requested over the r25 control connection, not URLs
//! or escape sequences reported by a pane's terminal.

use std::{future::Future, time::Instant};

use anyhow::{Context as _, Result, bail, ensure};
use futures::{
    channel::oneshot,
    future::{Either, select},
};
use gpui_kit::{
    App, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, PromptLevel, PromptResponse, Render, Role, SharedString, StatefulInteractiveElement, Styled,
    WeakEntity, Window, div, opaque_grey, white,
};
use rex_core::{
    control::Control,
    open_request::{self, Deadline},
    server, tunnel,
};
use serde_json::Value;
use url::{Host, Url};

use super::{
    Workspace,
    create_notice::{CreatedThing, block_create_unconfirmed},
    remote_control,
};
use crate::{
    attachments::Attachments,
    forward::{Forward, OpenForward, OpenSlot},
    links, open_download, remote,
    settings::remote_control::HostIdentity,
};

const MAX_URL_BYTES: usize = 16 * 1024;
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
            ensure!(url.username().is_empty() && url.password().is_none(), "URL credentials are not supported.");
            let target = url.host_str().unwrap_or_else(|| url.path());
            ensure!(!target.is_empty() && target.len() <= 254, "Invalid URL destination.");
            return Ok(Self::Url(url));
        }
        ensure!(url.host().is_none() && url.query().is_none() && url.fragment().is_none(), "Invalid server file URL.");
        let Ok(path) = url.to_file_path() else { bail!("Invalid server file URL.") };
        let Some(path) = path.to_str().filter(|p| !p.contains('\0')) else { bail!("Invalid server file path.") };
        Ok(Self::File(path.to_owned()))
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
    format!("{lines}\nFrom {}", brief(host, 12))
}

fn forwarded_url(mut url: Url, host: &str, port: u16) -> Result<Url> {
    url.set_host(Some(host)).context("Invalid forward address.")?;
    url.set_port(Some(port)).map_err(|()| anyhow::anyhow!("Invalid forward port."))?;
    Ok(url)
}

struct Open {
    ctl: Control,
    attachments: Attachments,
    epoch: u64,
    session: String,
    server: String,
    local_server: String,
    call_id: String,
    deadline: Deadline,
}

enum Job {
    Url(Url),
    Reuse { url: Url, block: String },
    Forward { url: Url, host: String, port: u16 },
    Download { block: String, path: String },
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
/// only what failed; the detail stays in the local log.
fn prepared_failure(download: bool, error: &anyhow::Error) -> remote::Refusal {
    eprintln!("rex-gui: an open request failed: {error:#}");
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
    fn current(&self, ws: &Workspace) -> bool {
        ws.current_control(self.epoch)
            && !ws.is_switching()
            && ws.shown_id() == self.session
            && ws.endpoint() == self.server
            && ws.installed_control().is_some_and(|c| c.client_id == self.ctl.client_id)
    }

    fn grant_current(&self, grant: &HostIdentity) -> bool {
        remote_control::fresh_permissions(Some(grant), &self.local_server, &self.server).is_ok()
    }

    fn permitted(&self, ws: &Workspace, grant: Option<&HostIdentity>) -> bool {
        self.current(ws)
            && grant.is_none_or(|grant| ws.remote_control.host() == Some(grant) && self.grant_current(grant))
            && self.deadline.check().is_ok()
    }

    fn reply(&self, result: Result<(), &remote::Refusal>) -> impl Future<Output = Result<()>> + Send + use<> {
        let reply = self.ctl.request_on_connection(self.epoch, "client.reply", remote::reply(&self.call_id, result));
        async move { reply.await.map(|_| ()) }
    }

    fn cancel(&self) -> impl Future<Output = ()> + Send + use<> {
        let refusal = remote::Refusal::new(remote::Code::Refused, "The open request was cancelled.");
        let reply = self.reply(Err(&refusal));
        async move {
            let _ = reply.await;
        }
    }

    async fn prepare(
        &self,
        job: Job,
        prepared: Option<tunnel::PreparedOpen>,
        grant: Option<&HostIdentity>,
    ) -> Result<Ready> {
        self.deadline.check()?;
        match job {
            Job::Url(url) => Ok(Ready::Url(url)),
            Job::Reuse { url, block } => Ok(Ready::Reused(url, block)),
            Job::Forward { url, host, port } => {
                let mut attach = self.attachments.begin(self.epoch).await?;
                ensure!(attach.is_showing(&self.session), "the workspace changed sessions");
                self.deadline.check()?;
                // Browser cookies are not scoped by port. Each forward gets
                // its own RFC 6761 loopback name, not the browser's localhost.
                let name = format!("rex-{}.localhost", rex_core::upload::new_uuid()?);
                // The attachment lock may have waited after the last check in the UI.
                ensure!(grant.is_none_or(|grant| self.grant_current(grant)), "the host is no longer allowed");
                let f = tunnel::start_on_connection(
                    &self.ctl,
                    self.epoch,
                    &self.server,
                    &self.session,
                    (&host, port),
                    prepared.context("the local forward is not ready")?,
                    self.deadline,
                )
                .await?;
                let attachment = attach.keep_for_forward(&self.session, f.block.clone());
                drop(attach);
                match forwarded_url(url, &name, f.local.port()) {
                    Ok(url) => {
                        let open = OpenForward { host, port, name, _attachment: attachment };
                        Ok(Ready::Forwarded(url, Box::new(Forward { tunnel: f, open: Some(open) })))
                    }
                    Err(e) => {
                        f.stop_on_connection(&self.ctl, self.epoch).await;
                        Err(e)
                    }
                }
            }
            Job::Download { block, path } => {
                let file = open_download::download(
                    &self.ctl,
                    self.epoch,
                    &self.server,
                    &self.session,
                    &block,
                    &path,
                    self.deadline,
                )
                .await?;
                Ok(Ready::Download(file))
            }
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
    pub(super) fn open_requested(&mut self, epoch: u64, payload: &Value, cx: &mut Context<Self>) {
        let deadline = Deadline::from_payload(payload, Instant::now());
        let (Some(ctl), Some(attachments), Some(call_id)) =
            (self.installed_control().cloned(), self.attachments.clone(), payload["call_id"].as_str())
        else {
            return;
        };
        if !self.current_control(epoch) {
            return;
        }
        let open = Open {
            ctl,
            attachments,
            epoch,
            session: self.shown_id().to_owned(),
            server: self.endpoint().to_owned(),
            local_server: self.local_server.clone(),
            call_id: call_id.to_owned(),
            deadline,
        };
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
                        (open.current(ws)
                            && may_ask(window.has_active_prompt(), ws.pending_terminal_link.is_some())
                            && deadline.check().is_ok())
                        .then(|| consent.show(window, cx))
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
            // A following CLI request may arrive before this one's reply
            // reaches us. Publish the new forward before another can choose a slot.
            let _start = if matches!(&job, Job::Forward { .. }) { Some(gate.lock().await) } else { None };
            let prepared = if let Job::Forward { ref host, port, .. } = job
                && this
                    .update(cx, |ws, _| {
                        open.permitted(ws, grant.as_ref())
                            && matches!(ws.open_forward_slot(host, port), OpenSlot::Create | OpenSlot::Replace(_))
                    })
                    .unwrap_or(false)
            {
                let ctl = open.ctl.clone();
                let epoch = open.epoch;
                match rt.spawn(async move { tunnel::prepare_open(&ctl, epoch).await }).await {
                    Ok(Ok(prepared)) => Some(prepared),
                    Ok(Err(error)) => {
                        rt.spawn(async move {
                            let _ = open.reply(Err(&prepared_failure(false, &error))).await;
                        });
                        return;
                    }
                    Err(_) => return,
                }
            } else {
                None
            };
            let setup = this.update(cx, |ws, _| {
                // Do not choose a slot while discovery is still pending or
                // after the approved request has expired.
                if !open.permitted(ws, grant.as_ref()) {
                    return None;
                }
                Some(ws.choose_open_forward(job))
            });
            let (job, replaced) = match setup {
                Ok(Some(Ok(setup))) => setup,
                Ok(Some(Err(refusal))) => {
                    rt.spawn(async move {
                        let _ = open.reply(Err(&refusal)).await;
                    });
                    return;
                }
                _ => {
                    rt.spawn(open.cancel());
                    return;
                }
            };
            let (open, grant, ready) = match rt
                .spawn(async move {
                    let result = open.prepare(job, prepared, grant.as_ref()).await;
                    (open, grant, result)
                })
                .await
            {
                Ok(result) => result,
                Err(_) => return,
            };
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
                    Some(Ok(Ready::Forwarded(url, forward))) if !ws.terminals.is_suppressed(&forward.tunnel.block) => {
                        let block = forward.tunnel.block.clone();
                        provisional = Some(block.clone());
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
                    Err(e) => Some((open.reply(Err(&prepared_failure(download, e))), false)),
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
            let retired = replaced.as_deref();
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
                    if let Some(i) = replaced_forward(ws.forwards.iter().map(|f| f.tunnel.block.as_str()), retired) {
                        ws.retire_forward(open.epoch, i);
                    }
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
            if tunnel.is_some() {
                let _ = this.update(cx, |ws, _| ws.defer_open_forward_cleanup(&open.ctl, open.epoch, &mut tunnel));
                if let Some(tunnel) = tunnel {
                    let _ = rt.spawn(async move { tunnel.stop_on_connection(&open.ctl, open.epoch).await }).await;
                }
            }
        })
        .detach();
    }

    /// Names the `rex open` forward this request replaces, without ending it:
    /// the new forward takes the slot only once the reply is in.
    fn choose_open_forward(&mut self, job: Job) -> Result<(Job, Option<String>), remote::Refusal> {
        let Job::Forward { url, host, port } = job else { return Ok((job, None)) };
        let replaced = match self.open_forward_slot(&host, port) {
            OpenSlot::Reuse(i) => {
                let f = &self.forwards[i];
                let open = f.open.as_ref().expect("the reuse slot belongs to rex open");
                let url =
                    forwarded_url(url, &open.name, f.tunnel.local.port()).map_err(|e| prepared_failure(false, &e))?;
                return Ok((Job::Reuse { url, block: f.tunnel.block.clone() }, None));
            }
            OpenSlot::Create => None,
            OpenSlot::Replace(i) => Some(self.forwards[i].tunnel.block.clone()),
            OpenSlot::Full => {
                return Err(remote::Refusal::new(remote::Code::Refused, "Stop a port forward before opening another."));
            }
        };
        Ok((Job::Forward { url, host, port }, replaced))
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
                    if port == 0 {
                        return Err(Refusal::new(Code::Refused, "Port 0 cannot be forwarded."));
                    }
                    let host = host.to_owned();
                    return Ok((Job::Forward { url, host, port }, approval));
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
mod tests;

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
        let url = Url::parse("http://localhost:7723/callback?code=fixture#result").unwrap();
        assert_eq!(loopback(&url), Some(("localhost", 7723)));
        assert_eq!(
            forwarded_url(url, "rex-fixture.localhost", 32101).unwrap().as_str(),
            "http://rex-fixture.localhost:32101/callback?code=fixture#result"
        );
        assert_eq!(loopback(&Url::parse("https://[::1]/").unwrap()), Some(("::1", 443)));
        assert_eq!(loopback(&Url::parse("http://127.0.0.2:80/").unwrap()), Some(("127.0.0.2", 80)));
        assert_eq!(loopback(&Url::parse("http://localhost.example.invalid:7723/").unwrap()), None);
        assert_eq!(loopback(&Url::parse("http://service.localhost.:7723/").unwrap()), Some(("localhost", 7723)));
        assert_eq!(loopback(&Url::parse("http://[::ffff:127.0.0.2]:7723/").unwrap()), Some(("::ffff:7f00:2", 7723)));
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
