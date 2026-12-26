use std::time::{Duration, Instant};

use gpui_kit::Context;
use rex_core::{control::Control, pane::Pane, session};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::activity::StatusSample;

use super::{Msg, Workspace};

async fn read_status(ctl: &Control, connection: u64, session: &str, block: &str) -> Option<StatusSample> {
    let payload = json!({"session_id": session, "block_id": block, "method": "program_status", "args": {}});
    let requested_at = Instant::now();
    let (value, seq) = ctl.call_seq_on_connection(connection, "block.method", payload).await.ok()?;
    Some(StatusSample { value, seq, requested_at })
}

/// Reads what programs in each session's terminals are doing, which events
/// only bring as it changes, and populates the cached tab list for each session.
pub(super) async fn read_activity(
    ctl: Control,
    tx: mpsc::UnboundedSender<Msg>,
    connection: u64,
    sessions: Vec<String>,
    sidebar_epoch: u64,
    attached: Option<String>,
) {
    // Title reads have their own deadline and must not hold up status hydration.
    let (title_targets, mut targets) = mpsc::unbounded_channel::<(String, Vec<String>)>();
    let (title_ctl, title_tx) = (ctl.clone(), tx.clone());
    tokio::spawn(async move {
        while let Some((session, blocks)) = targets.recv().await {
            for block in blocks {
                if !title_ctl.is_up() || title_ctl.connection() != connection {
                    return;
                }
                read_terminal_sample(&title_ctl, &title_tx, connection, &session, &block, TerminalMethod::Title).await;
            }
        }
    });
    for session in sessions {
        let view = match ctl.call_on_connection(connection, "session.view", json!({"session_id": session})).await {
            Ok(v) => session::unwrap_view(v),
            Err(e) => {
                let _ = tx.send(Msg::SessionView {
                    epoch: sidebar_epoch,
                    session,
                    from_refresh: false,
                    result: Err(format!("{e:#}")),
                });
                continue;
            }
        };
        let _ = tx.send(Msg::SessionView {
            epoch: sidebar_epoch,
            session: session.clone(),
            from_refresh: false,
            result: Ok(view.clone()),
        });
        let (revision, _, tabs) = crate::sidebar::parse_view_tabs(&view);
        let blocks =
            || session::blocks(&view).filter(|b| session::is_terminal(b)).filter_map(|b| b["block_id"].as_str());
        let titles: Vec<_> = if attached.as_deref() == Some(session.as_str()) {
            blocks().map(str::to_owned).collect()
        } else {
            tabs.iter().filter_map(|t| t.title_target().map(str::to_owned)).collect()
        };
        if !titles.is_empty() {
            let _ = title_targets.send((session.clone(), titles));
        }
        let mut terminals = Vec::new();
        for block in blocks() {
            let sample = read_status(&ctl, connection, &session, block).await;
            // The view tells us the terminal exists even if its status read times out.
            terminals.push((block.to_owned(), sample));
            read_terminal_sample(&ctl, &tx, connection, &session, block, TerminalMethod::Process).await;
        }
        let _ =
            tx.send(Msg::SessionActivity { client: ctl.client_id.clone(), connection, session, revision, terminals });
    }
}

pub struct TerminalSample {
    client: String,
    connection: u64,
    pub(super) session: String,
    pub(super) block: String,
    method: TerminalMethod,
    value: Value,
    seq: u64,
}

impl TerminalSample {
    pub(super) fn apply(self, client: &str, connection: u64, activity: &mut crate::activity::Activity) {
        if self.client != client || self.connection != connection {
            return;
        }
        let Self { session, block, method, value, seq, .. } = self;
        match method {
            TerminalMethod::Process => activity.load_front(&session, &block, &value, seq),
            TerminalMethod::Title => activity.sample_title(&session, &block, &value, seq, false),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum TerminalMethod {
    Process,
    Title,
}

pub(super) async fn read_terminal_sample(
    ctl: &Control,
    tx: &mpsc::UnboundedSender<Msg>,
    connection: u64,
    session: &str,
    block: &str,
    method: TerminalMethod,
) {
    let wire_method = match method {
        TerminalMethod::Process => "process",
        TerminalMethod::Title => "title",
    };
    let payload = json!({"session_id": session, "block_id": block, "method": wire_method, "args": {}});
    let result = match method {
        TerminalMethod::Process => ctl.call_seq_on_connection(connection, "block.method", payload).await,
        TerminalMethod::Title => {
            ctl.call_seq_on_connection_within(connection, "block.method", payload, Duration::from_secs(3)).await
        }
    };
    if let Ok((value, seq)) = result {
        let _ = tx.send(Msg::TerminalSample(TerminalSample {
            client: ctl.client_id.clone(),
            connection,
            session: session.to_owned(),
            block: block.to_owned(),
            method,
            value,
            seq,
        }));
    }
}

impl Workspace {
    pub(super) fn tab_title_by_id(&self, window_id: &str) -> String {
        session::windows(self.snapshot().raw())
            .position(|x| x["window_id"] == window_id)
            .and_then(|i| session::windows(self.snapshot().raw()).nth(i).map(|w| self.window_name(w, i)))
            .unwrap_or_default()
    }

    /// `None` means we haven't loaded this session's tabs, not that the terminal is gone.
    pub(crate) fn terminal_presence(&self, session: &str, block: &str) -> Option<bool> {
        if session == self.shown_id() {
            return Some(
                !self.was_destroyed() && !self.terminals.is_suppressed(block) && self.is_terminal_block(block),
            );
        }
        let crate::sidebar::SessionTabsState::Loaded { tabs, .. } = self.sidebar_state.tabs_of(session)? else {
            return None;
        };
        Some(tabs.iter().any(|t| t.blocks.iter().any(|b| b == block) && t.is_terminal(block)))
    }

    pub(super) fn has_terminal(&self, session: &str, block: &str) -> bool {
        self.terminal_presence(session, block) == Some(true)
    }

    pub(super) fn note_terminal_title(&mut self, session: &str, block: &str, fields: &Value, seq: u64) {
        if self.has_terminal(session, block) {
            self.activity.sample_title(session, block, fields, seq, true);
        }
    }

    pub(super) fn load_activity(&self, block: &str) {
        self.read_terminal_activity(self.accepted_epoch(), self.shown_id(), block);
    }

    pub(super) fn read_terminal_activity(&self, connection: u64, session: &str, block: &str) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let (tx, session, block) = (self.msg_tx.clone(), session.to_owned(), block.to_owned());
        self.rt.spawn(async move {
            tokio::join!(
                async {
                    if let Some(sample) = read_status(&ctl, connection, &session, &block).await {
                        let _ = tx.send(Msg::Activity {
                            connection,
                            session: session.clone(),
                            block: block.clone(),
                            sample,
                        });
                    }
                },
                read_terminal_sample(&ctl, &tx, connection, &session, &block, TerminalMethod::Process),
                read_terminal_sample(&ctl, &tx, connection, &session, &block, TerminalMethod::Title),
            );
        });
    }

    pub fn window_name(&self, w: &Value, index: usize) -> String {
        if !session::has_default_label(w)
            && let Some(l) = w["label"].as_str().and_then(crate::activity::clean_title_text)
        {
            return l;
        }
        w["focused_block_id"]
            .as_str()
            .and_then(|block| {
                let entry = rex_core::view::Window::of(w).block(block).or_else(|| self.snapshot().block(block))?;
                let raw = entry.raw();
                if !session::is_terminal(raw) {
                    return None;
                }
                self.resolved_terminal_title(block, session::block_label(entry), raw["title"].as_str())
            })
            .unwrap_or_else(|| format!("Tab {}", index + 1))
    }

    pub(crate) fn resolved_terminal_title(
        &self,
        block: &str,
        label: Option<&str>,
        view: Option<&str>,
    ) -> Option<String> {
        let titles = self.activity.titles(block);
        crate::block_view::terminal_title(self.settings.prefer_generated, label, titles, || {
            tab_terminal_title(self.terminals.get(block).map(|t| &t.pane), || titles.and_then(|t| t.mirror.as_deref()))
                .or_else(|| view.map(str::to_owned))
        })
        .or_else(|| {
            let (_, flavor) = self.plugin_flavor(block)?;
            crate::activity::clean_title_text(flavor["title"].as_str()?)
        })
    }

    pub(super) fn apply_session_activity(
        &mut self,
        session: String,
        revision: u64,
        current_revision: u64,
        mut terminals: Vec<(String, Option<StatusSample>)>,
    ) {
        let authoritative = current_revision == revision && !self.announced_after(&session, revision);
        terminals.retain(|(block, _)| self.has_terminal(&session, block));
        self.activity.replace_session(&session, &terminals, authoritative);
        if session == self.shown_id() {
            self.take_unseen();
        } else {
            self.take_session_unseen(&session);
        }
    }

    pub(super) fn apply_block_activity(&mut self, session: String, block: String, sample: StatusSample) {
        self.activity.load_sequenced(&session, &block, &sample);
        if session == self.shown_id() {
            self.take_unseen();
        }
    }

    pub(super) fn apply_other_session_activity(&mut self, seq: u64, session: &str, ev: &Value, cx: &mut Context<Self>) {
        match ev["type"].as_str() {
            Some("block_closed") => {
                if let Some(b) = ev["payload"]["block_id"].as_str() {
                    self.activity.forget(session, b);
                    if let Some(tab) = self.window_of_block(session, b)
                        && let Some(pending) = self.session_outcomes.get_mut(session)
                    {
                        pending.close_pane(b, &tab);
                    }
                }
            }
            Some("window_closed") => {
                if let Some(tab) = ev["payload"]["window_id"].as_str()
                    && let Some(pending) = self.session_outcomes.get_mut(session)
                {
                    pending.retain(|p| p.closed_tab.as_deref() != Some(tab));
                }
            }
            Some("block_event") => {
                let ev = &ev["payload"];
                let fields = &ev["payload"];
                let label = self.session_name(session);
                match ev["name"].as_str() {
                    Some(name @ ("program_status_changed" | "program_status_removed")) => {
                        let Some(block) = ev["block_id"].as_str() else { return };
                        let (raw, alert) =
                            self.activity.apply_sequenced_with_alert_filter(session, block, name, fields, seq, |r| {
                                crate::notify::activity_state_enabled(&self.settings, r.state)
                            });
                        self.invalidate_anything();
                        if self.block_muted(session, block) {
                            return;
                        }
                        if let Some(a) = raw.filter(|a| a.record.is_outcome()) {
                            self.session_outcomes.entry(session.to_owned()).or_default().note(a);
                        }
                        if let Some(a) = alert {
                            let id = fields["id"].as_str().unwrap_or_default();
                            self.notify_activity(session, block, id, &a.record, &label, cx);
                        }
                    }
                    Some("desktop_notification") => {
                        let (title, body) =
                            (fields["title"].as_str().unwrap_or_default(), fields["body"].as_str().unwrap_or_default());
                        let block = ev["block_id"].as_str().map(str::to_owned);
                        self.notify_terminal(session, block, title, body, &label, cx);
                    }
                    Some("title_changed") => {
                        if let Some(block) = ev["block_id"].as_str() {
                            self.note_terminal_title(session, block, fields, seq);
                        }
                    }
                    Some("process_changed") => {
                        if let Some(block) = ev["block_id"].as_str()
                            && self.activity.apply_front(session, block, fields, seq)
                        {
                            self.invalidate_anything();
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_shown_program_status(
        &mut self,
        seq: u64,
        ev: &Value,
        fields: &Value,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = ev["block_id"].as_str() else { return };
        let session = self.shown_id().to_owned();
        let (raw, alert) = self.activity.apply_sequenced_with_alert_filter(&session, block, name, fields, seq, |r| {
            crate::notify::activity_state_enabled(&self.settings, r.state)
        });
        self.invalidate_anything();
        let window = self.snapshot().window_of(block).and_then(|w| w.id()).map(str::to_owned);
        if let Some(w) = window.as_deref() {
            if let Some(a) = raw.filter(|a| a.record.is_outcome()) {
                if self.has_presenter_windows()
                    && self
                        .attention_front()
                        .is_some_and(|(owner, tab)| tab == w && self.presents_for_attention(owner, block))
                {
                    self.remember_seen(w);
                    self.badge_acknowledge(&session, std::iter::once(block), cx);
                } else {
                    self.outcomes.entry(w.to_owned()).or_default().note(a);
                }
            }
            if self.tab_flags(w).muted {
                return;
            }
        }
        if let Some(a) = alert {
            let place = window.as_deref().map(|w| self.tab_title_by_id(w)).unwrap_or_default();
            let id = fields["id"].as_str().unwrap_or_default();
            self.notify_activity(&session, block, id, &a.record, &place, cx);
        }
    }
}

fn tab_terminal_title<'a>(pane: Option<&Pane>, cached: impl FnOnce() -> Option<&'a str>) -> Option<String> {
    match pane {
        Some(pane) if pane.ready() => pane.title(),
        _ => cached().map(str::to_owned),
    }
}

#[cfg(test)]
mod tests;
