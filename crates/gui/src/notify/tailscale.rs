//! One read-only subscription to This Computer, independent of workspace focus.

use std::time::Duration;

use rex_core::{
    control::{
        Control, Event,
        dropped::{DroppedState, SnapshotRecovery},
    },
    server,
    session::{ServerStatus, TailscaleState, TailscaleStatus},
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::{NotificationRequest, Settings, Urgency};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Preferences {
    sign_in: bool,
    approval: bool,
    failure: bool,
}

impl From<&Settings> for Preferences {
    fn from(settings: &Settings) -> Self {
        let enabled = settings.show_system_notifications;
        Self {
            sign_in: enabled && settings.tailscale_sign_in_notifications,
            approval: enabled && settings.tailscale_device_approval_notifications,
            failure: enabled && settings.tailscale_failure_notifications,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Attention {
    Clear,
    SignIn,
    Approval,
    Failure,
}

impl Attention {
    fn classify(status: &TailscaleStatus) -> Option<Self> {
        Some(match status.reported_state()? {
            TailscaleState::Starting => Self::Clear,
            _ if status.error.is_some() => Self::Failure,
            TailscaleState::NeedsLogin => Self::SignIn,
            TailscaleState::NeedsMachineApproval => Self::Approval,
            _ => Self::Clear,
        })
    }

    fn notification(self, prefs: Preferences) -> Option<NotificationRequest> {
        let (summary, body) = match self {
            Self::SignIn if prefs.sign_in => {
                ("Tailscale sign-in required", "Open Settings > Server in Rex Ox to sign in.")
            }
            Self::Approval if prefs.approval => (
                "Tailscale device approval required",
                "A tailnet admin needs to approve this computer. Settings > Server in Rex Ox shows the status.",
            ),
            Self::Failure if prefs.failure => {
                ("Tailscale connection failed", "Open Settings > Server in Rex Ox to see what went wrong.")
            }
            _ => return None,
        };
        Some(NotificationRequest { summary: summary.into(), body: body.into(), urgency: Urgency::Normal, target: None })
    }
}

struct Transitions {
    seq: u64,
    previous: Option<Attention>,
}

impl Transitions {
    /// The snapshot and events must come from the same server connection.
    /// Every new connection starts silently, even if the server restarted.
    fn baseline(status: ServerStatus, seq: u64) -> Option<Self> {
        (!status.instance_id.is_empty())
            .then(|| Self { seq, previous: status.tailscale.as_ref().and_then(Attention::classify) })
    }

    fn event(&mut self, seq: u64, event: &Value) -> Option<Attention> {
        if seq <= self.seq || event["type"] != "tailscale_status_changed" {
            return None;
        }
        self.seq = seq;
        let current = Attention::classify(&TailscaleStatus::parse(&event["payload"]))?;
        // Unknown states don't clear an existing alert. A missing snapshot
        // needs a first known event as its baseline, not as a transition.
        let previous = self.previous.replace(current)?;
        (previous != current && current != Attention::Clear).then_some(current)
    }
}

pub(super) async fn watch_local(
    local_server: String,
    prefs: watch::Receiver<Preferences>,
    notices: mpsc::UnboundedSender<NotificationRequest>,
) {
    if !server::is_local(&local_server) {
        return;
    }
    // Watching the socket must never start a server, or follow a workspace
    // to a remote host. Read a new baseline whenever this stream breaks.
    loop {
        tokio::select! {
            () = notices.closed() => break,
            () = watch_connection(&local_server, &prefs, &notices) => {},
        }
        tokio::select! {
            () = notices.closed() => break,
            () = tokio::time::sleep(Duration::from_secs(3)) => {},
        }
    }
}

async fn watch_connection(
    endpoint: &str,
    prefs: &watch::Receiver<Preferences>,
    notices: &mpsc::UnboundedSender<NotificationRequest>,
) {
    let Ok((ctl, mut events)) = Control::connect_observer(endpoint, "rex-gui-tailscale").await else { return };
    // Subscribe first, then use the status reply's watermark to discard
    // events already covered by the snapshot. The observer never resumes.
    if ctl.call("session.attach_all", json!({"event_scope": "session"})).await.is_err() {
        return;
    }
    let Ok((snapshot, seq)) = ctl.call_seq("server.status", json!({})).await else { return };
    let mut transitions =
        Transitions::baseline(ServerStatus::parse(&snapshot), seq).unwrap_or(Transitions { seq, previous: None });
    let mut recovery = SnapshotRecovery::new(seq);
    while let Some(Event::Server { connection, seq, event, .. }) = events.recv().await {
        if DroppedState::from_event(&event) == Some(DroppedState::Tailscale) {
            recovery.invalidate(seq);
            if recovery.begin() {
                // Without a usable snapshot, the first valid event after the gap
                // sets a baseline. It isn't evidence that attention just changed.
                let baseline = ctl
                    .call_seq_on_connection(connection, "server.status", json!({}))
                    .await
                    .ok()
                    .and_then(|(status, watermark)| Transitions::baseline(ServerStatus::parse(&status), watermark))
                    .filter(|state| state.previous.is_some());
                transitions = if recovery.finish(baseline.as_ref().map(|state| state.seq)) {
                    baseline.expect("accepted status snapshot")
                } else {
                    Transitions { seq: transitions.seq.max(seq), previous: None }
                };
            }
            continue;
        }
        if event["type"] == "tailscale_status_changed" {
            recovery.observe(seq);
        }
        if let Some(attention) = transitions.event(seq, &event)
            && let Some(notice) = attention.notification(*prefs.borrow())
        {
            let _ = notices.send(notice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(instance: &str, status: Value, seq: u64) -> Option<Transitions> {
        Transitions::baseline(ServerStatus::parse(&json!({"instance_id": instance, "tailscale": status})), seq)
    }

    fn change(status: Value) -> Value {
        json!({"type": "tailscale_status_changed", "payload": status})
    }

    #[test]
    fn events_after_the_watermark_alert_only_on_entry() {
        let mut t = snapshot("fixture", json!({"state": "disabled"}), 7).unwrap();
        let login = change(json!({"state": "needs_login", "auth_url": "https://example.test/auth"}));
        let approval = change(json!({"state": "needs_machine_approval"}));
        let failure = change(json!({"state": "disabled", "error": "fixture error detail"}));
        assert_eq!(t.event(7, &login), None);
        assert_eq!(t.event(8, &login), Some(Attention::SignIn));
        assert_eq!(t.event(9, &login), None);
        assert_eq!(t.event(10, &approval), Some(Attention::Approval));
        assert_eq!(t.event(11, &failure), Some(Attention::Failure));
        assert_eq!(t.event(12, &change(json!({"state": "disabled", "error": "different detail"}))), None);
        assert_eq!(t.event(13, &change(json!({"state": "disabled", "error": "  "}))), None);
        assert_eq!(t.event(14, &failure), Some(Attention::Failure));
    }

    #[test]
    fn starting_with_a_notice_is_clear_until_a_later_failure_or_sign_in() {
        let mut t = snapshot("fixture", json!({"state": "disabled"}), 0).unwrap();
        let notice = change(json!({"state": "starting", "error": "fixture notice"}));
        let failure = change(json!({"state": "disabled", "error": "fixture error detail"}));
        let login = change(json!({"state": "needs_login"}));
        assert_eq!(t.event(1, &notice), None);
        assert_eq!(t.event(2, &failure), Some(Attention::Failure));
        assert_eq!(t.event(3, &login), Some(Attention::SignIn));
    }

    #[test]
    fn unknown_and_missing_fields_do_not_fabricate_a_transition() {
        let login = change(json!({"state": "needs_login"}));
        let mut t = snapshot("fixture", Value::Null, 0).unwrap();
        assert_eq!(t.event(1, &change(json!({"state": "unknown", "error": "fixture"}))), None);
        assert_eq!(t.event(2, &login), None);
        assert_eq!(t.event(3, &change(json!({}))), None);
        assert_eq!(t.event(4, &change(json!({"state": "unknown"}))), None);
        assert_eq!(t.event(5, &login), None);
        assert_eq!(t.event(6, &change(json!({"state": "running"}))), None);
        assert_eq!(t.event(7, &login), Some(Attention::SignIn));
        assert!(snapshot("", json!({"state": "disabled"}), 0).is_none());
    }

    #[test]
    fn pairing_status_and_paired_client_events_do_not_drive_tailnet_alerts() {
        let status = ServerStatus::parse(&json!({
            "instance_id": "fixture", "tailscale": {"state": "disabled"},
            "pairing": {"state": "starting", "error": "fixture-only detail", "request": {"code": "123456"}}
        }));
        let mut transitions = Transitions::baseline(status, 0).unwrap();
        assert_eq!(transitions.previous, Some(Attention::Clear));
        for (seq, kind) in [(1, "client_joined"), (2, "client_changed"), (3, "client_performed")] {
            let event =
                json!({"type": kind, "payload": {"principal": {"kind": "paired_device", "transport": "pairing"}}});
            assert_eq!(transitions.event(seq, &event), None);
        }
        let alert = transitions.event(4, &change(json!({"state": "needs_login"}))).unwrap();
        let notice = alert.notification(Preferences::from(&Settings::default())).unwrap();
        assert_eq!(notice.summary, "Tailscale sign-in required");
        assert_eq!(notice.body, "Open Settings > Server in Rex Ox to sign in.");
    }

    #[test]
    fn network_plugin_status_and_events_do_not_drive_tailnet_alerts() {
        let plugins = |state: &str| json!([{"network": "lab", "addresses": ["lab://alpha"], "state": state}]);
        let status = ServerStatus::parse(&json!({
            "instance_id": "fixture", "tailscale": {"state": "disabled"}, "network_plugins": plugins("needs_login")
        }));
        let mut t = Transitions::baseline(status, 0).unwrap();
        assert_eq!(t.previous, Some(Attention::Clear));
        let moved = |seq, state: &str| json!({"type": "network_plugins_changed", "seq": seq, "payload": {"network_plugins": plugins(state)}});
        for (seq, state) in [(1, "starting"), (2, "needs_login"), (3, "needs_approval"), (4, "failed")] {
            assert_eq!(t.event(seq, &moved(seq, state)), None);
        }
        assert_eq!(t.event(5, &change(json!({"state": "starting"}))), None);
        assert_eq!(t.event(6, &moved(6, "needs_login")), None);
        assert_eq!(t.event(7, &change(json!({"state": "needs_login"}))), Some(Attention::SignIn));
        assert_eq!(t.event(8, &moved(8, "running")), None);
        assert_eq!(t.event(9, &change(json!({"state": "needs_login"}))), None);
        let dropped = json!({"type": "event_dropped", "payload": {"event_type": "network_plugins_changed"}});
        assert_eq!(DroppedState::from_event(&dropped), None);
    }

    #[test]
    fn reconnect_and_restart_snapshots_do_not_alert() {
        let approval = json!({"state": "needs_machine_approval"});
        for id in ["same-instance", "new-instance"] {
            let mut t = snapshot(id, approval.clone(), 0).unwrap();
            assert_eq!(t.event(1, &change(approval.clone())), None);
            assert_eq!(t.event(2, &change(json!({"state": "disabled"}))), None);
            assert_eq!(t.event(3, &change(approval.clone())), Some(Attention::Approval));
        }
    }

    #[tokio::test]
    async fn failed_status_repair_allows_a_silent_baseline_on_the_same_connection() {
        use crate::workspace::tests::accept_test_peer;
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        for repair in [
            json!({"error": {"code": "internal", "status": 500, "message": "fixture"}}),
            json!({"payload": {"tailscale": {"state": "needs_login"}}}),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (_prefs, prefs) = watch::channel(Preferences::from(&Settings::default()));
            let (notices, mut received) = mpsc::unbounded_channel::<NotificationRequest>();
            let exercise = async {
                let mut peer = accept_test_peer(&listener, false).await;
                for (method, seq, mut reply) in [
                    ("session.attach_all", 1, json!({"payload": {}})),
                    (
                        "server.status",
                        2,
                        json!({"payload": {
                            "instance_id":"fixture", "tailscale":{"state":"disabled"}
                        }}),
                    ),
                    ("server.status", 4, repair),
                ] {
                    if seq == 4 {
                        let hint = json!({"type":"event", "seq":3, "payload":{
                            "type":"event_dropped", "payload":{"event_type":"tailscale_status_changed"}
                        }});
                        peer.send(Message::text(hint.to_string())).await.unwrap();
                    }
                    let wire = peer.next().await.unwrap().unwrap().into_text().unwrap();
                    let request: Value = serde_json::from_str(wire.as_str()).unwrap();
                    assert_eq!(request["method"], method);
                    reply["type"] = json!("response");
                    reply["id"] = request["id"].clone();
                    reply["seq"] = json!(seq);
                    peer.send(Message::text(reply.to_string())).await.unwrap();
                }
                for (seq, status) in [
                    (5, json!({"state":"unknown"})),
                    (6, json!({"state":"needs_login"})),
                    (7, json!({"state":"needs_login"})),
                    (8, json!({"state":"needs_machine_approval"})),
                    (9, json!({"state":"disabled", "error":"fixture failure"})),
                ] {
                    let wire = json!({"type":"event", "seq":seq, "payload":change(status)});
                    peer.send(Message::text(wire.to_string())).await.unwrap();
                }
                assert_eq!(received.recv().await.unwrap().summary, "Tailscale device approval required");
                assert_eq!(received.recv().await.unwrap().summary, "Tailscale connection failed");
            };
            tokio::time::timeout(Duration::from_secs(2), async {
                tokio::select! {
                    () = watch_connection(&endpoint, &prefs, &notices) => panic!("observer disconnected"),
                    () = exercise => {},
                }
            })
            .await
            .expect("notifications recovered on the original connection");
        }
    }

    #[test]
    fn master_and_individual_switches_gate_delivery() {
        for (attention, disabled) in [
            (Attention::SignIn, Settings { tailscale_sign_in_notifications: false, ..Settings::default() }),
            (Attention::Approval, Settings { tailscale_device_approval_notifications: false, ..Settings::default() }),
            (Attention::Failure, Settings { tailscale_failure_notifications: false, ..Settings::default() }),
        ] {
            assert!(attention.notification(Preferences::from(&Settings::default())).is_some());
            assert!(attention.notification(Preferences::from(&disabled)).is_none());
            let master_off = Settings { show_system_notifications: false, ..Settings::default() };
            assert!(attention.notification(Preferences::from(&master_off)).is_none());
        }
    }
}
