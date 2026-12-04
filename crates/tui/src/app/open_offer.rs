//! Reviews links, forwards and file downloads requested by the attached Rex server.

use std::{
    future::pending,
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::Result;

use crossterm::{
    event::{KeyCode, KeyEvent, KeyEventKind},
    style::Color,
};
use serde_json::{Value, json};
use tokio::task::{AbortHandle, JoinHandle};
use url::{Host, Url};

use rex_core::{
    open_request::{
        self, Deadline,
        file::{self, StagedFile},
    },
    server,
    session::create::is_create_unconfirmed,
    tunnel::{self, Forward, PreparedForward},
};

use super::{App, AppMsg, Overlay};
use crate::{
    commands::Command,
    frame::{self, Cell, Frame},
    host,
    input::InputTarget,
    layout::Rect,
    links::{UrlError, http_url, is_server_local, parse_url},
    ui,
};

const LINK_CONTROLS: &str = " c copy to terminal · esc decline ";
const FILE_CONTROLS: &str = " s save file · esc decline ";
const FORWARD_CONTROLS: &str = " f forward · esc decline ";
const OPEN_EXPIRED: Decline = Decline::refused("Open request expired.");
const EXPIRED: Decline = Decline::refused("Link request expired.");
const CANCELLED: Decline = Decline::refused("Link request declined.");
const CONTEXT_CHANGED: Decline = Decline::refused("The Rex connection or session changed.");
const INVALID: Decline = Decline::refused("Invalid or unsafe URL.");
const INVALID_FILE: Decline = Decline::refused("Invalid or unsafe server file URL.");
const FILE_EXPIRED: Decline = Decline::refused("File request expired.");
const FILE_CANCELLED: Decline = Decline::refused("File request declined.");
const FILE_FAILED: Decline = Decline::refused("Could not download the server file.");
const FORWARD_FAILED: Decline = Decline::refused("Could not start the URL forward.");
const FORWARD_CLOSED: Decline = Decline::refused("Rex closed the URL forward.");
const FORWARD_UNCONFIRMED: Decline = Decline::refused("Forward unconfirmed. No local listener was kept.");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Decline {
    code: &'static str,
    message: &'static str,
}

impl Decline {
    const fn refused(message: &'static str) -> Self {
        Self { code: "refused", message }
    }

    const fn unsupported(message: &'static str) -> Self {
        Self { code: "not_supported", message }
    }
}

pub(super) struct Offer {
    id: u64,
    call_id: String,
    connection: u64,
    session: String,
    block: Option<String>,
    deadline: Deadline,
    target: Target,
}

enum Target {
    Link(Url),
    File(FileTarget),
    Forward(ForwardTarget),
}

struct ForwardTarget {
    url: Url,
    host: IpAddr,
    port: u16,
}

struct FileTarget {
    path: String,
    name: String,
    dir: PathBuf,
    url: Url,
}

pub(super) struct OpenWork {
    offer: Offer,
    task: AbortHandle,
}

pub(super) struct OpenReply {
    work: OpenWork,
    ready: Ready,
}

enum Ready {
    Link,
    File(StagedFile),
    Forward(Forward),
}

pub(super) struct OpenTunnel {
    // A decline consumes the offer. The create may still return a block to close.
    offer: Option<Offer>,
    connection: u64,
    task: JoinHandle<Result<Forward>>,
    // A close event can arrive before the create reply identifies the block.
    closed_blocks: Vec<String>,
}

impl OpenTunnel {
    pub(super) async fn next(starting: &mut Option<Self>) -> Result<Forward> {
        match starting {
            Some(starting) => (&mut starting.task).await?,
            None => pending().await,
        }
    }
}

fn visible_path(path: &Path) -> String {
    path.as_os_str().as_encoded_bytes().escape_ascii().to_string()
}

impl Target {
    fn review(&self) -> (&str, &str, &str, Vec<String>) {
        match self {
            Self::Link(url) => (" Review link ", "From the attached Rex server", LINK_CONTROLS, vec![url.to_string()]),
            Self::File(file) => (
                " Review file ",
                "Server file",
                FILE_CONTROLS,
                vec![
                    file.url.to_string(),
                    String::new(),
                    "Save on the machine running rex-tui".into(),
                    visible_path(&file.dir.join(&file.name)),
                    "If the name exists, save with a number.".into(),
                ],
            ),
            Self::Forward(target) => (
                " Review URL forward ",
                "From the attached Rex server",
                FORWARD_CONTROLS,
                vec![
                    target.url.to_string(),
                    String::new(),
                    format!("Dial {} on Rex", std::net::SocketAddr::new(target.host, target.port)),
                    "Listen on 127.0.0.1 where rex-tui runs".into(),
                ],
            ),
        }
    }

    fn expired(&self) -> Decline {
        match self {
            Self::Link(_) | Self::Forward(_) => EXPIRED,
            Self::File(_) => FILE_EXPIRED,
        }
    }

    fn cancelled(&self) -> Decline {
        match self {
            Self::Link(_) | Self::Forward(_) => CANCELLED,
            Self::File(_) => FILE_CANCELLED,
        }
    }
}

fn link_decline(error: UrlError) -> Decline {
    match error {
        UrlError::Invalid => INVALID,
        UrlError::File | UrlError::Scheme => Decline::unsupported("rex-tui can only copy HTTP and HTTPS URLs."),
        UrlError::ServerLocal => Decline::unsupported("Use localhost, a literal IPv4 loopback address or [::1]."),
    }
}

fn link_target(raw: &str, url: Url) -> Result<Target, Decline> {
    if !is_server_local(&url) {
        return Ok(Target::Link(url));
    }
    let unsupported = link_decline(UrlError::ServerLocal);
    let host = match url.host() {
        Some(Host::Domain("localhost")) => Ipv4Addr::LOCALHOST.into(),
        Some(Host::Ipv4(ip)) if ip.is_loopback() => ip.into(),
        Some(Host::Ipv6(ip)) if ip.is_loopback() => ip.into(),
        _ => return Err(unsupported),
    };
    // Reject alternate spellings that the URL parser silently normalizes.
    let authority = raw.split_once("://").unwrap().1.split(['/', '?', '#']).next().unwrap();
    let parsed_host = url.host_str().unwrap();
    if !authority.eq_ignore_ascii_case(parsed_host)
        && !authority.rsplit_once(':').is_some_and(|(host, _)| host.eq_ignore_ascii_case(parsed_host))
    {
        return Err(unsupported);
    }
    let port = url.port_or_known_default().unwrap();
    Ok(Target::Forward(ForwardTarget { url, host, port }))
}

fn file_path(raw: &str, url: &Url) -> Result<String, Decline> {
    // The URL parser can erase dot components or a localhost authority.
    // Review and request the same absolute path that was sent.
    let (_, absolute) = raw.split_once("://").ok_or(INVALID_FILE)?;
    if !absolute.starts_with('/')
        || absolute != url.path()
        || url.host().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(INVALID_FILE);
    }
    let decoded = url.to_file_path().map_err(|_| INVALID_FILE)?;
    let path = decoded.to_str().ok_or(INVALID_FILE)?;
    let relative = path.strip_prefix('/').ok_or(INVALID_FILE)?;
    let name = relative.rsplit('/').next().unwrap_or_default();
    if path.chars().any(char::is_control)
        || path.contains('\\')
        || name.len() > 240
        || relative.split('/').any(|part| matches!(part, "" | "." | ".."))
        || path.bytes().filter(|&ch| ch == b'/').count() != absolute.bytes().filter(|&ch| ch == b'/').count()
    {
        return Err(INVALID_FILE);
    }
    Ok(path.to_owned())
}

impl App {
    pub(super) fn on_open_requested(&mut self, connection: u64, payload: &Value, received_at: Instant) {
        let Some(call_id) = payload["call_id"].as_str().filter(|id| !id.is_empty()) else { return };
        if !self.accepts(connection) {
            return;
        }
        self.check_open_offer();
        let deadline = Deadline::from_payload(payload, received_at);
        match self.plan_open_offer(connection, payload, deadline) {
            Ok((target, block)) => {
                self.open_offer_id += 1;
                self.open_offer = Some(Offer {
                    id: self.open_offer_id,
                    call_id: call_id.to_owned(),
                    connection,
                    session: self.attachment.session().to_owned(),
                    block,
                    deadline,
                    target,
                });
                self.status = None;
                self.dirty = true;
            }
            Err(decline) => self.reply_open_decline(connection, call_id, decline),
        }
    }

    fn plan_open_offer(
        &self,
        connection: u64,
        payload: &Value,
        deadline: Deadline,
    ) -> Result<(Target, Option<String>), Decline> {
        if deadline.check().is_err() {
            return Err(OPEN_EXPIRED);
        }
        let revision = self.attachment.control().connection_info().map_or(0, |info| info.revision);
        if revision < open_request::MIN_REVISION {
            return Err(Decline::unsupported("Open requests require Rex API r25 or newer."));
        }
        let request = open_request::decode(payload, revision)
            .ok_or(Decline::refused("Open requests must come from rex open on the server."))?;
        // SAFETY: getuid reads the process credential and takes no arguments.
        if server::is_local(self.attachment.endpoint()) && request.peer_uid != u64::from(unsafe { libc::getuid() }) {
            return Err(Decline::refused("Run rex open as the user running rex-tui."));
        }
        if !self.open_context_current(connection, request.session.unwrap_or(self.attachment.session()), request.block) {
            return Err(CONTEXT_CHANGED);
        }
        let mut block = request.block.map(str::to_owned);
        let target = match http_url(request.url) {
            Ok(url) => link_target(request.url, url)?,
            Err(UrlError::File) => {
                let url = parse_url(request.url).map_err(link_decline)?;
                let path = file_path(request.url, &url)?;
                block = block.or_else(|| self.focused_block().filter(|block| self.is_terminal(block)));
                if block.is_none() {
                    return Err(Decline::refused("A server file request needs a terminal pane."));
                }
                let name = path.rsplit('/').next().unwrap().into();
                let dir =
                    file::downloads_dir().map_err(|_| Decline::refused("Could not locate the Downloads directory."))?;
                Target::File(FileTarget { path, name, dir, url })
            }
            Err(error) => return Err(link_decline(error)),
        };
        if self.open_offer.is_some()
            || self.open_preparation.is_some()
            || self.open_tunnel.is_some()
            || self.open_reply.is_some()
        {
            return Err(Decline::refused("rex-tui already has an open request to review."));
        }
        Ok((target, block))
    }

    fn open_context_current(&self, connection: u64, session: &str, block: Option<&str>) -> bool {
        self.accepts(connection)
            && self.displayed_connection == Some(connection)
            && self.attachment.session() == session
            && !self.attach_attempts.switch_pending()
            && self.host_picker.is_none()
            && block.is_none_or(|block| self.is_terminal(block))
    }

    fn reply_open_decline(&mut self, connection: u64, call_id: &str, decline: Decline) {
        let payload = json!({"call_id": call_id, "error": {"code": decline.code, "message": decline.message}});
        // Queue the reply ahead of a possible detach. A refusal needs no acknowledgment.
        drop(self.attachment.control().request_on_connection(connection, "client.reply", payload));
        self.status = Some(decline.message.into());
        self.dirty = true;
    }

    pub(super) fn cancel_open(&mut self) {
        if let Some(offer) = self.take_open_offer() {
            self.reply_open_decline(offer.connection, &offer.call_id, offer.target.cancelled());
        }
        if let Some(prep) = &self.open_preparation {
            self.stop_open_preparation(prep.offer.target.cancelled());
        }
        self.stop_open_tunnel(CANCELLED);
        self.stop_open_reply();
    }

    fn stop_open_preparation(&mut self, decline: Decline) {
        if let Some(OpenWork { offer, task }) = self.open_preparation.take() {
            task.abort();
            self.reply_open_decline(offer.connection, &offer.call_id, decline);
        }
    }

    pub(super) fn cancel_open_for_context_change(&mut self) {
        if let Some(offer) = self.take_open_offer() {
            self.reply_open_decline(offer.connection, &offer.call_id, CONTEXT_CHANGED);
        }
        self.stop_open_preparation(CONTEXT_CHANGED);
        self.stop_open_tunnel(CONTEXT_CHANGED);
        self.stop_open_reply();
    }

    fn stop_open_tunnel(&mut self, decline: Decline) {
        if let Some(offer) = self.open_tunnel.as_mut().and_then(|starting| starting.offer.take()) {
            self.reply_open_decline(offer.connection, &offer.call_id, decline);
        }
    }

    fn stop_open_reply(&mut self) {
        if let Some(reply) = self.open_reply.take() {
            reply.work.task.abort();
            if let Ready::Forward(forward) = reply.ready {
                self.retire_forward(reply.work.offer.connection, forward);
                self.clean_retired_forwards();
            }
        }
    }

    pub(super) fn open_pane_closed(&mut self, block: &str) {
        let matches = |offer: &Offer| offer.block.as_deref() == Some(block);
        if self.open_offer.as_ref().is_some_and(matches)
            || self.open_preparation.as_ref().is_some_and(|prep| matches(&prep.offer))
            || self.open_tunnel.as_ref().and_then(|starting| starting.offer.as_ref()).is_some_and(matches)
            || self.open_reply.as_ref().is_some_and(|reply| matches(&reply.work.offer))
        {
            self.cancel_open_for_context_change();
        }
    }

    fn take_open_offer(&mut self) -> Option<Offer> {
        if matches!(self.overlay, Some(Overlay::Open)) {
            self.overlay = None;
            self.dirty = true;
        }
        self.open_offer.take()
    }

    fn open_invalid(&self, offer: &Offer) -> Option<Decline> {
        if offer.deadline.check().is_err() {
            Some(offer.target.expired())
        } else if !self.open_context_current(offer.connection, &offer.session, offer.block.as_deref()) {
            Some(CONTEXT_CHANGED)
        } else {
            None
        }
    }

    pub(super) fn check_open_offer(&mut self) {
        if let Some(decline) = self.open_offer.as_ref().and_then(|offer| self.open_invalid(offer))
            && let Some(offer) = self.take_open_offer()
        {
            self.reply_open_decline(offer.connection, &offer.call_id, decline);
        }
        if let Some(decline) = self.open_preparation.as_ref().and_then(|prep| self.open_invalid(&prep.offer)) {
            self.stop_open_preparation(decline);
        }
        if let Some(decline) = self
            .open_tunnel
            .as_ref()
            .and_then(|starting| starting.offer.as_ref())
            .and_then(|offer| self.open_invalid(offer))
        {
            self.stop_open_tunnel(decline);
        }
        if let Some(decline) = self
            .open_reply
            .as_ref()
            .filter(|reply| matches!(reply.ready, Ready::Forward(_)))
            .and_then(|reply| self.open_invalid(&reply.work.offer))
        {
            // A success reply is already on the wire. Its outcome cannot
            // permit an expired or detached forward to become active.
            self.stop_open_reply();
            self.status = Some(decline.message.into());
            self.dirty = true;
        }
    }

    pub(super) fn open_offer_notice(&self) -> Option<String> {
        if let Some(prep) = &self.open_preparation {
            Some(
                match prep.offer.target {
                    Target::Forward(_) => "Checking port forwarding…",
                    _ => "Downloading server file…",
                }
                .into(),
            )
        } else if self.open_tunnel.as_ref().is_some_and(|starting| starting.offer.is_some()) {
            Some("Starting URL forward…".into())
        } else if let Some(reply) = &self.open_reply {
            Some(match reply.work.offer.target {
                Target::Link(_) => "Waiting for Rex to accept the link reply…".into(),
                Target::File(_) | Target::Forward(_) => "Waiting for Rex to accept the open reply…".into(),
            })
        } else if matches!(self.overlay, Some(Overlay::Open)) {
            None
        } else {
            self.open_offer.as_ref().map(|offer| {
                let kind = match offer.target {
                    Target::Link(_) => "Link",
                    Target::File(_) => "File",
                    Target::Forward(_) => "URL forward",
                };
                format!("{kind} request · {} to review", self.bindings.shortcut(Command::ReviewLink))
            })
        }
    }

    pub(super) fn review_open_offer(&mut self) {
        self.check_open_offer();
        if self.open_offer.is_some() {
            self.drag = None;
            self.overlay = Some(Overlay::Open);
        } else if self.status.is_none() {
            self.status = Some("No open request to review.".into());
        }
    }

    pub(super) fn on_open_key(&mut self, key: KeyEvent, target: InputTarget) {
        self.check_open_offer();
        let Some(offer) = &self.open_offer else { return };
        if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
            return;
        }
        if key.code == KeyCode::Esc {
            self.cancel_open();
            return;
        }
        let confirm = match offer.target {
            Target::Link(_) => KeyCode::Char('c'),
            Target::File(_) => KeyCode::Char('s'),
            Target::Forward(_) => KeyCode::Char('f'),
        };
        let (_, _, _, rows) = offer.target.review();
        if key.code != confirm
            || target != (InputTarget::OpenReview { connection: offer.connection, offer: offer.id })
            || self.painted_input.get() != target
            || review_size(self.pane_area(), &rows).is_none()
        {
            return;
        }
        let offer = self.take_open_offer().unwrap();
        match offer.target {
            Target::Link(_) => self.reply_open_success(offer, Ready::Link),
            Target::File(_) => self.prepare_open_file(offer),
            Target::Forward(_) => self.prepare_open_forward(offer),
        }
    }

    fn prepare_open_forward(&mut self, offer: Offer) {
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        let (id, connection) = (offer.id, offer.connection);
        let task = self.tasks.spawn(async move {
            let result = tunnel::prepare_open(&ctl, connection).await;
            let _ = tx.send(AppMsg::OpenForwardPrepared { id, result });
        });
        self.open_preparation = Some(OpenWork { offer, task });
    }

    pub(super) fn on_open_forward_prepared(&mut self, id: u64, result: Result<PreparedForward>) {
        let Some(OpenWork { offer, .. }) = self.open_preparation.take_if(|prep| prep.offer.id == id) else { return };
        let prepared = match self.open_invalid(&offer).map_or(result.map_err(|_| FORWARD_FAILED), Err) {
            Ok(prepared) => prepared,
            Err(decline) => {
                self.reply_open_decline(offer.connection, &offer.call_id, decline);
                return;
            }
        };
        let Target::Forward(target) = &offer.target else { unreachable!() };
        let (host, port) = (target.host.to_string(), target.port);
        let (ctl, server, session) =
            (self.attachment.control().clone(), self.attachment.endpoint().to_owned(), offer.session.clone());
        let (connection, deadline) = (offer.connection, offer.deadline);
        let task = tokio::spawn(async move {
            deadline.check()?;
            tunnel::start_pinned(&ctl, connection, &server, &session, (&host, port), prepared).await
        });
        self.open_tunnel = Some(OpenTunnel { offer: Some(offer), connection, task, closed_blocks: Vec::new() });
    }

    pub(super) fn open_tunnel_started(&mut self, result: Result<Forward>) {
        let OpenTunnel { offer, connection, closed_blocks, .. } = self.open_tunnel.take().unwrap();
        match result {
            Ok(forward) if closed_blocks.contains(&forward.block) => {
                if let Some(offer) = offer {
                    let decline = self.open_invalid(&offer).unwrap_or(FORWARD_CLOSED);
                    self.reply_open_decline(connection, &offer.call_id, decline);
                }
            }
            Ok(forward) => {
                if let Some(offer) = offer {
                    if let Some(decline) = self.open_invalid(&offer) {
                        self.reply_open_decline(connection, &offer.call_id, decline);
                    } else {
                        self.reply_open_success(offer, Ready::Forward(forward));
                        self.dirty = true;
                        return;
                    }
                }
                self.retire_forward(connection, forward);
                self.clean_retired_forwards();
            }
            Err(error) => {
                let unconfirmed = is_create_unconfirmed(&error);
                if let Some(offer) = offer {
                    let failure = if unconfirmed { FORWARD_UNCONFIRMED } else { FORWARD_FAILED };
                    let decline = self.open_invalid(&offer).unwrap_or(failure);
                    self.reply_open_decline(connection, &offer.call_id, decline);
                }
                if unconfirmed && self.accepts(connection) {
                    self.status = Some(FORWARD_UNCONFIRMED.message.into());
                }
            }
        }
        self.dirty = true;
    }

    pub(super) async fn close_open_tunnel(&mut self) {
        self.stop_open_tunnel(CONTEXT_CHANGED);
        self.stop_open_reply();
        if let Some(OpenTunnel { connection, task, closed_blocks, .. }) = self.open_tunnel.take()
            && let Ok(Ok(forward)) = task.await
            && !closed_blocks.contains(&forward.block)
        {
            self.retire_forward(connection, forward);
        }
    }

    pub(super) fn open_tunnel_block_closed(&mut self, block: &str) {
        if let Some(starting) = &mut self.open_tunnel {
            starting.closed_blocks.push(block.to_owned());
        }
        if let Some(reply) =
            self.open_reply.take_if(|reply| matches!(&reply.ready, Ready::Forward(f) if f.block == block))
        {
            reply.work.task.abort();
            self.status = Some(FORWARD_CLOSED.message.into());
        }
    }

    fn prepare_open_file(&mut self, offer: Offer) {
        let Target::File(file) = &offer.target else { unreachable!() };
        let (path, dir, name) = (file.path.clone(), file.dir.clone(), file.name.clone());
        let block = offer.block.clone().expect("file requests have a terminal pane");
        let (ctl, server, tx) =
            (self.attachment.control().clone(), self.attachment.endpoint().to_owned(), self.msg_tx.clone());
        let session = offer.session.clone();
        let (id, connection, deadline) = (offer.id, offer.connection, offer.deadline);
        let task = self.tasks.spawn(async move {
            let staged = async {
                let ticket = file::start(&ctl, connection, &session, &block, &path, deadline).await?;
                file::stage(ticket, &server, dir, name).await
            };
            let result = tokio::time::timeout(deadline.remaining(Instant::now()), staged)
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = tx.send(AppMsg::OpenStaged { id, result });
        });
        self.open_preparation = Some(OpenWork { offer, task });
    }

    pub(super) fn on_open_staged(&mut self, id: u64, result: Result<StagedFile>) {
        let Some(OpenWork { offer, .. }) = self.open_preparation.take_if(|prep| prep.offer.id == id) else {
            return;
        };
        match self.open_invalid(&offer).map_or(result.map_err(|_| FILE_FAILED), Err) {
            Ok(staged) => self.reply_open_success(offer, Ready::File(staged)),
            Err(decline) => self.reply_open_decline(offer.connection, &offer.call_id, decline),
        }
    }

    fn reply_open_success(&mut self, offer: Offer, ready: Ready) {
        let (id, deadline) = (offer.id, offer.deadline);
        let payload = json!({"call_id": offer.call_id, "result": null});
        let reply = self.attachment.control().request_on_connection(offer.connection, "client.reply", payload);
        let tx = self.msg_tx.clone();
        let task = self.tasks.spawn(async move {
            let accepted =
                tokio::time::timeout(deadline.remaining(Instant::now()), reply).await.is_ok_and(|reply| reply.is_ok());
            let _ = tx.send(AppMsg::OpenAccepted { id, accepted });
        });
        self.open_reply = Some(OpenReply { work: OpenWork { offer, task }, ready });
    }

    pub(super) fn finish_open(&mut self, id: u64, accepted: bool) {
        let Some(OpenReply { work: OpenWork { offer, .. }, ready }) =
            self.open_reply.take_if(|reply| reply.work.offer.id == id)
        else {
            return;
        };
        if let Ready::Forward(forward) = ready {
            if accepted && self.open_invalid(&offer).is_none() {
                let Target::Forward(target) = offer.target else { unreachable!() };
                self.show_open_forward(offer.connection, forward, target.url);
            } else {
                self.retire_forward(offer.connection, forward);
                self.clean_retired_forwards();
                self.status =
                    Some(self.open_invalid(&offer).map_or("Rex did not accept the open reply.", |d| d.message).into());
            }
            return;
        }
        if !self.open_context_current(offer.connection, &offer.session, offer.block.as_deref()) {
            return;
        }
        let message = if offer.deadline.check().is_err() {
            offer.target.expired().message
        } else if !accepted {
            match offer.target {
                Target::Link(_) => "Rex did not accept the link reply.",
                Target::File(_) => "Rex did not accept the open reply.",
                Target::Forward(_) => unreachable!(),
            }
        } else {
            match ready {
                Ready::Link => {
                    let Target::Link(url) = offer.target else { unreachable!() };
                    if host::copy_to_outer_clipboard(url.as_str()).is_err() {
                        "Could not send the URL to the outer terminal."
                    } else {
                        self.clipboard.cancel();
                        "URL sent to the outer terminal clipboard."
                    }
                }
                Ready::File(staged) => match staged.publish() {
                    Ok(path) => {
                        let name = path.file_name().expect("published file has a name");
                        self.status = Some(format!("Saved to Downloads · {}", visible_path(Path::new(name))));
                        return;
                    }
                    Err(_) => "Could not save the file to Downloads.",
                },
                Ready::Forward(_) => unreachable!(),
            }
        };
        self.status = Some(message.into());
    }

    pub(super) fn draw_open_offer(&self, f: &mut Frame, area: Rect) -> Option<u64> {
        if !matches!(self.overlay, Some(Overlay::Open)) {
            return None;
        }
        let offer = self.open_offer.as_ref()?;
        let (title, label, controls, rows) = offer.target.review();
        f.cursor = None;
        let Some((w, h)) = review_size(area, &rows) else {
            let message = match offer.target {
                Target::Link(_) => "Resize to review the link · esc decline",
                Target::File(_) | Target::Forward(_) => "Resize to review the request · esc decline",
            };
            f.put_clipped(area.x, area.y, area.w, message, &Cell::default());
            return None;
        };
        let r = Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h };
        let bg = Color::Rgb { r: 0x20, g: 0x20, b: 0x28 };
        ui::fill(f, r, bg);
        ui::draw_box(f, r, "", &Cell { fg: Color::Cyan, bg, ..Cell::default() });
        f.put_str(r.x + 2, r.y, title, Color::Cyan, bg, frame::BOLD);
        f.put_str(r.x + 2, r.y + 1, label, Color::Grey, bg, 0);
        let width = usize::from(w - 4);
        let mut y = r.y + 3;
        for row in rows {
            if row.is_empty() {
                y += 1;
            }
            // The URL and escaped destination each take one cell per byte.
            for chunk in row.as_bytes().chunks(width) {
                f.put_str(r.x + 2, y, std::str::from_utf8(chunk).unwrap(), Color::White, bg, 0);
                y += 1;
            }
        }
        f.put_clipped(r.x + 2, r.y + h - 1, w - 4, controls, &Cell { fg: Color::Grey, bg, ..Cell::default() });
        Some(offer.id)
    }
}

fn review_size(area: Rect, rows: &[String]) -> Option<(u16, u16)> {
    let w = area.w.min(96);
    if w < 40 {
        return None;
    }
    let h = rows.iter().map(|row| row.len().div_ceil(usize::from(w - 4)).max(1)).sum::<usize>() + 5;
    (h <= usize::from(area.h)).then_some((w, h as u16))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crossterm::event::KeyModifiers;
    use rex_core::control::{Control, Event};

    use super::*;
    use crate::app::{Inbox, terminal_key_tests::type_bytes, test_peer::Peer, workspace};

    fn link(raw: &str) -> Result<Url, Decline> {
        crate::links::web_url(raw).map_err(link_decline)
    }

    #[test]
    fn validates_the_copyable_url_and_rejects_unsafe_spellings() {
        let url = link("HTTPS://EXAMPLE.INVALID/a%20b?q=%1B%5D#step").unwrap();
        assert_eq!(url.as_str(), "https://example.invalid/a%20b?q=%1B%5D#step");
        assert!(link("https://localhost.example.invalid/").is_ok());
        for raw in [
            "https:///",
            "https:///example.invalid",
            "https://example.invalid:/",
            "https://example.invalid:65536/",
            "https://example.invalid:0/",
            "https://user@example.invalid",
            "https://@example.invalid",
            "https://example.invalid/%zz",
            "https://example.invalid/%",
            "https://example.invalid/a b",
            "https://example.invalid/\x1b]52;c;fake\x07",
            "https://example.invalid/\u{202e}",
            "https://example.invalid\\@other.invalid",
        ] {
            assert_eq!(link(raw), Err(INVALID), "{raw:?}");
        }
        let oversized = format!("https://example.invalid/{}", "x".repeat(crate::links::MAX_URL_BYTES));
        assert_eq!(link(&oversized), Err(INVALID));
        for raw in ["mailto:fixture@example.invalid", "javascript:void(0)"] {
            assert_eq!(link(raw).unwrap_err().code, "not_supported");
        }
    }

    #[test]
    fn only_unambiguous_loopback_urls_offer_a_forward() {
        for (raw, host, port) in [
            ("http://LocalHost:8100/", "127.0.0.1", 8100),
            ("https://127.0.0.2/a?b#c", "127.0.0.2", 443),
            ("http://[::1]/", "::1", 80),
        ] {
            let Target::Forward(target) = link_target(raw, http_url(raw).unwrap()).unwrap() else {
                panic!("loopback URL offered as a direct link");
            };
            assert_eq!(target.host.to_string(), host);
            assert_eq!(target.port, port);
        }
        for raw in [
            "https://dev.LocalHost./",
            "http://localhost./",
            "http://%6cocalhost/",
            "http://127.1/",
            "http://0x7f000001/",
            "http://0.0.0.0/",
            "http://[::]/",
            "http://[::ffff:127.0.0.1]/",
        ] {
            let result = link_target(raw, http_url(raw).unwrap());
            assert!(matches!(result, Err(Decline { code: "not_supported", .. })), "{raw}");
        }
    }

    #[test]
    fn accepts_only_unambiguous_absolute_file_paths() {
        let path = |raw| file_path(raw, &parse_url(raw).map_err(link_decline)?);
        assert_eq!(path("file:///fixture/build%20report.txt").unwrap(), "/fixture/build report.txt");
        for raw in [
            "file:/fixture/report.txt",
            "file://localhost/fixture/report.txt",
            "file://other.invalid/fixture/report.txt",
            "file:///fixture/report.txt?q=1",
            "file:///fixture/report.txt#section",
            "file:///fixture/",
            "file:////fixture/report.txt",
            "file:///fixture/../report.txt",
            "file:///fixture/%2e%2E/report.txt",
            "file:///fixture/%2Freport.txt",
            "file:///fixture/%5Creport.txt",
            "file:///fixture/report%00.txt",
            "file:///fixture/report%1B.txt",
            "file:///fixture/report%ff.txt",
        ] {
            assert!(path(raw).is_err(), "{raw}");
        }
    }

    async fn setup(revision: u64) -> (App, Inbox, Peer) {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, peer) =
            tokio::join!(Control::connect_as(&endpoint, "rex-tui"), Peer::accept(&listener, revision, false));
        let (ctl, _events) = connected.unwrap();
        let view = json!({"session_id":"s", "revision":1, "windows":[]});
        let (mut app, inbox) = workspace(endpoint, ctl, "s".into(), (1, view), (80, 24));
        app.render_to(&mut Vec::new()).unwrap();
        (app, inbox, peer)
    }

    fn request(app: &mut App, call_id: &str, url: &str, received_at: Instant) {
        let principal = json!({"kind": "peer", "transport": "unix", "uid": 1001});
        request_from(app, call_id, url, principal, received_at);
    }

    fn request_from(app: &mut App, call_id: &str, url: &str, principal: Value, received_at: Instant) {
        let event = json!({"type": "client_perform_requested", "payload": {
            "action": open_request::ACTION, "args": {"url": url},
            "call_id": call_id, "session_id": "s", "origin": "cli",
            "requester": {"info": {"kind": "cli", "name": "rex"}, "principal": principal}
        }});
        app.on_control(Event::Server { connection: 1, seq: 1, event, received_at });
    }

    fn copy_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE)
    }

    async fn wire_reply(peer: &mut Peer, call_id: &str) -> Value {
        let reply = tokio::time::timeout(Duration::from_secs(1), peer.next()).await.unwrap();
        assert_eq!(reply["method"], "client.reply");
        assert_eq!(reply["payload"]["call_id"], call_id);
        reply
    }

    async fn no_reply(peer: &mut Peer) {
        assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
    }

    const LOOPBACK: &str = "http://127.0.0.2:8080/check?q=a%20b#part";

    fn forward_key() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)
    }

    async fn start_forward(app: &mut App, inbox: &mut Inbox, peer: &mut Peer, id: &str) -> Value {
        request(app, id, LOOPBACK, Instant::now());
        let stale = app.painted_input.get();
        app.review_open_offer();
        app.render_to(&mut Vec::new()).unwrap();
        app.on_open_key(forward_key(), stale);
        no_reply(peer).await;
        app.on_open_key(forward_key(), app.painted_input.get());
        let list = peer.next().await;
        assert_eq!(list["method"], "block_creator.list");
        peer.answer(&list, json!({"creators": [{"flavors": [{"flavor": tunnel::DIAL}]}]})).await;
        app.on_msg(inbox.messages.recv().await.unwrap());
        let create = peer.next().await;
        assert_eq!(create["method"], "session.new_block");
        assert_eq!(create["payload"]["options"]["host"], "127.0.0.2");
        assert_eq!(create["payload"]["options"]["port"], 8080);
        assert!(create["payload"]["options"]["client_address"].as_str().unwrap().starts_with("127.0.0.1:"));
        create
    }

    async fn acknowledge_create(app: &mut App, peer: &mut Peer, create: &Value) {
        peer.answer(create, json!({"block_id":"dial"})).await;
        let result = OpenTunnel::next(&mut app.open_tunnel).await;
        app.open_tunnel_started(result);
    }

    async fn assert_forward_closed(peer: &mut Peer, create: &Value) {
        let close = peer.next().await;
        assert_eq!(close["method"], "block.close");
        assert_eq!(close["payload"], json!({"session_id":"s", "block_id":"dial"}));
        peer.answer(&close, json!({})).await;
        let local = create["payload"]["options"]["client_address"].as_str().unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while tokio::net::TcpStream::connect(local).await.is_ok() {
            assert!(tokio::time::Instant::now() < deadline, "forward still listening");
            tokio::task::yield_now().await;
        }
        no_reply(peer).await;
    }

    #[tokio::test]
    async fn paired_device_gets_one_refusal_and_no_open_offer() {
        let (mut app, _, mut peer) = setup(30).await;
        let principal = json!({"kind": "paired_device", "transport": "pairing", "uid": 1001});
        request_from(&mut app, "paired", LOOPBACK, principal, Instant::now());
        assert_eq!(wire_reply(&mut peer, "paired").await["payload"]["error"]["code"], "refused");
        assert!(app.open_offer.is_none());
        app.review_open_offer();
        assert!(app.overlay.is_none());
        no_reply(&mut peer).await;
    }

    #[tokio::test]
    async fn loopback_decline_and_stale_requests_do_not_create_forwards() {
        let (mut app, _, mut peer) = setup(27).await;
        request(&mut app, "decline", LOOPBACK, Instant::now());
        app.review_open_offer();
        app.on_open_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), app.painted_input.get());
        assert_eq!(wire_reply(&mut peer, "decline").await["payload"]["error"]["message"], CANCELLED.message);
        request(&mut app, "late", LOOPBACK, Instant::now() - Duration::from_secs(11));
        assert_eq!(wire_reply(&mut peer, "late").await["payload"]["error"]["message"], OPEN_EXPIRED.message);
        assert!(app.open_offer.is_none());
        no_reply(&mut peer).await;
    }

    #[tokio::test]
    async fn late_create_is_closed_after_expiry_or_attachment_change() {
        for expired in [true, false] {
            let (mut app, mut inbox, mut peer) = setup(27).await;
            let create = start_forward(&mut app, &mut inbox, &mut peer, "forward").await;
            let decline = if expired {
                app.open_tunnel.as_mut().unwrap().offer.as_mut().unwrap().deadline =
                    Deadline::from_payload(&json!({"timeout_ms":0}), Instant::now());
                app.check_open_offer();
                EXPIRED
            } else {
                app.show_session(1, 2, "next".into(), json!({"session_id":"next", "revision": 1, "windows": []}));
                CONTEXT_CHANGED
            };
            assert_eq!(wire_reply(&mut peer, "forward").await["payload"]["error"]["message"], decline.message);
            if !expired {
                let detach = peer.next().await;
                assert_eq!(detach["method"], "session.detach");
                peer.answer(&detach, json!({})).await;
            }
            acknowledge_create(&mut app, &mut peer, &create).await;
            assert_forward_closed(&mut peer, &create).await;
            assert!(app.overlay.is_none());
        }
    }

    #[tokio::test]
    async fn expiry_while_waiting_for_acceptance_closes_the_forward_without_a_second_reply() {
        let (mut app, mut inbox, mut peer) = setup(27).await;
        let create = start_forward(&mut app, &mut inbox, &mut peer, "forward").await;
        acknowledge_create(&mut app, &mut peer, &create).await;
        let reply = wire_reply(&mut peer, "forward").await;
        assert_eq!(reply["payload"], json!({"call_id":"forward", "result":null}));
        // The reserved port cannot relay any bytes before Rex accepts the reply.
        let local = create["payload"]["options"]["client_address"].as_str().unwrap();
        let _probe = tokio::net::TcpStream::connect(local).await.unwrap();
        no_reply(&mut peer).await;
        app.open_reply.as_mut().unwrap().work.offer.deadline =
            Deadline::from_payload(&json!({"timeout_ms":0}), Instant::now());
        app.check_open_offer();
        peer.answer(&reply, json!({})).await;
        assert_forward_closed(&mut peer, &create).await;
        assert!(app.overlay.is_none());
    }

    #[tokio::test]
    async fn block_closed_before_create_reply_declines_the_forward() {
        let (mut app, mut inbox, mut peer) = setup(27).await;
        let create = start_forward(&mut app, &mut inbox, &mut peer, "forward").await;
        app.forward_block_closed("dial");
        acknowledge_create(&mut app, &mut peer, &create).await;
        assert_eq!(wire_reply(&mut peer, "forward").await["payload"]["error"]["message"], FORWARD_CLOSED.message);
        assert!(app.open_reply.is_none());
        assert!(app.overlay.is_none());
        no_reply(&mut peer).await;
    }

    #[tokio::test]
    async fn decline_and_expiry_each_send_one_reply() {
        let (mut app, _, mut peer) = setup(27).await;
        request(&mut app, "1", "https://example.invalid/", Instant::now());
        app.review_open_offer();
        app.on_open_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), app.painted_input.get());
        assert_eq!(wire_reply(&mut peer, "1").await["payload"]["error"]["message"], CANCELLED.message);
        app.on_open_key(copy_key(), app.painted_input.get());
        app.check_open_offer();

        // The relative timeout starts when the control reader got the event.
        request(&mut app, "2", "https://example.invalid/", Instant::now() - Duration::from_secs(11));
        assert_eq!(wire_reply(&mut peer, "2").await["payload"]["error"]["message"], OPEN_EXPIRED.message);
        assert!(app.open_offer.is_none());
        no_reply(&mut peer).await;
    }

    #[tokio::test]
    async fn copying_requires_the_full_review_paint_and_a_server_reply() {
        let (mut app, mut inbox, mut peer) = setup(25).await;
        app.host_key_events = true;
        request(&mut app, "1", "https://example.invalid/", Instant::now());
        let before = app.painted_input.get();
        type_bytes(&mut app, b"\x1b[93;5u\x1b[93;5:3u\x1b[98u\x1b[98;1:3u");
        assert!(matches!(app.overlay, Some(Overlay::Open)));
        app.on_resize(25, 10);
        app.render_to(&mut Vec::new()).unwrap();
        assert!(matches!(app.painted_input.get(), InputTarget::Layout { connection: 1, .. }));
        type_bytes(&mut app, b"\x1b[99u");
        app.on_resize(80, 24);
        app.render_to(&mut Vec::new()).unwrap();
        assert!(matches!(app.painted_input.get(), InputTarget::OpenReview { .. }));
        app.on_key(copy_key(), &Default::default(), before);
        type_bytes(&mut app, b"\x1b[99;1:2u\x1b[99;1:3u");
        no_reply(&mut peer).await;

        let seen = app.painted_input.get();
        type_bytes(&mut app, b"\x1b[99u\x1b[99;1:2u\x1b[99;1:3u");
        app.on_open_key(copy_key(), seen);
        let reply = wire_reply(&mut peer, "1").await;
        assert_eq!(reply["payload"], json!({"call_id": "1", "result": null}));
        assert!(inbox.messages.try_recv().is_err(), "copy cannot run before acknowledgment");
        request(&mut app, "2", "https://example.invalid/other", Instant::now());
        assert_eq!(wire_reply(&mut peer, "2").await["payload"]["error"]["code"], "refused");
        assert!(app.open_offer.is_none());
        peer.answer(&reply, json!({})).await;
        let msg = tokio::time::timeout(Duration::from_secs(1), inbox.messages.recv()).await.unwrap().unwrap();
        assert!(matches!(msg, AppMsg::OpenAccepted { accepted: true, .. }));
        app.attachment.show_opened(1, "next".into(), json!({"session_id":"next"}));
        app.status = None;
        app.on_msg(msg);
        assert!(app.status.is_none(), "an acknowledged URL must not copy in a different session");
        no_reply(&mut peer).await;
    }

    #[tokio::test]
    async fn file_confirmation_is_fresh_and_download_failure_replies_once() {
        let (mut app, mut inbox, mut peer) = setup(25).await;
        app.on_view(1, json!({"revision":1, "active_window_id":"w", "windows":[{
            "window_id":"w", "focused_block_id":"b", "layers":[{"blocks":[
                {"block_id":"b","creator_name":"com.superlogical.terminal","flavor":"com.superlogical.terminal.shell","owner":"fixture"}
            ]}]
        }]}));
        crate::app::tests::answer_program_status(&mut peer, "s", &["b"]).await;
        let sampled = tokio::time::timeout(Duration::from_secs(2), inbox.messages.recv()).await.unwrap().unwrap();
        assert!(matches!(&sampled, AppMsg::ProgramStatus { connection: 1, block, .. } if block == "b"));
        app.on_msg(sampled);
        let url = "file:///fixture/build%20report.txt";
        let save = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
        let stale = app.painted_input.get();

        request(&mut app, "declined", url, Instant::now());
        app.review_open_offer();
        app.on_open_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), stale);
        assert_eq!(wire_reply(&mut peer, "declined").await["payload"]["error"]["message"], FILE_CANCELLED.message);

        request(&mut app, "expired", url, Instant::now());
        app.open_offer.as_mut().unwrap().deadline = Deadline::from_payload(&json!({"timeout_ms":0}), Instant::now());
        app.review_open_offer();
        assert_eq!(wire_reply(&mut peer, "expired").await["payload"]["error"]["message"], FILE_EXPIRED.message);

        request(&mut app, "save", url, Instant::now());
        app.review_open_offer();
        app.on_open_key(save, stale);
        app.render_to(&mut Vec::new()).unwrap();
        app.on_open_key(save, stale);
        no_reply(&mut peer).await;

        let painted = app.painted_input.get();
        app.on_open_key(save, painted);
        let download = tokio::time::timeout(Duration::from_secs(1), peer.next()).await.unwrap();
        assert_eq!(download["method"], "com.superlogical.terminal.download_begin");
        assert_eq!(download["payload"]["block_id"], "b");
        assert_eq!(download["payload"]["args"]["path"], "/fixture/build report.txt");
        peer.answer(&download, json!({"size": 104857601, "ticket": "unused"})).await;
        let msg = tokio::time::timeout(Duration::from_secs(1), inbox.messages.recv()).await.unwrap().unwrap();
        app.on_msg(msg);
        assert_eq!(wire_reply(&mut peer, "save").await["payload"]["error"]["message"], FILE_FAILED.message);
        app.on_open_key(save, painted);
        no_reply(&mut peer).await;

        request(&mut app, "removed", url, Instant::now());
        app.review_open_offer();
        app.render_to(&mut Vec::new()).unwrap();
        app.on_open_key(save, app.painted_input.get());
        let download = tokio::time::timeout(Duration::from_secs(1), peer.next()).await.unwrap();
        assert_eq!(download["method"], "com.superlogical.terminal.download_begin");
        app.open_pane_closed("b");
        assert_eq!(wire_reply(&mut peer, "removed").await["payload"]["error"]["message"], CONTEXT_CHANGED.message);
        assert!(app.open_preparation.is_none());
        app.on_open_staged(app.open_offer_id, Err(anyhow::anyhow!("late download result")));
        no_reply(&mut peer).await;
    }

    #[tokio::test]
    async fn unsupported_revision_and_targets_reply_without_a_review() {
        for (revision, raw, expected_code) in [
            (24, "https://example.invalid/", "not_supported"),
            (27, "http://127.1:8080/", "not_supported"),
            (27, "http://0.0.0.0:8080/", "not_supported"),
            (27, "http://user@127.0.0.1:8080/", "refused"),
            (24, LOOPBACK, "not_supported"),
            (24, "file:///fixture/report.txt", "not_supported"),
            (27, "file:///fixture/report.txt", "refused"),
            (27, "https:///example.invalid/", "refused"),
        ] {
            let (mut app, _, mut peer) = setup(revision).await;
            request(&mut app, "1", raw, Instant::now());
            assert_eq!(wire_reply(&mut peer, "1").await["payload"]["error"]["code"], expected_code);
            assert!(app.open_offer.is_none());
            no_reply(&mut peer).await;
        }
    }
}
