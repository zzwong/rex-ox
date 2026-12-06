use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
};

use gpui_kit::EntityId;
use rex_core::control::{Control, is_method_unavailable};
use serde_json::{Value, json};

use super::Running;
use crate::workspace::PathBrowserConnection;

const PORTS: &str = "com.superlogical.terminal.ports";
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
    pub async fn read(&self, ctl: &Control) -> (PortList, Option<u64>) {
        let args = json!({"session_id": self.session, "block_id": self.block, "args": {}});
        match ctl.call_seq_on_connection(self.connection.generation, PORTS, args).await {
            Ok((reply, seq)) => (PortList::parse(&reply), Some(seq)),
            Err(e) => {
                let status = if is_method_unavailable(&e) { Status::Unsupported } else { Status::Failed };
                (PortList::with_status(status), None)
            }
        }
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

    fn parse(reply: &Value) -> Self {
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

pub(crate) struct Picker {
    pub target: Option<Target>,
    pub list: PortList,
    pub running: Vec<Running>,
    pub stamp: Stamp,
    pub dirty: bool,
    read: Option<Stamp>,
    seq: u64,
}

impl Picker {
    pub fn new(input: EntityId, target: Option<Target>, running: Vec<Running>) -> Self {
        let list = PortList::with_status(if target.is_some() { Status::Reading } else { Status::NoPane });
        Self { target, list, running, stamp: Stamp { input, revision: 0 }, dirty: true, read: None, seq: 0 }
    }

    fn replace(&mut self, list: PortList) {
        if self.list != list {
            self.list = list;
            self.stamp.revision += 1;
            self.dirty = true;
        }
    }

    pub fn begin(&mut self) -> Option<(Stamp, Target)> {
        let target = self.target.clone()?;
        if self.read.is_some() && self.list.status == Status::Reading {
            return None;
        }
        self.replace(PortList::with_status(Status::Reading));
        self.stamp.revision += 1;
        self.read = Some(self.stamp);
        Some((self.stamp, target))
    }

    pub fn finish(&mut self, request: Stamp, list: PortList, seq: Option<u64>) {
        if self.read != Some(request) {
            return;
        }
        self.read = None;
        // A read overlapping an event only supersedes it if Rex's sequence
        // proves the read is newer. A late error doesn't undo a snapshot.
        let seq = seq.unwrap_or(self.seq);
        if seq > self.seq || (seq == self.seq && self.stamp == request) {
            self.seq = seq;
            self.replace(list);
        } else if self.stamp == request {
            self.replace(PortList::with_status(Status::Failed));
        }
    }

    pub fn event(&mut self, seq: u64, payload: &Value) {
        // Events already contain a snapshot, so a burst needs no extra RPCs.
        if seq > self.seq {
            self.seq = seq;
            self.replace(PortList::parse(payload));
        }
    }

    pub fn dropped(&mut self, seq: u64) -> bool {
        if seq <= self.seq {
            return false;
        }
        // A read already in flight may describe the listeners before the gap.
        self.seq = seq;
        self.read = None;
        self.replace(PortList::with_status(Status::Reading));
        true
    }

    pub fn invalidate(&mut self) {
        self.target = None;
        self.read = None;
        self.replace(PortList::with_status(Status::PaneChanged));
    }

    pub fn can_refresh(&self) -> bool {
        self.target.is_some() && !matches!(self.list.status, Status::Reading | Status::Unsupported)
    }

    pub fn can_choose(&self, stamp: Stamp, listener: &Listener) -> bool {
        stamp == self.stamp && self.target.is_some() && self.list.hints.iter().any(|h| &h.listener == listener)
    }
}
