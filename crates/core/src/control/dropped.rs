use serde_json::Value;

use crate::event::{BlockEvent, ServerEvent, SessionEvent};

/// One coalesced repair read for a projection on one control connection.
/// Feed it only events that affect the projection, and discard it on reconnect.
#[derive(Debug, Default)]
pub struct SnapshotRecovery {
    observed: u64,
    covered: u64,
    dirty: bool,
    reading: Option<u64>,
}

impl SnapshotRecovery {
    pub fn new(watermark: u64) -> Self {
        Self { observed: watermark, covered: watermark, ..Self::default() }
    }

    pub fn is_reading(&self) -> bool {
        self.reading.is_some()
    }

    pub fn floor(&self) -> u64 {
        self.observed
    }

    pub fn observe(&mut self, seq: u64) {
        self.observed = self.observed.max(seq);
    }

    pub fn invalidate(&mut self, seq: u64) {
        if seq == 0 || seq > self.covered {
            self.observe(seq);
            self.dirty = true;
        }
    }

    /// Returns true once per in-flight read. Multiple gaps can share a reply.
    pub fn begin(&mut self) -> bool {
        if !self.dirty || self.reading.is_some() {
            return false;
        }
        self.reading = Some(self.observed);
        self.dirty = false;
        true
    }

    /// A late read cannot replace a newer delta or cover a newer gap. Read
    /// again if the floor advanced, but don't loop on an unusable server reply.
    pub fn finish(&mut self, watermark: Option<u64>) -> bool {
        let Some(started) = self.reading.take() else { return false };
        if let Some(seq) = watermark.filter(|seq| *seq >= self.observed) {
            self.cover(seq);
            return true;
        }
        self.dirty |= self.observed > started;
        false
    }

    pub fn cancel(&mut self) {
        self.dirty |= self.reading.take().is_some();
    }

    /// A snapshot from another read can already cover queued hints.
    pub fn cover(&mut self, watermark: u64) {
        self.covered = self.covered.max(watermark);
        if watermark >= self.observed {
            self.dirty = false;
        }
        self.observe(watermark);
    }
}

/// A dropped event identifies what to read again. It does not carry the event's
/// data, so one-off actions such as bells, prompts and notifications have no
/// recovery entry here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DroppedState<'a> {
    Sessions,
    SessionLabel(&'a str),
    View(&'a str),
    Terminal { session: &'a str, block: &'a str, field: TerminalState },
    Ports { session: &'a str, block: &'a str },
    Hosts,
    Keymap,
    Creators,
    Tailscale,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum TerminalState {
    Status,
    Process,
    Title,
}

impl<'a> DroppedState<'a> {
    pub fn from_event(event: &'a Value) -> Option<Self> {
        if ServerEvent::of(event) != Some(ServerEvent::Dropped) {
            return None;
        }
        let fields = &event["payload"];
        let id = |key: &str| fields[key].as_str().filter(|id| !id.is_empty());
        let session = || id("session_id");
        // The server flattens the names here: a session event's type stands where the outer one would.
        let name = fields["event_type"].as_str()?;
        if let Some(event) = ServerEvent::named(name) {
            return match event {
                ServerEvent::SessionCreated | ServerEvent::SessionDestroyed | ServerEvent::SessionMoved => {
                    Some(Self::Sessions)
                }
                ServerEvent::HostsChanged => Some(Self::Hosts),
                ServerEvent::KeymapChanged => Some(Self::Keymap),
                ServerEvent::BlockCreatorsChanged => Some(Self::Creators),
                ServerEvent::TailscaleStatusChanged => Some(Self::Tailscale),
                ServerEvent::Session
                | ServerEvent::PromptRequested
                | ServerEvent::PromptEnded
                | ServerEvent::PerformRequested
                | ServerEvent::CallRequested
                | ServerEvent::Dropped => None,
            };
        }
        match SessionEvent::named(name)? {
            SessionEvent::LabelChanged => session().map(Self::SessionLabel),
            SessionEvent::ViewChanged
            | SessionEvent::WindowLabelChanged
            | SessionEvent::WindowCreated
            | SessionEvent::WindowClosed
            | SessionEvent::BlockClosed
            | SessionEvent::AvailabilityChanged => session().map(Self::View),
            SessionEvent::CreatorChanged => Some(Self::Creators),
            SessionEvent::Block if fields["creator_name"] == "com.superlogical.terminal" => {
                let (session, block) = (session()?, id("block_id")?);
                let field = match BlockEvent::named(fields["block_event_name"].as_str()?)? {
                    BlockEvent::PortsChanged => return Some(Self::Ports { session, block }),
                    BlockEvent::ProgramStatusChanged | BlockEvent::ProgramStatusRemoved => TerminalState::Status,
                    BlockEvent::ProcessChanged => TerminalState::Process,
                    BlockEvent::TitleChanged => TerminalState::Title,
                    BlockEvent::ClipboardWritten
                    | BlockEvent::DesktopNotification
                    | BlockEvent::ChildExited
                    | BlockEvent::Bell
                    | BlockEvent::StepChanged => return None,
                };
                Some(Self::Terminal { session, block, field })
            }
            SessionEvent::Block | SessionEvent::ActiveWindowChanged | SessionEvent::ClientConnected => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn recovery_coalesces_and_rejects_older_snapshots() {
        let mut read = SnapshotRecovery::new(10);
        read.invalidate(9);
        assert!(!read.begin());
        read.invalidate(11);
        read.invalidate(12);
        assert!(read.begin());
        read.observe(13);
        assert!(!read.begin());
        assert!(!read.finish(Some(12)));
        assert!(read.begin());
        read.invalidate(14);
        assert!(read.finish(Some(14)));
        assert!(!read.begin());
        read.invalidate(14);
        assert!(!read.begin());
        read.invalidate(15);
        assert!(read.begin());
        assert!(!read.finish(Some(14)));
        assert!(!read.begin());
    }

    /// The routing spelled out by name, to compare with the typed one.
    fn by_name(event: &Value) -> Option<DroppedState<'_>> {
        let fields = &event["payload"];
        let id = |key: &str| fields[key].as_str().filter(|id| !id.is_empty());
        let session = || id("session_id");
        Some(match fields["event_type"].as_str()? {
            "session_created" | "session_destroyed" | "session_moved" => DroppedState::Sessions,
            "session_label_changed" => DroppedState::SessionLabel(session()?),
            "session_view_changed"
            | "window_label_changed"
            | "window_created"
            | "window_closed"
            | "block_closed"
            | "block_availability_changed" => DroppedState::View(session()?),
            "hosts_changed" => DroppedState::Hosts,
            "keymap_changed" => DroppedState::Keymap,
            "block_creators_changed" | "creator_changed" => DroppedState::Creators,
            "tailscale_status_changed" => DroppedState::Tailscale,
            "block_event" if fields["creator_name"] == "com.superlogical.terminal" => {
                let (session, block) = (session()?, id("block_id")?);
                let field = match fields["block_event_name"].as_str()? {
                    "ports_changed" => return Some(DroppedState::Ports { session, block }),
                    "program_status_changed" | "program_status_removed" => TerminalState::Status,
                    "process_changed" => TerminalState::Process,
                    "title_changed" => TerminalState::Title,
                    _ => return None,
                };
                DroppedState::Terminal { session, block, field }
            }
            _ => return None,
        })
    }

    #[test]
    fn every_name_routes_as_spelled_out() {
        let outer = ServerEvent::ALL.iter().map(|(name, _)| *name);
        let inner = SessionEvent::ALL.iter().map(|(name, _)| *name);
        let block: Vec<_> = BlockEvent::ALL.iter().map(|(name, _)| *name).collect();
        let unhandled = crate::event::UNHANDLED.iter().copied();
        let types: Vec<_> = outer.chain(inner).chain(block.iter().copied()).chain(unhandled.clone()).collect();
        let types: Vec<_> =
            types.into_iter().map(|name| json!(name)).chain([json!(null), json!(4), json!("")]).collect();
        let names: Vec<_> =
            block.into_iter().chain(unhandled).map(|n| json!(n)).chain([json!(null), json!(4)]).collect();
        let ids = [json!("x"), json!(""), json!(null), json!(4)];
        let creators = [json!("com.superlogical.terminal"), json!("example.lab"), json!(null)];
        let mut routed = 0;
        for event_type in &types {
            for name in &names {
                for creator in &creators {
                    for session in &ids {
                        for block in &ids {
                            let event = json!({"type": "event_dropped", "payload": {"event_type": event_type,
                                "block_event_name": name, "creator_name": creator, "session_id": session,
                                "block_id": block, "size": 70000}});
                            assert_eq!(DroppedState::from_event(&event), by_name(&event), "{event}");
                            routed += usize::from(by_name(&event).is_some());
                        }
                    }
                }
            }
        }
        assert!(routed > 0);
        for payload in [json!(null), json!([]), json!("session_created"), json!({})] {
            assert_eq!(DroppedState::from_event(&json!({"type": "event_dropped", "payload": payload})), None);
        }
        assert_eq!(
            DroppedState::from_event(&json!({"type": "session_event", "payload": {"event_type": "hosts_changed"}})),
            None
        );
    }

    #[test]
    fn dropped_events_only_route_recoverable_state() {
        for (event_type, name, expected) in [
            ("hosts_changed", "", Some(DroppedState::Hosts)),
            ("session_label_changed", "", Some(DroppedState::SessionLabel("s"))),
            ("session_view_changed", "", Some(DroppedState::View("s"))),
            (
                "block_event",
                "title_changed",
                Some(DroppedState::Terminal { session: "s", block: "b", field: TerminalState::Title }),
            ),
            ("block_availability_changed", "", Some(DroppedState::View("s"))),
            ("block_event", "ports_changed", Some(DroppedState::Ports { session: "s", block: "b" })),
            ("block_creators_changed", "", Some(DroppedState::Creators)),
            ("creator_changed", "", Some(DroppedState::Creators)),
            ("block_event", "desktop_notification", None),
            ("block_event", "clipboard_written", None),
            ("client_prompt_requested", "", None),
            ("client_prompt_ended", "", None),
            ("unknown", "", None),
        ] {
            let event = json!({"type":"event_dropped", "payload":{"event_type":event_type,"block_event_name":name,
                "session_id":"s","block_id":"b","creator_name":"com.superlogical.terminal","size":70000}});
            assert_eq!(DroppedState::from_event(&event), expected);
        }
        assert_eq!(
            DroppedState::from_event(&json!({"type":"event_dropped", "payload":{"event_type":"session_view_changed"}})),
            None
        );
    }
}
