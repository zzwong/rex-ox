use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
};

use gpui_kit::EntityId;
use rex_core::{
    control::{Control, is_method_unavailable},
    ports,
};
use serde_json::Value;
use tokio::task::JoinHandle;

use super::Running;
use crate::workspace::PathBrowserConnection;

/// Whether Rex reported a partial read or cut the list short, the user can
/// still type the port.
const INCOMPLETE: &str = "Rex returned only some listeners. Type a port if yours isn't shown.";

#[derive(Clone)]
pub(crate) struct Target {
    pub server: String,
    pub connection: PathBrowserConnection,
    pub session: String,
    pub block: String,
}

impl Target {
    pub async fn scan(&self, ctl: &Control) -> Result<(Value, u64), PortList> {
        ports::scan(ctl, self.connection.generation, &self.session, &self.block).await.map_err(|e| {
            let status = if is_method_unavailable(&e) { Status::Unsupported } else { Status::Failed };
            PortList::with_status(status)
        })
    }

    pub async fn recover(&self, ctl: &Control, preview: &Value) -> PortList {
        let full = ports::recover(ctl, self.connection.generation, &self.session, &self.block, preview).await;
        PortList::parse(full.as_ref().unwrap_or(preview))
    }
}

/// Only TCP listeners can be forwarded. The bind address is part of a row's
/// identity even when a wildcard and a specific bind dial the same loopback.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Listener {
    pub address: IpAddr,
    zone: Option<u32>,
    pub port: u16,
}

impl Listener {
    fn parse(row: &Value) -> Option<Self> {
        let port = row["port"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|&n| n > 0)?;
        let address = row["address"].as_str()?;
        let (address, zone) = match address.split_once('%') {
            Some((ip, zone)) => (ip.parse::<IpAddr>().ok()?, Some(zone.parse::<u32>().ok()?)),
            None => (address.parse().ok()?, None),
        };
        if zone.is_some() && (!address.is_ipv6() || address.is_unspecified()) {
            return None;
        }
        Some(Self { address, zone, port })
    }

    pub fn host(&self) -> String {
        if self.address.is_unspecified() {
            return if self.address.is_ipv4() { "127.0.0.1" } else { "::1" }.into();
        }
        match self.zone {
            Some(zone) => format!("{}%{zone}", self.address),
            None => self.address.to_string(),
        }
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Hint {
    pub listener: Listener,
    pub program: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Reading,
    Ready,
    Partial,
    Unsupported,
    Failed,
    NoPane,
    PaneChanged,
}

#[derive(PartialEq, Eq)]
pub(crate) struct PortList {
    pub hints: Vec<Hint>,
    status: Status,
    truncated: bool,
}

impl PortList {
    fn with_status(status: Status) -> Self {
        Self { hints: Vec::new(), status, truncated: false }
    }

    pub(super) fn parse(reply: &Value) -> Self {
        if reply["status"] == "unsupported" {
            return Self::with_status(Status::Unsupported);
        }
        let Some(ports) = reply["ports"].as_array() else { return Self::with_status(Status::Failed) };
        let processes = reply["processes"].as_array();
        let mut partial = reply["status"] != "ok" || processes.is_none();
        let processes: HashMap<_, _> =
            processes.into_iter().flatten().filter_map(|p| Some((p["pid"].as_u64()?, p))).collect();
        let truncated = reply["truncated"] == true;
        partial |= reply.get("truncated").is_some_and(|v| !v.is_boolean());
        let mut seen = HashSet::new();
        let mut hints = Vec::new();
        for row in ports {
            match row["protocol"].as_str() {
                Some("tcp") => {}
                Some(_) => continue,
                None => {
                    partial = true;
                    continue;
                }
            }
            let Some(listener) = Listener::parse(row) else {
                partial = true;
                continue;
            };
            if seen.insert(listener.clone()) {
                let program = row["pid"].as_u64().and_then(|pid| {
                    let process = processes.get(&pid)?;
                    ["script", "argv0", "name"]
                        .iter()
                        .filter_map(|key| process[*key].as_str()?.rsplit('/').next())
                        .find(|s| !s.is_empty() && !s.chars().any(char::is_control))
                        .map(str::to_owned)
                });
                hints.push(Hint { listener, program });
            }
        }
        Self { hints, status: if partial { Status::Partial } else { Status::Ready }, truncated }
    }

    pub fn message(&self) -> Option<&'static str> {
        match (self.status, self.truncated) {
            (Status::Reading, _) => Some("Reading listeners…"),
            (Status::Partial, _) | (Status::Ready, true) => Some(INCOMPLETE),
            (Status::Unsupported, _) => Some("This server can't list listeners for this pane."),
            (Status::Failed, _) => Some("Couldn't read listeners for this pane."),
            (Status::NoPane, _) => Some("No connected terminal pane to list listeners for."),
            (Status::PaneChanged, _) => Some("Target pane changed. Reopen Forward Port to see its listeners."),
            (Status::Ready, _) if self.hints.is_empty() => Some("No TCP listeners in this pane."),
            (Status::Ready, _) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub input: EntityId,
    revision: u64,
}

pub(crate) enum Scan {
    Read(Stamp, Option<u64>),
    Event(EntityId, u64),
}

impl Scan {
    pub fn input(&self) -> EntityId {
        match self {
            Self::Read(stamp, _) => stamp.input,
            Self::Event(input, _) => *input,
        }
    }
}

struct Read {
    request: Stamp,
    seq: Option<u64>,
    task: JoinHandle<()>,
}

pub(crate) struct Picker {
    pub target: Option<Target>,
    pub list: PortList,
    pub running: Vec<Running>,
    pub stamp: Stamp,
    pub dirty: bool,
    preview: Option<PortList>,
    read: Option<Read>,
    event_read: Option<JoinHandle<()>>,
    seq: u64,
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.cancel_reads();
    }
}

impl Picker {
    pub fn new(input: EntityId, target: Option<Target>, running: Vec<Running>) -> Self {
        let list = PortList::with_status(if target.is_some() { Status::Reading } else { Status::NoPane });
        Self {
            target,
            list,
            running,
            stamp: Stamp { input, revision: 0 },
            dirty: true,
            preview: None,
            read: None,
            event_read: None,
            seq: 0,
        }
    }

    fn rows_changed(&mut self) {
        self.stamp.revision += 1;
        self.dirty = true;
    }

    fn replace(&mut self, list: PortList) {
        if self.preview.take().is_some() || self.list != list {
            self.list = list;
            self.rows_changed();
        }
    }

    fn stage(&mut self, preview: &Value) {
        // Keep the last selection visible but inert. Without a settled list
        // to preserve, each new preview can replace the previous one.
        self.preview = self.list.hints.is_empty().then(|| PortList::parse(preview));
        self.rows_changed();
    }

    fn settle(&mut self, list: PortList) {
        // Even an unchanged list must not activate input queued while it was inert.
        self.preview = None;
        self.list = list;
        self.rows_changed();
    }

    pub fn begin(&mut self, spawn: impl FnOnce(Stamp, Target) -> JoinHandle<()>) {
        let Some(target) = self.target.clone() else { return };
        if self.read.is_some() && self.list.status == Status::Reading && self.event_read.is_none() {
            return;
        }
        self.cancel_reads();
        self.replace(PortList::with_status(Status::Reading));
        self.rows_changed();
        let request = self.stamp;
        self.read = Some(Read { request, seq: None, task: spawn(request, target) });
    }

    fn can_apply_read(&self, request: Stamp, seq: u64) -> bool {
        // The repair started at the floor can use an at-floor scan. A read
        // that started before a matching event must beat its sequence.
        seq > self.seq || (seq == self.seq && self.stamp == request)
    }

    pub fn admit(
        &mut self,
        request: Stamp,
        seq: u64,
        preview: Value,
        recover: impl FnOnce(Target, Value) -> JoinHandle<()>,
    ) {
        let Some(target) = self.target.clone() else { return };
        if !self.read.as_ref().is_some_and(|r| r.request == request && r.seq.is_none()) {
            return;
        }
        if !self.can_apply_read(request, seq) {
            self.finish(Scan::Read(request, Some(seq)), PortList::with_status(Status::Failed));
            return;
        }
        self.cancel_event_read();
        self.seq = seq;
        self.stage(&preview);
        self.read = Some(Read { request, seq: Some(seq), task: recover(target, preview) });
    }

    pub fn finish(&mut self, scan: Scan, list: PortList) {
        match scan {
            Scan::Read(request, seq) if self.read.as_ref().is_some_and(|r| r.request == request) => {
                if let Some(admitted) = self.read.as_ref().and_then(|r| r.seq) {
                    // Discovery and page replies cannot change the admitted sequence.
                    if seq == Some(admitted) && admitted == self.seq {
                        self.read = None;
                        self.settle(list);
                    }
                } else {
                    self.read = None;
                    let seq = seq.unwrap_or(self.seq);
                    if self.can_apply_read(request, seq) {
                        self.cancel_event_read();
                        self.seq = seq;
                        self.replace(list);
                    } else if self.stamp == request {
                        self.replace(PortList::with_status(Status::Failed));
                    }
                }
            }
            Scan::Event(_, seq) if seq == self.seq && self.event_read.take().is_some() => self.settle(list),
            _ => {}
        }
    }

    pub fn event(&mut self, seq: u64, payload: &Value, recover: impl FnOnce(EntityId, Target) -> JoinHandle<()>) {
        if seq <= self.seq {
            return;
        }
        if self.read.as_ref().and_then(|r| r.seq).is_some_and(|admitted| admitted < seq) {
            self.cancel_read();
        }
        self.cancel_event_read();
        self.seq = seq;
        if let Some(target) = self.target.clone().filter(|_| ports::has_stored_scan(payload)) {
            self.stage(payload);
            self.event_read = Some(recover(self.stamp.input, target));
        } else {
            self.replace(PortList::parse(payload));
        }
    }

    fn cancel_read(&mut self) {
        if let Some(read) = self.read.take() {
            read.task.abort();
            if read.seq.is_some() {
                self.rows_changed();
            }
        }
    }

    fn cancel_event_read(&mut self) {
        if let Some(task) = self.event_read.take() {
            task.abort();
            self.rows_changed();
        }
    }

    fn cancel_reads(&mut self) {
        self.cancel_read();
        self.cancel_event_read();
    }

    pub fn dropped(&mut self, seq: u64) -> bool {
        if seq <= self.seq {
            return false;
        }
        // A read already in flight may describe the listeners before the gap.
        self.cancel_reads();
        self.seq = seq;
        self.replace(PortList::with_status(Status::Reading));
        true
    }

    pub fn invalidate(&mut self) {
        self.cancel_reads();
        self.target = None;
        self.replace(PortList::with_status(Status::PaneChanged));
    }

    pub fn recovering(&self) -> bool {
        self.event_read.is_some() || self.read.as_ref().is_some_and(|r| r.seq.is_some())
    }

    pub fn hints(&self) -> &[Hint] {
        &self.preview.as_ref().unwrap_or(&self.list).hints
    }

    pub fn message(&self) -> Option<&'static str> {
        if self.recovering() { Some("Reading listeners…") } else { self.list.message() }
    }

    pub fn can_refresh(&self) -> bool {
        self.target.is_some() && !matches!(self.list.status, Status::Reading | Status::Unsupported)
    }

    pub fn can_choose(&self, stamp: Stamp, listener: &Listener) -> bool {
        stamp == self.stamp
            && self.target.is_some()
            && !self.recovering()
            && self.list.hints.iter().any(|h| &h.listener == listener)
    }
}
