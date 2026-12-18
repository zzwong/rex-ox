use serde_json::Value;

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
        if event["type"] != "event_dropped" {
            return None;
        }
        let fields = &event["payload"];
        let id = |key: &str| fields[key].as_str().filter(|id| !id.is_empty());
        let session = || id("session_id");
        Some(match fields["event_type"].as_str()? {
            "session_created" | "session_destroyed" | "session_moved" => Self::Sessions,
            "session_label_changed" => Self::SessionLabel(session()?),
            "session_view_changed" | "window_label_changed" | "window_created" | "window_closed" | "block_closed" => {
                Self::View(session()?)
            }
            "hosts_changed" => Self::Hosts,
            "keymap_changed" => Self::Keymap,
            "block_creators_changed" | "creator_changed" => Self::Creators,
            "tailscale_status_changed" => Self::Tailscale,
            "block_event" if fields["creator_name"] == "com.superlogical.terminal" => {
                let (session, block) = (session()?, id("block_id")?);
                let field = match fields["block_event_name"].as_str()? {
                    "ports_changed" => return Some(Self::Ports { session, block }),
                    "program_status_changed" | "program_status_removed" => TerminalState::Status,
                    "process_changed" => TerminalState::Process,
                    "title_changed" => TerminalState::Title,
                    _ => return None,
                };
                Self::Terminal { session, block, field }
            }
            _ => return None,
        })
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
