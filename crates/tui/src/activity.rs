//! Program records for the attached session, independent of terminal streams.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use rex_core::{
    control::Control,
    program::status::{self, Status},
    session,
    view::{SessionView, Window},
};
use serde_json::{Value, json};

pub(crate) async fn read_status(
    ctl: &Control,
    connection: u64,
    session: &str,
    block: &str,
    within: Duration,
) -> Option<(Value, u64)> {
    let args = json!({"session_id": session, "block_id": block, "method": "program_status", "args": {}});
    let (sample, seq) = ctl.call_seq_on_connection_within(connection, "block.method", args, within).await.ok()?;
    matches!(sample.get("records"), Some(Value::Array(_) | Value::Null)).then_some((sample, seq))
}

#[derive(Default)]
pub(crate) struct Activity {
    // Keep a closed block until the view catches up with its close event.
    blocks: HashMap<String, Option<BlockStatus>>,
    next_read: u64,
}

#[derive(Default)]
struct BlockStatus {
    records: HashMap<String, Report>,
    pending: Option<u64>,
    sampled_through: u64,
    repair: rex_core::control::dropped::SnapshotRecovery,
    // A later event owns its record even if a pending read finishes after it.
    changes: HashMap<String, u64>,
}

struct Report {
    status: Status,
    updated_at: Option<String>,
    seen: bool,
}

impl Report {
    fn parse(record: &Value, previous: Option<&Self>) -> Self {
        let status = Status::parse(record);
        let updated_at = record["updated_at"].as_str().map(str::to_owned);
        let seen = previous.is_some_and(|old| {
            old.seen && old.status.state == status.state && updated_at.is_some() && old.updated_at == updated_at
        });
        Self { status, updated_at, seen }
    }
}

impl Activity {
    pub(crate) fn sync(&mut self, view: SessionView<'_>, recovered: bool) -> Vec<(String, u64)> {
        let blocks: HashSet<_> =
            view.blocks().filter(|b| session::is_terminal(b.raw())).filter_map(|b| b.id()).collect();
        self.blocks.retain(|id, _| blocks.contains(id.as_str()));
        let mut reads = Vec::new();
        for id in blocks {
            if !recovered && self.blocks.contains_key(id) {
                continue;
            }
            let Some(block) = self.blocks.entry(id.to_owned()).or_insert_with(|| Some(BlockStatus::default())) else {
                continue;
            };
            // Only acknowledgment of an identical outcome carries across connections.
            block.records.retain(|_, report| report.seen);
            block.sampled_through = 0;
            block.changes.clear();
            block.repair = Default::default();
            block.repair.invalidate(0);
            let _ = block.repair.begin();
            self.next_read += 1;
            block.pending = Some(self.next_read);
            reads.push((id.to_owned(), self.next_read));
        }
        reads
    }

    pub(crate) fn refresh(&mut self, id: &str, seq: u64) -> Option<u64> {
        let block = self.blocks.get_mut(id)?.as_mut()?;
        if seq != 0 && seq <= block.sampled_through {
            return None;
        }
        block.repair.invalidate(seq);
        self.retry(id)
    }

    pub(crate) fn retry(&mut self, id: &str) -> Option<u64> {
        let block = self.blocks.get_mut(id)?.as_mut()?;
        if !block.repair.begin() {
            return None;
        }
        self.next_read += 1;
        block.pending = Some(self.next_read);
        Some(self.next_read)
    }

    pub(crate) fn clear(&mut self) {
        self.blocks.clear();
    }

    pub(crate) fn close(&mut self, id: &str) {
        if let Some(block) = self.blocks.get_mut(id) {
            *block = None;
        }
    }

    pub(crate) fn sample(&mut self, id: &str, read: u64, sample: Option<(Value, u64)>) -> bool {
        let Some(Some(block)) = self.blocks.get_mut(id) else { return false };
        if block.pending != Some(read) {
            return false;
        }
        block.pending = None;
        if !block.repair.finish(sample.as_ref().map(|(_, seq)| *seq)) {
            return false;
        }
        let changes = std::mem::take(&mut block.changes);
        let Some((sample, seq)) = sample else { return false };
        let live = |id: &str| changes.get(id).is_some_and(|&event| seq == 0 || event == 0 || event > seq);
        let mut listed = HashMap::new();
        for record in sample["records"].as_array().into_iter().flatten() {
            let id = record["id"].as_str().unwrap_or_default();
            if !live(id) {
                listed.insert(id.to_owned(), Report::parse(record, block.records.get(id)));
            }
        }
        block.records.retain(|id, _| live(id));
        block.records.extend(listed);
        block.sampled_through = seq;
        true
    }

    pub(crate) fn event(&mut self, id: &str, name: &str, fields: &Value, seq: u64) -> bool {
        let Some(Some(block)) = self.blocks.get_mut(id) else { return false };
        if seq != 0 && seq <= block.sampled_through {
            return false;
        }
        match name {
            "program_status_changed" if fields["record"].is_object() => {
                let id = fields["id"].as_str().unwrap_or_default();
                let report = Report::parse(&fields["record"], block.records.get(id));
                block.records.insert(id.to_owned(), report);
                if block.pending.is_some() {
                    block.changes.insert(id.to_owned(), seq);
                }
                true
            }
            "program_status_removed" => {
                let mut changed = false;
                for id in fields["ids"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    changed |= block.records.remove(id).is_some();
                    if block.pending.is_some() {
                        block.changes.insert(id.to_owned(), seq);
                    }
                }
                changed
            }
            _ => false,
        }
    }

    pub(crate) fn window_status(&self, window: Window<'_>, active: bool) -> Status {
        status::strongest(
            window
                .blocks()
                .filter_map(|b| self.blocks.get(b.id()?)?.as_ref())
                .flat_map(|b| b.records.values())
                .filter(|r| !r.status.state.is_outcome() || (!active && !r.seen))
                .map(|r| r.status),
        )
    }

    pub(crate) fn see(&mut self, window: Window<'_>) {
        for id in window.blocks().filter_map(|b| b.id()) {
            if let Some(Some(block)) = self.blocks.get_mut(id) {
                for report in block.records.values_mut().filter(|r| r.status.state.is_outcome()) {
                    report.seen = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rex_core::program::status::State;
    use serde_json::json;

    use super::*;

    fn view() -> Value {
        json!({"windows": [
            {"window_id":"active", "layers":[{"blocks":[{"block_id":"a", "flavor":"com.superlogical.terminal.shell"}]}]},
            {"window_id":"background", "layers":[
                {"blocks":[{"block_id":"b", "flavor":"com.superlogical.terminal.shell"}]},
                {"blocks":[{"block_id":"c", "flavor":"com.superlogical.terminal.shell"},
                            {"block_id":"foreign", "flavor":"notes"}]}
            ]},
        ]})
    }

    fn change(activity: &mut Activity, block: &str, id: &str, record: Value, seq: u64) -> bool {
        activity.event(block, "program_status_changed", &json!({"id": id, "record": record}), seq)
    }

    fn remove(activity: &mut Activity, block: &str, id: &str, seq: u64) -> bool {
        activity.event(block, "program_status_removed", &json!({"ids": [id]}), seq)
    }

    #[test]
    fn strongest_unseen_state_and_slowest_progress_win_across_layers() {
        let raw = view();
        let view = SessionView::of(&raw);
        let foreground = view.window("active").unwrap();
        let background = view.window("background").unwrap();
        let mut activity = Activity::default();
        assert_eq!(activity.sync(view, false).len(), 3);
        assert!(activity.sync(view, false).is_empty());
        assert!(!change(&mut activity, "foreign", "", json!({"state":"blocked"}), 1));
        change(&mut activity, "a", "", json!({"state":"working", "progress":100}), 2);
        change(&mut activity, "b", "", json!({"state":"working", "progress":60}), 3);
        change(&mut activity, "b", "child", json!({"state":"working"}), 4);
        change(&mut activity, "c", "", json!({"state":"working", "progress":0}), 5);
        assert_eq!(activity.window_status(foreground, true).progress, Some(100));
        assert_eq!(activity.window_status(background, false), Status { state: State::Working, progress: Some(0) });
        change(&mut activity, "b", "err", json!({"state":"error"}), 6);
        change(&mut activity, "c", "wait", json!({"state":"blocked", "progress":35}), 7);
        assert_eq!(activity.window_status(background, false), Status { state: State::Blocked, progress: Some(35) });
        remove(&mut activity, "c", "wait", 8);
        assert_eq!(activity.window_status(background, false).state, State::Error);
        activity.see(background);
        assert_eq!(activity.window_status(background, false).state, State::Working);
        change(&mut activity, "b", "err", json!({"state":"done"}), 9);
        remove(&mut activity, "b", "", 10);
        remove(&mut activity, "b", "child", 11);
        activity.close("c");
        assert_eq!(activity.window_status(background, false).state, State::Done);
        assert_eq!(activity.window_status(background, true).state, State::Idle);
    }

    #[test]
    fn sample_respects_newer_events_and_cannot_resurrect_a_closed_block() {
        let raw = view();
        let view = SessionView::of(&raw);
        let mut activity = Activity::default();
        let reads: HashMap<_, _> = activity.sync(view, false).into_iter().collect();
        let snapshot = || {
            json!({"records": [{"state":"error"}, {"id":"removed", "state":"blocked"},
            {"id":"kept", "state":"working", "progress":82}]})
        };
        change(&mut activity, "b", "", json!({"state":"working", "progress":41}), 5);
        remove(&mut activity, "b", "removed", 6);
        activity.close("c");
        assert!(activity.sample("b", reads["b"], Some((snapshot(), 4))));
        assert!(!activity.sample("c", reads["c"], Some((snapshot(), 4))));
        assert!(!change(&mut activity, "b", "kept", json!({"state":"blocked"}), 3));
        assert!(!change(&mut activity, "c", "", json!({"state":"blocked"}), 7));
        assert!(activity.sync(view, false).is_empty());
        let background = view.window("background").unwrap();
        assert_eq!(activity.window_status(background, false).progress, Some(41));
        remove(&mut activity, "b", "", 8);
        assert_eq!(activity.window_status(background, false).progress, Some(82));
    }

    #[test]
    fn reconnect_keeps_seen_outcomes_only_when_the_report_matches() {
        let raw = view();
        let view = SessionView::of(&raw);
        let background = view.window("background").unwrap();
        let mut activity = Activity::default();
        let reads: HashMap<_, _> = activity.sync(view, false).into_iter().collect();
        let done = json!({"state":"done", "updated_at":"2026-01-01T00:00:01Z"});
        change(&mut activity, "b", "", done.clone(), 3);
        activity.see(background);
        change(&mut activity, "c", "", json!({"state":"blocked"}), 4);
        let recovered: HashMap<_, _> = activity.sync(view, true).into_iter().collect();
        assert!(!activity.sample("b", reads["b"], Some((json!({"records":[{"state":"blocked"}]}), 8))));
        assert_eq!(activity.window_status(background, false).state, State::Idle);
        activity.sample("b", recovered["b"], Some((json!({"records":[done]}), 1)));
        assert_eq!(activity.window_status(background, false).state, State::Idle);
        change(&mut activity, "b", "", json!({"state":"done", "updated_at":"2026-01-01T00:00:02Z"}), 2);
        assert_eq!(activity.window_status(background, false).state, State::Done);
        activity.clear();
        assert!(!activity.sample("c", recovered["c"], Some((json!({"records":[{"state":"blocked"}]}), 1))));
        assert_eq!(activity.window_status(background, false).state, State::Idle);
    }
}
