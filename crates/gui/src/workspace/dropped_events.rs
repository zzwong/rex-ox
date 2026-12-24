use std::{collections::HashMap, time::Instant};

use gpui_kit::Context;
use rex_core::{
    control::dropped::{DroppedState, SnapshotRecovery, TerminalState},
    server, session,
};
use serde_json::{Value, json};

use super::{Msg, Workspace};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) enum Projection {
    Sessions,
    View(String),
    Blocks(String),
    Terminal(String, String, TerminalState),
    Keymap,
}

#[derive(Default)]
pub(super) struct Repairs {
    scope: (u64, u64),
    reads: HashMap<Projection, SnapshotRecovery>,
}

pub struct Repaired {
    scope: (u64, u64),
    projection: Projection,
    requested_at: Instant,
    reply: Option<(Value, u64)>,
    keymap_request: Option<u64>,
    forwards: Vec<String>,
}

impl Repaired {
    pub(super) fn is_keymap(&self) -> bool {
        self.projection == Projection::Keymap
    }
}

impl Repairs {
    fn advance(&mut self, scope: (u64, u64)) {
        if self.scope != scope {
            self.scope = scope;
            self.reads.clear();
        }
    }
}

impl Workspace {
    fn repair_scope(&self) -> (u64, u64) {
        (self.incarnation(), self.accepted_epoch())
    }

    pub(super) fn repairing_keymap(&self) -> bool {
        self.repairs.scope == self.repair_scope()
            && self.repairs.reads.get(&Projection::Keymap).is_some_and(SnapshotRecovery::is_reading)
    }

    pub(super) fn note_repair_event(&mut self, seq: u64, event: &Value) {
        self.repairs.advance(self.repair_scope());
        let payload = &event["payload"];
        let inner = &payload["event"];
        for (projection, read) in &mut self.repairs.reads {
            let affects = match projection {
                Projection::Sessions => session::SessionList::tracks(event),
                Projection::Keymap => event["type"] == "keymap_changed",
                Projection::View(session) => {
                    payload["session_id"] == *session
                        && (event["type"] == "session_destroyed"
                            || matches!(
                                inner["type"].as_str(),
                                Some(
                                    "session_view_changed"
                                        | "session_label_changed"
                                        | "window_label_changed"
                                        | "block_closed"
                                        | "window_closed"
                                )
                            ))
                }
                Projection::Blocks(session) => {
                    payload["session_id"] == *session
                        && (event["type"] == "session_destroyed" || inner["type"] == "block_closed")
                }
                Projection::Terminal(session, block, field) => {
                    let fields = &inner["payload"];
                    payload["session_id"] == *session
                        && (event["type"] == "session_destroyed"
                            || (fields["block_id"] == *block
                                && (inner["type"] == "block_closed"
                                    || match field {
                                        TerminalState::Status => matches!(
                                            fields["name"].as_str(),
                                            Some("program_status_changed" | "program_status_removed")
                                        ),
                                        TerminalState::Process => fields["name"] == "process_changed",
                                        TerminalState::Title => fields["name"] == "title_changed",
                                    })))
                }
            };
            if affects {
                read.observe(seq);
            }
        }
    }

    pub(super) fn recover_dropped_event(&mut self, connection: u64, seq: u64, event: &Value, cx: &mut Context<Self>) {
        if !self.current_control(connection) {
            return;
        }
        match DroppedState::from_event(event) {
            Some(DroppedState::Sessions) => self.queue_repair(Projection::Sessions, seq),
            Some(DroppedState::SessionLabel(session)) => {
                self.queue_repair(Projection::Sessions, seq);
                self.repair_view(session, seq);
            }
            Some(DroppedState::View(session)) => {
                self.repair_view(session, seq);
                if event["payload"]["event_type"] == "block_closed"
                    && self.forwards.iter().any(|f| f.tunnel.session() == session)
                {
                    self.queue_repair(Projection::Blocks(session.into()), seq);
                }
            }
            Some(DroppedState::Terminal { session, block, field }) if self.has_terminal(session, block) => {
                self.queue_repair(Projection::Terminal(session.into(), block.into(), field), seq);
            }
            Some(DroppedState::Ports { session, block }) => {
                self.recover_forward_hints(connection, seq, session, block, cx)
            }
            Some(DroppedState::Hosts) => {
                self.on_pane_hosts_changed(connection, seq, event, cx);
                self.invalidate_home_hosts(None, cx);
            }
            Some(DroppedState::Keymap) => self.queue_repair(Projection::Keymap, seq),
            Some(DroppedState::Creators) => {
                if let Some(fetch) = self.creators.invalidate_gap(Some(seq)) {
                    self.launch_creator_fetch(fetch);
                }
            }
            Some(DroppedState::Tailscale) if server::same_server(self.endpoint(), &self.local_server) => {
                if let Some(settings) =
                    cx.windows().into_iter().find_map(|w| w.downcast::<crate::settings_window::SettingsWindow>())
                {
                    let endpoint = self.endpoint().to_owned();
                    cx.defer(move |cx| {
                        let _ = settings.update(cx, |sw, _, cx| sw.invalidate_tailscale_status(&endpoint, cx));
                    });
                }
            }
            _ => {}
        }
    }

    fn repair_view(&mut self, session: &str, seq: u64) {
        if session == self.shown_id() || self.sessions.position(session).is_some() {
            self.queue_repair(Projection::View(session.into()), seq);
        }
    }

    fn queue_repair(&mut self, projection: Projection, seq: u64) {
        self.repairs.advance(self.repair_scope());
        self.repairs.reads.entry(projection.clone()).or_default().invalidate(seq);
        self.start_repair(projection);
    }

    fn start_repair(&mut self, projection: Projection) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let read = self.repairs.reads.get_mut(&projection).expect("queued repair");
        if !read.begin() {
            return;
        }
        let scope = self.repairs.scope;
        let keymap = if projection == Projection::Keymap {
            if ctl.is_unidentified_connection(scope.1) || self.current_control_revision().is_none() {
                self.repairs.reads.get_mut(&projection).unwrap().finish(None);
                return;
            }
            self.keymap_request += 1;
            self.keymap_in_flight = Some(self.keymap_request);
            Some((self.keymap_request, self.keymap_registration(self.current_control_revision().unwrap())))
        } else {
            None
        };
        let forwards = if let Projection::Blocks(session) = &projection {
            self.forwards.iter().filter(|f| f.tunnel.session() == session).map(|f| f.tunnel.block.clone()).collect()
        } else {
            Vec::new()
        };
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            let (keymap_request, registration) =
                keymap.map_or((None, Value::Null), |(request, args)| (Some(request), args));
            let (method, args) = match &projection {
                Projection::Sessions => ("session.list", json!({})),
                Projection::View(id) => ("session.view", json!({"session_id":id})),
                Projection::Blocks(id) => ("session.list_blocks", json!({"session_id":id})),
                Projection::Keymap => ("client.keymap", registration),
                Projection::Terminal(session, block, field) => {
                    let field = match field {
                        TerminalState::Status => "program_status",
                        TerminalState::Process => "process",
                        TerminalState::Title => "title",
                    };
                    ("block.method", json!({"session_id":session,"block_id":block,"method":field,"args":{}}))
                }
            };
            let requested_at = Instant::now();
            let reply = ctl.call_seq_on_connection(scope.1, method, args).await.ok();
            let _ =
                tx.send(Msg::Repaired(Repaired { scope, projection, requested_at, reply, keymap_request, forwards }));
        });
    }

    pub(super) fn finish_dropped_read(&mut self, repair: Repaired, cx: &mut Context<Self>) {
        let Repaired { scope, projection, requested_at, reply, keymap_request, forwards } = repair;
        if let Some(request) = keymap_request {
            self.finish_keymap_read(request);
        }
        if scope != self.repair_scope() || !self.current_control(scope.1) {
            return;
        }
        let Some(read) = self.repairs.reads.get_mut(&projection) else { return };
        let accepted = read.finish(reply.as_ref().map(|r| r.1));
        if accepted && let Some((value, seq)) = reply {
            match &projection {
                Projection::Sessions => {
                    if let Some(list) = value["sessions"].as_array() {
                        let previous = self
                            .sessions
                            .entries
                            .iter()
                            .map(|entry| entry.id.clone())
                            .collect::<std::collections::HashSet<_>>();
                        let list = list
                            .iter()
                            .filter_map(|entry| {
                                Some(session::SessionEntry {
                                    id: entry["session_id"].as_str()?.into(),
                                    label: entry["label"].as_str().unwrap_or_default().into(),
                                })
                            })
                            .collect();
                        self.set_sessions(list, seq, self.sessions.epoch(), requested_at);
                        let missing = self
                            .sessions
                            .entries
                            .iter()
                            .filter(|entry| !previous.contains(&entry.id))
                            .map(|entry| entry.id.clone())
                            .collect::<Vec<_>>();
                        for id in missing {
                            self.request_session_view(&id, u64::MAX);
                        }
                        self.redraw_entered_stage(cx);
                        crate::badge::refresh_badge(cx);
                    }
                }
                Projection::View(id) if self.shown_id() == id => self.on_front_view(value, cx),
                Projection::View(id) => {
                    let previous = self.cached_title_targets(id);
                    self.finish_sidebar_session_view(
                        self.sidebar_state.epoch(),
                        id.clone(),
                        false,
                        Ok(session::unwrap_view(value)),
                    );
                    self.load_new_sidebar_titles(id, &previous);
                    crate::badge::refresh_badge(cx);
                }
                Projection::Blocks(id) => {
                    if let Some(blocks) = session::listed_block_ids(&value) {
                        self.forwards.retain(|f| {
                            f.tunnel.session() != id
                                || !forwards.contains(&f.tunnel.block)
                                || blocks.contains(f.tunnel.block.as_str())
                        });
                    }
                }
                Projection::Terminal(session, block, field) if self.has_terminal(session, block) => {
                    match field {
                        TerminalState::Status => self.apply_block_activity(
                            session.clone(),
                            block.clone(),
                            crate::activity::StatusSample { value, seq, requested_at },
                        ),
                        TerminalState::Process => self.activity.load_front(session, block, &value, seq),
                        TerminalState::Title => self.note_terminal_title(session, block, &value, seq),
                    }
                    self.sync_pane_window_title(block, cx);
                    if *field == TerminalState::Status {
                        self.badge_front_changed(cx);
                    }
                }
                Projection::Keymap if keymap_request == Some(self.keymap_request) => {
                    if let Some(id) = value["config"]["instance_id"].as_str() {
                        self.bind_clipboard(id, scope.1, cx);
                    }
                    self.apply_current_keymap(self.keymap_request, value, cx);
                    let pending = self.keymap_changed_pending.take();
                    self.finish_keymap_pending(pending, scope.1);
                }
                _ => {}
            }
        }
        self.start_repair(projection);
    }
}
