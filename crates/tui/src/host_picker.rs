use std::{
    future::{Future, pending},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use crossterm::{
    event::{KeyCode, KeyEvent, KeyModifiers},
    style::Color,
};
use rex_core::{
    control::{self, Control, Event, ProbeError, dropped::SnapshotRecovery},
    session::{
        SessionEntry, SessionList, attach_on_connection, bootstrap_session_list, list_sessions_on_connection,
        read_exact_host_view,
    },
    ssh::{SshError, SshProblem},
};
use tokio::sync::mpsc;

use crate::{
    frame::{self, Cell, Frame},
    layout::Rect,
    saved_hosts::{self, Host},
    ui,
};

type Transport = (Control, mpsc::UnboundedReceiver<Event>);

#[derive(Clone, Default)]
pub struct RetiredControls(Arc<Mutex<Vec<Control>>>);

impl RetiredControls {
    pub fn close(&self, ctl: Control) {
        ctl.close();
        self.0.lock().unwrap().push(ctl);
    }

    pub async fn wait(&self) {
        let controls = std::mem::take(&mut *self.0.lock().unwrap());
        // Let close frames release the attachments before ending SSH forwards.
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            for ctl in controls {
                ctl.wait_closed().await;
            }
        })
        .await;
    }
}

pub struct Candidate {
    transport: Option<Transport>,
    retired: RetiredControls,
    connection: u64,
}

impl Candidate {
    fn ctl(&self) -> &Control {
        &self.transport.as_ref().unwrap().0
    }

    pub fn take(mut self) -> (Control, mpsc::UnboundedReceiver<Event>, u64) {
        let (ctl, events) = self.transport.take().unwrap();
        (ctl, events, self.connection)
    }

    fn confirm(&mut self, session_id: &str) -> Result<Vec<Event>, &'static str> {
        let (ctl, events) = self.transport.as_mut().unwrap();
        // The server events and the read reply use different channels.
        // Apply destruction already observed before exposing the candidate.
        let early: Vec<_> = (0..events.len()).filter_map(|_| events.try_recv().ok()).collect();
        if early.iter().any(|ev| {
            matches!(ev, Event::Server { event, .. }
            if event["type"] == "session_destroyed" && event["payload"]["session_id"] == session_id)
        }) {
            return Err("The selected session closed");
        }
        if !ctl.is_up() || ctl.connection() != self.connection {
            return Err("Connection changed");
        }
        Ok(early)
    }
}

impl Drop for Candidate {
    fn drop(&mut self) {
        if let Some((ctl, _)) = self.transport.take() {
            self.retired.close(ctl);
        }
    }
}

pub struct Destination {
    pub host: Host,
    pub candidate: Candidate,
    pub session_id: String,
    pub view: serde_json::Value,
    pub early_events: Vec<Event>,
}

type InventoryRead = Pin<Box<dyn Future<Output = anyhow::Result<(Vec<SessionEntry>, u64)>> + Send>>;

pub struct Inventory {
    list: SessionList,
    repair: SnapshotRecovery,
    pending: Option<InventoryRead>,
}

impl Inventory {
    fn new(entries: Vec<SessionEntry>, seq: u64) -> Self {
        let mut list = SessionList::default();
        list.load(entries, seq, list.epoch());
        Self { list, repair: SnapshotRecovery::new(seq), pending: None }
    }

    async fn changed(&mut self, candidate: &mut Candidate) -> bool {
        let connection = candidate.connection;
        let (ctl, events) = candidate.transport.as_mut().unwrap();
        loop {
            if self.repair.begin() {
                let ctl = ctl.clone();
                self.pending = Some(Box::pin(async move { list_sessions_on_connection(&ctl, connection).await }));
            }
            tokio::select! {
                biased;
                event = events.recv() => {
                    let Some(Event::Server { connection: source, seq, event, .. }) = event else { return false };
                    if source == connection {
                        self.repair.note_session_list(seq, &event);
                        if self.list.apply(seq, &event) {
                            return true;
                        }
                    }
                }
                reply = async { match &mut self.pending { Some(read) => read.await.ok(), None => pending().await } } => {
                    self.pending = None;
                    if self.repair.finish(reply.as_ref().map(|(_, seq)| *seq)) && let Some((entries, seq)) = reply {
                        return self.list.load(entries, seq, self.list.epoch());
                    }
                }
            }
        }
    }
}

enum Page {
    Hosts,
    Loading,
    Sessions { inventory: Box<Inventory>, selected: usize, candidate: Candidate },
    Opening,
    Recovery(String),
    InvalidAddress(rex_core::server::AddressRefusal),
    InvalidConfig(String),
}

pub enum Step {
    Stay,
    Close,
    CurrentSessions,
}

pub enum Reply {
    Sessions(Candidate, Inventory),
    InventoryChanged,
    Attached(Candidate, String, serde_json::Value),
    Failed(String),
}

pub struct HostPicker {
    hosts: Vec<Host>,
    retired: RetiredControls,
    selected: usize,
    page: Page,
    painted: bool,
    work: Option<Pin<Box<dyn Future<Output = Reply> + Send>>>,
}

impl HostPicker {
    pub fn open(launch: &str, current: &str, retired: RetiredControls) -> Self {
        match saved_hosts::load(launch) {
            Ok(hosts) => {
                let selected =
                    hosts.iter().position(|host| saved_hosts::same_address(&host.address, current)).unwrap_or(0);
                Self { hosts, retired, selected, page: Page::Hosts, painted: false, work: None }
            }
            Err(error) => Self {
                hosts: Vec::new(),
                retired,
                selected: 0,
                page: Page::InvalidConfig(format!("{error:#}")),
                painted: false,
                work: None,
            },
        }
    }

    #[cfg(test)]
    pub(crate) fn with_fixture_hosts(hosts: Vec<Host>, retired: RetiredControls) -> Self {
        Self { hosts, retired, selected: 0, page: Page::Hosts, painted: false, work: None }
    }

    pub fn pending_address(&self) -> Option<&str> {
        matches!(self.page, Page::Loading | Page::Sessions { .. } | Page::Opening)
            .then(|| self.hosts[self.selected].address.as_str())
    }

    pub async fn next(picker: &mut Option<Self>) -> Reply {
        if let Some(picker) = picker {
            if let Some(work) = &mut picker.work {
                return work.await;
            }
            if let Page::Sessions { candidate, inventory, selected } = &mut picker.page {
                let selected_id = inventory.list.entries.get(*selected).map(|entry| entry.id.clone());
                if inventory.changed(candidate).await {
                    *selected = selected_id
                        .and_then(|id| inventory.list.position(&id))
                        .unwrap_or_else(|| (*selected).min(inventory.list.entries.len().saturating_sub(1)));
                    return Reply::InventoryChanged;
                }
                return Reply::Failed("Connection lost".into());
            }
        }
        pending().await
    }

    pub fn complete(&mut self, reply: Reply) -> Option<Destination> {
        self.work = None;
        self.painted = false;
        self.page = match reply {
            Reply::Sessions(candidate, inventory) => {
                Page::Sessions { inventory: Box::new(inventory), selected: 0, candidate }
            }
            Reply::InventoryChanged => return None,
            Reply::Attached(mut candidate, session_id, view) => match candidate.confirm(&session_id) {
                Ok(early_events) => {
                    return Some(Destination {
                        host: self.hosts[self.selected].clone(),
                        candidate,
                        session_id,
                        view,
                        early_events,
                    });
                }
                Err(reason) => Page::Recovery(reason.into()),
            },
            Reply::Failed(reason) => Page::Recovery(reason),
        };
        None
    }

    pub fn key(&mut self, key: KeyEvent, current: &str) -> Step {
        if key.code == KeyCode::Char('q')
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            return Step::Close;
        }
        if key.code == KeyCode::Esc {
            if matches!(self.page, Page::Hosts | Page::InvalidConfig(_)) {
                return Step::Close;
            }
            self.work = None;
            self.page = Page::Hosts;
            self.painted = false;
            return Step::Stay;
        }
        if !self.painted {
            return Step::Stay;
        }
        match &mut self.page {
            Page::Hosts => {
                move_selection(&mut self.selected, self.hosts.len(), key.code);
                if key.code == KeyCode::Enter {
                    if saved_hosts::same_address(&self.hosts[self.selected].address, current) {
                        return Step::CurrentSessions;
                    }
                    self.load_sessions();
                }
            }
            Page::Sessions { inventory, selected, .. } => {
                let list = &inventory.list.entries;
                move_selection(selected, list.len(), key.code);
                if key.code == KeyCode::Enter
                    && let Some(session) = list.get(*selected)
                {
                    let id = session.id.clone();
                    let Page::Sessions { candidate, .. } = std::mem::replace(&mut self.page, Page::Opening) else {
                        unreachable!()
                    };
                    self.painted = false;
                    self.work = Some(Box::pin(open_session(candidate, id)));
                }
            }
            Page::Recovery(_) if key.code == KeyCode::Char('r') => self.load_sessions(),
            _ => {}
        }
        Step::Stay
    }

    fn load_sessions(&mut self) {
        self.painted = false;
        let host = &self.hosts[self.selected];
        if let Some(refusal) = host.address_refusal() {
            self.page = Page::InvalidAddress(refusal);
            return;
        }
        self.page = Page::Loading;
        self.work = Some(Box::pin(load_sessions(host.address.clone(), self.retired.clone())));
    }

    pub fn mark_painted(&mut self, visible: bool) {
        self.painted = visible;
    }

    pub fn draw(
        &self,
        frame: &mut Frame,
        area: Rect,
        current: &str,
        fallback: Option<rex_core::server::BareHostFallback>,
    ) {
        if let Page::InvalidConfig(reason) = &self.page {
            draw_notice(frame, area, "Saved hosts", reason, "esc close");
            return;
        }
        let host = &self.hosts[self.selected];
        match &self.page {
            Page::Hosts => draw_rows(
                frame,
                area,
                "Saved hosts",
                "enter sessions · esc close",
                self.selected,
                self.hosts.len(),
                |i| {
                    let host = &self.hosts[i];
                    if host.address_refusal().is_some() {
                        return format!("{}  Invalid address", host.name);
                    }
                    let is_current = saved_hosts::same_address(&host.address, current);
                    let attached = if is_current { " (current)" } else { "" };
                    let resolved = if is_current {
                        use rex_core::server::BareHostFallback;
                        match fallback {
                            Some(BareHostFallback::Https) => " · HTTPS, port 7297",
                            Some(BareHostFallback::Http { .. }) => " · HTTP, port 7297",
                            None => "",
                        }
                    } else {
                        ""
                    };
                    format!("{}{attached}  {}{resolved}", host.name, safe_text(&host.address))
                },
            ),
            Page::Sessions { inventory, selected, .. } if !inventory.list.entries.is_empty() => {
                let list = &inventory.list.entries;
                draw_rows(
                    frame,
                    area,
                    &format!("{} sessions", host.name),
                    "enter switch · esc hosts",
                    *selected,
                    list.len(),
                    |i| {
                        let session = &list[i];
                        format!("{}  {}", safe_text(&session.label), safe_text(&session.id))
                    },
                );
            }
            Page::Sessions { .. } => draw_notice(frame, area, &host.name, "No sessions on this host", "esc hosts"),
            Page::Loading => draw_notice(frame, area, &host.name, "Loading sessions…", "esc cancel"),
            Page::Opening => draw_notice(frame, area, &host.name, "Opening selected session…", "esc cancel"),
            Page::Recovery(reason) => draw_notice(frame, area, &host.name, reason, "r retry list · esc hosts"),
            Page::InvalidAddress(refusal) => draw_notice_lines(
                frame,
                area,
                "Invalid address",
                &[refusal.message(), "Edit this host in rex-tui/hosts.json."],
                "esc hosts",
            ),
            Page::InvalidConfig(_) => unreachable!(),
        }
    }
}

fn move_selection(selected: &mut usize, len: usize, key: KeyCode) {
    match key {
        KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => *selected = (*selected + 1).min(len.saturating_sub(1)),
        _ => {}
    }
}

async fn load_sessions(address: String, retired: RetiredControls) -> Reply {
    let transport = match Control::connect(&address).await {
        Ok(transport) => transport,
        Err(error) => return Reply::Failed(connect_failure(&error).into()),
    };
    let connection = transport.0.connection();
    let candidate = Candidate { transport: Some(transport), connection, retired };
    match bootstrap_session_list(candidate.ctl(), connection).await {
        Ok((list, seq)) => Reply::Sessions(candidate, Inventory::new(list, seq)),
        Err(error) => {
            let kind = control::classify_probe_error(&error);
            Reply::Failed(if kind == ProbeError::Unavailable { "Could not list sessions" } else { kind.label() }.into())
        }
    }
}

async fn open_session(candidate: Candidate, session_id: String) -> Reply {
    let ctl = candidate.ctl();
    let connection = candidate.connection;
    if let Err(error) = attach_on_connection(ctl, connection, &session_id).await {
        let reason = if control::is_outcome_unknown(&error) {
            "Session attach was not confirmed"
        } else {
            "Could not open the selected session"
        };
        return Reply::Failed(reason.into());
    }
    match read_exact_host_view(ctl, connection, &session_id).await {
        Ok(view) => Reply::Attached(candidate, session_id, view),
        Err(_) => Reply::Failed("Could not verify the selected session".into()),
    }
}

fn connect_failure(error: &anyhow::Error) -> &'static str {
    if let Some(error) = error.downcast_ref::<SshError>() {
        match error.problem {
            SshProblem::UnknownHostKey => return "Unknown SSH host key. Verify it in OpenSSH first.",
            SshProblem::ChangedHostKey => return "SSH host key changed. Verify it before reconnecting.",
            SshProblem::RevokedHostKey => return "SSH host key revoked",
            _ => {}
        }
    }
    control::classify_probe_error(error).label()
}

fn safe_text(text: &str) -> String {
    text.replace(char::is_control, " ")
}

const BG: Color = Color::Rgb { r: 0x20, g: 0x20, b: 0x28 };

fn panel(frame: &mut Frame, area: Rect, title: &str, footer: &str, rows: usize) -> Option<Rect> {
    let w = area.w.min(76);
    let h = (rows.min(usize::from(area.h.saturating_sub(2))) as u16 + 2).min(area.h);
    if w < 10 || h < 3 {
        return None;
    }
    let rect = Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h };
    ui::fill(frame, rect, BG);
    ui::draw_box(frame, rect, "", &Cell { fg: Color::Cyan, bg: BG, ..Cell::default() });
    frame.put_clipped(
        rect.x + 2,
        rect.y,
        w - 4,
        &format!(" {title} "),
        &Cell { fg: Color::Cyan, bg: BG, attrs: frame::BOLD, ..Cell::default() },
    );
    frame.put_clipped(
        rect.x + 2,
        rect.y + h - 1,
        w - 4,
        &format!(" {footer} "),
        &Cell { fg: Color::Grey, bg: BG, ..Cell::default() },
    );
    frame.cursor = None;
    Some(Rect { x: rect.x + 1, y: rect.y + 1, w: w - 2, h: h - 2 })
}

fn draw_rows(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    footer: &str,
    selected: usize,
    len: usize,
    text: impl Fn(usize) -> String,
) {
    let Some(body) = panel(frame, area, title, footer, len) else { return };
    let start = (selected + 1).saturating_sub(usize::from(body.h));
    for (row, i) in (start..len).take(body.h.into()).enumerate() {
        let y = body.y + row as u16;
        let (fg, bg) = if i == selected { (Color::Black, Color::Cyan) } else { (Color::White, BG) };
        ui::fill(frame, Rect { x: body.x, y, w: body.w, h: 1 }, bg);
        let style = Cell { fg, bg, ..Cell::default() };
        if i == selected {
            frame.put_clipped(body.x + 1, y, 1, "›", &style);
        }
        frame.put_clipped(body.x + 3, y, body.w - 4, &text(i), &style);
    }
}

fn draw_notice(frame: &mut Frame, area: Rect, title: &str, reason: &str, footer: &str) {
    draw_notice_lines(frame, area, title, &[reason], footer);
}

fn draw_notice_lines(frame: &mut Frame, area: Rect, title: &str, lines: &[&str], footer: &str) {
    let Some(body) = panel(frame, area, title, footer, lines.len()) else { return };
    for (row, line) in lines.iter().take(body.h.into()).enumerate() {
        frame.put_clipped(
            body.x + 1,
            body.y + row as u16,
            body.w - 2,
            line,
            &Cell { fg: Color::White, bg: BG, ..Cell::default() },
        );
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::StreamExt;
    use serde_json::json;
    use tokio_tungstenite::tungstenite::Message;

    use crate::app::test_peer::Peer;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn only_current_host_shows_a_non_default_resolved_port() {
        use rex_core::server::{Transport, test_support::bare_host_choice};
        let hosts = vec![
            Host { id: "http".into(), name: "HTTP fixture".into(), address: "picker-http.example.test".into() },
            Host { id: "tls".into(), name: "TLS fixture".into(), address: "picker-tls.example.test".into() },
            Host {
                id: "default".into(),
                name: "Default fixture".into(),
                address: "picker-default.example.test".into(),
            },
        ];
        let _http = bare_host_choice(&hosts[0].address, Transport::Http, 7297);
        let _tls = bare_host_choice(&hosts[1].address, Transport::Https, 7297);
        let _default = bare_host_choice(&hosts[2].address, Transport::Https, 443);
        let picker = HostPicker::with_fixture_hosts(hosts.clone(), RetiredControls::default());
        for (host, want) in hosts.iter().zip(["HTTP, port 7297", "HTTPS, port 7297", ""]) {
            let mut frame = Frame::new(120, 14);
            picker.draw(
                &mut frame,
                Rect { x: 0, y: 0, w: 120, h: 14 },
                &host.address,
                rex_core::server::resolved_fallback(&host.address),
            );
            let painted: String = (0..14)
                .flat_map(|y| (0..120).map(move |x| (x, y)))
                .map(|(x, y)| frame.get(x, y).unwrap().text.as_str())
                .collect();
            assert!(painted.contains(&format!("{} (current)  {}", host.name, host.address)), "{painted}");
            assert_eq!(painted.matches("port 7297").count(), usize::from(!want.is_empty()), "{painted}");
            assert!(painted.contains(want) && !painted.contains(":443"), "{painted}");
        }
    }

    async fn pick_remote() -> (HostPicker, Peer, serde_json::Value) {
        let (listener, address) = Peer::listen().await;
        let current = "/fixture/launch.sock";
        let hosts = vec![
            Host { id: "launch".into(), name: "Launch".into(), address: current.into() },
            Host { id: "remote".into(), name: "Remote".into(), address },
        ];
        let mut picker = Some(HostPicker::with_fixture_hosts(hosts, RetiredControls::default()));
        let active = picker.as_mut().unwrap();
        active.mark_painted(true);
        active.key(key(KeyCode::Down), current);
        active.key(key(KeyCode::Enter), current);
        let (reply, mut peer) = tokio::join!(HostPicker::next(&mut picker), async {
            let mut peer = Peer::accept(&listener, 27, false).await;
            let request = peer.next().await;
            assert_eq!(request["method"], "session.bootstrap");
            peer.answer(
                &request,
                json!({"attach_all":{"sessions":[
                    {"session_id":"other","label":"Work"},
                    {"session_id":"exact","label":"Work"}
                ]}}),
            )
            .await;
            peer
        });
        let mut picker = picker.unwrap();
        assert!(picker.complete(reply).is_none());
        picker.key(key(KeyCode::Enter), current);
        assert!(picker.work.is_none(), "enter raced ahead of the first session frame");
        picker.mark_painted(true);
        picker.key(key(KeyCode::Down), current);
        picker.key(key(KeyCode::Enter), current);
        assert!(picker.pending_address().is_some());
        // Both rows had the same label. Only the selected row's exact ID can be sent.
        let attach = tokio::select! {
            request = peer.next() => request,
            _ = picker.work.as_mut().unwrap() => panic!("attach completed before the peer answered"),
        };
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "exact");
        (picker, peer, attach)
    }

    #[tokio::test]
    async fn open_host_inventory_repairs_a_dropped_session() {
        tokio::time::timeout(Duration::from_secs(3), async {
            let (listener, address) = Peer::listen().await;
            let mut picker = Some(HostPicker::with_fixture_hosts(
                vec![Host { id: "remote".into(), name: "Lab Remote".into(), address }],
                RetiredControls::default(),
            ));
            picker.as_mut().unwrap().load_sessions();
            let (reply, mut peer) = tokio::join!(HostPicker::next(&mut picker), async {
                let mut peer = Peer::accept(&listener, 27, false).await;
                let request = peer.next().await;
                peer.answer(&request, json!({"sessions":[], "attach_all":{"sessions":[]}})).await;
                peer
            });
            picker.as_mut().unwrap().complete(reply);
            let (reply, ()) = tokio::join!(HostPicker::next(&mut picker), async {
                peer.send(json!({"type":"event","seq":5,"payload":{"type":"event_dropped","payload":{
                    "event_type":"session_created"
                }}}))
                .await;
                let repair = peer.next().await;
                assert_eq!(repair["method"], "session.list");
                peer.send(json!({"type":"response","id":repair["id"],"seq":5,"payload":{"sessions":[
                    {"session_id":"opened","label":"Lab Withheld"}
                ]}}))
                .await;
            });
            let picker = picker.as_mut().unwrap();
            picker.complete(reply);
            let mut frame = Frame::new(80, 14);
            picker.draw(&mut frame, Rect { x: 0, y: 0, w: 80, h: 14 }, "/fixture/launch.sock", None);
            assert!((0..14).any(|y| {
                (0..80).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>().contains("Lab Withheld")
            }));
        })
        .await
        .expect("open host inventory did not recover");
    }

    #[tokio::test]
    async fn refused_attach_leaves_recovery_and_retires_the_candidate() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut picker, mut peer, attach) = pick_remote().await;
            peer.send(json!({"type":"response","id":attach["id"],"error":{"code":"session_not_found"}})).await;
            let reply = picker.work.as_mut().unwrap().await;
            assert!(picker.complete(reply).is_none());
            assert!(
                matches!(picker.page, Page::Recovery(ref reason) if reason == "Could not open the selected session")
            );
            assert!(matches!(peer.0.next().await.unwrap().unwrap(), Message::Close(_)));
            assert!(picker.pending_address().is_none());
            picker.key(key(KeyCode::Esc), "/fixture/launch.sock");
            assert!(matches!(picker.page, Page::Hosts));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn canceling_an_unanswered_attach_ignores_its_late_reply() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut picker, mut peer, attach) = pick_remote().await;
            picker.key(key(KeyCode::Esc), "/fixture/launch.sock");
            peer.answer(&attach, json!({"view":{"session_id":"exact","revision":1,"windows":[]}})).await;
            assert!(matches!(peer.0.next().await.unwrap().unwrap(), Message::Close(_)));
            assert!(matches!(picker.page, Page::Hosts));
            assert!(picker.work.is_none());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn destruction_before_handoff_rejects_a_successful_attach() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (picker, mut peer, attach) = pick_remote().await;
            let mut picker = Some(picker);
            let view = json!({"session_id":"exact", "revision":1,"windows":[]});
            let (reply, mut peer) = tokio::join!(HostPicker::next(&mut picker), async {
                peer.answer(&attach, json!({"view":view})).await;
                let read = peer.next().await;
                assert_eq!(read["method"], "session.view");
                assert_eq!(read["payload"]["session_id"], "exact");
                peer.send(json!({"type":"event","seq":2,"payload":{"type":"session_destroyed","payload":{"session_id":"exact"}}})).await;
                peer.answer(&read, view).await;
                peer
            });
            let picker = picker.as_mut().unwrap();
            assert!(picker.complete(reply).is_none());
            assert!(matches!(picker.page, Page::Recovery(ref reason) if reason == "The selected session closed"));
            assert!(matches!(peer.0.next().await.unwrap().unwrap(), Message::Close(_)));
        }).await.unwrap();
    }

    #[test]
    fn ssh_key_errors_explain_what_requires_review() {
        let error = |problem| SshError { host: "fixture".into(), problem }.into();
        assert!(connect_failure(&error(SshProblem::UnknownHostKey)).contains("Unknown SSH host key"));
        assert!(connect_failure(&error(SshProblem::ChangedHostKey)).contains("SSH host key changed"));
        assert!(connect_failure(&error(SshProblem::RevokedHostKey)).contains("SSH host key revoked"));
    }

    #[tokio::test]
    async fn incompatible_peer_is_reported_before_inventory_or_attach() {
        let (listener, address) = Peer::listen().await;
        let (reply, _) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(load_sessions(address, RetiredControls::default()), Peer::accept(&listener, 19, false))
        })
        .await
        .unwrap();
        assert!(matches!(reply, Reply::Failed(ref reason) if reason == "Incompatible server"));
    }
}
