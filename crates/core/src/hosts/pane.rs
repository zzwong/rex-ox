//! Pane labels from the accepted workspace control connection's host list.

use std::{
    borrow::Cow,
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{BidiControl, DefaultIgnorableCodePoint, GeneralCategory},
};
use serde_json::{Value, json};

use super::is_this_computer_label;
use crate::{
    control::{Control, dropped::DroppedState},
    event::ServerEvent,
    view::SessionView,
};

pub const ANOTHER_HOST: &str = "Another host";

type Labels = HashMap<String, String>;

/// Pass each read's reply to `finish` on its owner, or call `reset`; until then no other read starts.
#[must_use]
pub struct PaneHostRead {
    connection: u64,
    ticket: u64,
}

#[must_use]
pub struct PaneHostReply {
    ticket: u64,
    snapshot: Option<(Labels, u64)>,
}

impl PaneHostRead {
    /// Use the control that supplied the accepted socket, never a replacement control.
    pub async fn run(self, control: &Control) -> PaneHostReply {
        let snapshot = control
            .call_seq_on_connection(self.connection, "hosts.list", json!({}))
            .await
            .ok()
            .and_then(|(payload, seq)| parse_labels(&payload).map(|labels| (labels, seq)));
        PaneHostReply { ticket: self.ticket, snapshot }
    }
}

#[derive(Debug)]
struct InFlight {
    ticket: u64,
    unsequenced_notice: bool,
}

/// One label cache for the current accepted socket, shared by all its marked panes.
#[derive(Debug, Default)]
pub struct PaneHosts {
    connection: Option<u64>,
    demanded: bool,
    dirty: bool,
    watermark: u64,
    reading: Option<InFlight>,
    labels: Option<Labels>,
}

impl PaneHosts {
    /// Reset on loss (`None`) or acceptance of a socket, even if the number repeats.
    pub fn reset(&mut self, connection: Option<u64>) {
        *self = Self { connection, ..Self::default() };
    }

    /// Demand from the entire admitted view, including hidden and floating rows.
    pub fn observe_view(&mut self, view: SessionView<'_>) -> Option<PaneHostRead> {
        self.set_demand(view.blocks().any(|block| block.host().is_some()))
    }

    /// Set combined demand when the owner also has admitted, same-server cached rows.
    pub fn set_demand(&mut self, demanded: bool) -> Option<PaneHostRead> {
        self.connection?;
        if demanded && !self.demanded && self.labels.is_none() && self.reading.is_none() {
            self.dirty = true;
        }
        self.demanded = demanded;
        self.start_read()
    }

    /// Pass events only from the accepted control; its connection numbers can overlap with other controls'.
    pub fn on_event(&mut self, connection: u64, seq: u64, event: &Value) -> Option<PaneHostRead> {
        if self.connection != Some(connection)
            || (seq != 0 && seq <= self.watermark)
            || !(ServerEvent::of(event) == Some(ServerEvent::HostsChanged)
                || DroppedState::from_event(event) == Some(DroppedState::Hosts))
        {
            return None;
        }
        self.labels = None;
        self.dirty = true;
        self.watermark = self.watermark.max(seq);
        if seq == 0
            && let Some(read) = &mut self.reading
        {
            read.unsequenced_notice = true;
        }
        self.start_read()
    }

    /// Drain pending control events before applying a result. An uncovered change can require one more read.
    pub fn finish(&mut self, reply: PaneHostReply) -> Option<PaneHostRead> {
        let read = self.reading.take_if(|read| read.ticket == reply.ticket)?;
        if let Some((labels, seq)) = reply.snapshot
            && seq >= self.watermark
            && !read.unsequenced_notice
        {
            self.watermark = seq;
            self.labels = Some(labels);
            self.dirty = false;
        }
        self.start_read()
    }

    /// `None` leaves the title alone; a marked row always gets a label or the fallback.
    pub fn label(&self, host: Option<&str>) -> Option<&str> {
        let id = host?;
        Some(self.labels.as_ref().and_then(|labels| labels.get(id)).map_or(ANOTHER_HOST, String::as_str))
    }

    fn start_read(&mut self) -> Option<PaneHostRead> {
        let connection = self.connection?;
        if !self.demanded || !self.dirty || self.reading.is_some() {
            return None;
        }
        // Different controls can start at the same connection number.
        static NEXT_TICKET: AtomicU64 = AtomicU64::new(0);
        let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
        self.reading = Some(InFlight { ticket, unsequenced_notice: false });
        self.dirty = false;
        Some(PaneHostRead { connection, ticket })
    }
}

pub fn title<'a>(base: &'a str, label: Option<&'a str>) -> Cow<'a, str> {
    match label {
        None => Cow::Borrowed(base),
        Some(label) if base.is_empty() => Cow::Borrowed(label),
        Some(label) => Cow::Owned(format!("{base} · {label}")),
    }
}

fn parse_labels(payload: &Value) -> Option<Labels> {
    let mut by_id = HashMap::new();
    let records = match payload.get("hosts")? {
        Value::Null => return Some(Labels::new()),
        array => array.as_array()?,
    };
    // The home-sync parser trims IDs and skips rows we need to count as duplicates.
    for row in records {
        let Some(id) = row["id"].as_str().filter(|id| !id.trim().is_empty()) else { continue };
        by_id.entry(id).and_modify(|label| *label = None).or_insert_with(|| safe_label(row["label"].as_str()?));
    }
    Some(by_id.into_iter().filter_map(|(id, label)| Some((id.to_owned(), label?.to_owned()))).collect())
}

fn safe_label(raw: &str) -> Option<&str> {
    let bidi = CodePointSetData::new::<BidiControl>();
    if raw.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') || bidi.contains(c)) {
        return None;
    }
    let label = raw.trim();
    let ignorable = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let category = CodePointMapData::<GeneralCategory>::new();
    (label.chars().any(|c| !c.is_whitespace() && !ignorable.contains(c) && category.get(c) != GeneralCategory::Format)
        && !is_this_computer_label(label))
    .then_some(label)
}

#[cfg(test)]
#[path = "pane_tests.rs"]
mod pane_host;
