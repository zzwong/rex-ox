use rex_core::control::dropped::{DroppedState, SnapshotRecovery, TerminalState};
use serde_json::{Value, json};

use super::{App, AppMsg};

#[derive(Clone, Copy)]
pub(super) enum Projection {
    View,
    Membership,
    Blocks,
}

#[derive(Default)]
pub(super) struct Repairs {
    scope: (u64, String),
    view: SnapshotRecovery,
    membership: SnapshotRecovery,
    blocks: SnapshotRecovery,
}

pub(super) struct Repaired {
    pub connection: u64,
    pub session: String,
    projection: Projection,
    reply: Option<(Value, u64)>,
    forwards: Vec<String>,
}

impl Repairs {
    fn scope(&mut self, connection: u64, session: &str) {
        if self.scope.0 != connection || self.scope.1 != session {
            *self = Self { scope: (connection, session.into()), ..Self::default() };
        }
    }

    fn read(&mut self, projection: Projection) -> &mut SnapshotRecovery {
        match projection {
            Projection::Membership => &mut self.membership,
            Projection::View => &mut self.view,
            Projection::Blocks => &mut self.blocks,
        }
    }
}

impl App {
    pub(super) fn note_repair_event(&mut self, connection: u64, seq: u64, event: &Value) {
        let session = self.attachment.session();
        self.repairs.scope(connection, session);
        let p = &event["payload"];
        if p["session_id"] == session
            && (event["type"] == "session_destroyed"
                || matches!(
                    p["event"]["type"].as_str(),
                    Some("session_view_changed" | "session_label_changed" | "block_closed")
                ))
        {
            self.repairs.view.observe(seq);
        }
        if p["session_id"] == session && p["event"]["type"] == "block_closed" {
            self.repairs.blocks.observe(seq);
        }
        self.repairs.membership.note_session_list(seq, event);
    }

    pub(super) fn recover_dropped_event(&mut self, connection: u64, seq: u64, event: &Value) {
        self.repairs.scope(connection, self.attachment.session());
        let projection = match DroppedState::from_event(event) {
            Some(DroppedState::Hosts) => return self.pane_hosts_changed(connection, seq, event),
            Some(DroppedState::Creators | DroppedState::Keymap) => return self.invalidate_pane_commands(),
            Some(DroppedState::SessionLabel(session) | DroppedState::View(session))
                if session == self.attachment.session() =>
            {
                if event["payload"]["event_type"] == "block_closed" && !self.forward_blocks(session).is_empty() {
                    self.repairs.blocks.invalidate(seq);
                    self.start_repair(connection, Projection::Blocks);
                }
                Projection::View
            }
            Some(DroppedState::Terminal { session, block, field: TerminalState::Status })
                if session == self.attachment.session() && self.attachment.accepted_on(connection) =>
            {
                if let Some(read) = self.activity.refresh(block, seq) {
                    self.read_activity_status(connection, block.to_owned(), read);
                }
                return;
            }
            Some(DroppedState::Sessions) if event["payload"]["event_type"] == "session_destroyed" => {
                Projection::Membership
            }
            _ => return,
        };
        self.repairs.read(projection).invalidate(seq);
        self.start_repair(connection, projection);
    }

    fn start_repair(&mut self, connection: u64, projection: Projection) {
        if !self.repairs.read(projection).begin() {
            return;
        }
        let ctl = self.attachment.control().clone();
        let tx = self.msg_tx.clone();
        let session = self.attachment.session().to_owned();
        let forwards =
            if matches!(projection, Projection::Blocks) { self.forward_blocks(&session) } else { Vec::new() };
        self.tasks.spawn(async move {
            let (method, args) = match projection {
                Projection::Membership => ("session.list", json!({})),
                Projection::View => ("session.view", json!({"session_id": session})),
                Projection::Blocks => ("session.list_blocks", json!({"session_id": session})),
            };
            let reply = ctl.call_seq_on_connection(connection, method, args).await.ok();
            let _ = tx.send(AppMsg::Repaired(Repaired { connection, session, projection, reply, forwards }));
        });
    }

    pub(super) fn finish_repair(&mut self, repaired: Repaired) -> Option<String> {
        let Repaired { connection, session, projection, reply, forwards } = repaired;
        if !self.accepts(connection) || self.attachment.session() != session {
            return None;
        }
        let read = self.repairs.read(projection);
        if read.finish(reply.as_ref().map(|(_, seq)| *seq))
            && let Some((value, _)) = reply
        {
            match projection {
                Projection::View => self.on_view_reply(connection, Some(value)),
                Projection::Blocks => {
                    if let Some(blocks) = rex_core::session::listed_block_ids(&value) {
                        for block in forwards.iter().filter(|block| !blocks.contains(block.as_str())) {
                            self.forward_block_closed(block);
                        }
                    }
                }
                Projection::Membership => {
                    if value["sessions"]
                        .as_array()
                        .is_some_and(|list| !list.iter().any(|row| row["session_id"] == session))
                        && !self.locally_destroyed(connection)
                    {
                        return Some("the session was destroyed".into());
                    }
                }
            }
        }
        self.start_repair(connection, projection);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{no_request, recovery_fixture};
    use std::time::Duration;

    #[tokio::test]
    async fn dropped_view_refreshes_only_the_shown_session() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut messages, mut peer, _, mut events) = recovery_fixture().await;
            for (seq, event_type, session) in [
                (11, "session_view_changed", "other"),
                (12, "client_prompt_requested", "s"),
                (13, "session_view_changed", "s"),
            ] {
                peer.send(json!({"type":"event", "seq":seq, "payload":{"type":"event_dropped", "payload":{
                    "event_type":event_type,"session_id":session,"size":70000
                }}}))
                .await;
                assert!(app.on_control(events.recv().await.unwrap()).is_none());
                if event_type != "session_view_changed" || session != "s" {
                    no_request(&mut peer).await;
                }
            }
            let read = peer.next().await;
            peer.send(json!({"type":"event","seq":14,"payload":{"type":"event_dropped","payload":{
                "event_type":"session_view_changed","session_id":"s"
            }}}))
            .await;
            assert!(app.on_control(events.recv().await.unwrap()).is_none());
            no_request(&mut peer).await;
            assert_eq!(read["method"], "session.view");
            assert_eq!(read["payload"], json!({"session_id":"s"}));
            let sample = |read: &Value, seq, label| {
                json!({"type":"response","id":read["id"],"seq":seq,
                    "payload":{"view":{"session_id":"s","revision":5,"label":label,"windows":[]}}
                })
            };
            peer.send(sample(&read, 13, "Lab Stale")).await;
            assert!(app.deliver_msg(messages.recv().await.unwrap(), &mut events).is_none());
            assert_ne!(app.attachment.raw_view()["label"], "Lab Stale");
            let followup = peer.next().await;
            assert_eq!(followup["method"], "session.view");
            peer.send(sample(&followup, 14, "Lab Beta")).await;
            assert!(app.deliver_msg(messages.recv().await.unwrap(), &mut events).is_none());
            assert_eq!(app.attachment.raw_view()["label"], "Lab Beta");
            no_request(&mut peer).await;
        })
        .await
        .unwrap();
    }
}
