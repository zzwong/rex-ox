//! One read-only subscription to This Computer, independent of workspace focus.

use std::time::Duration;

use rex_core::{
    control::{Control, Event},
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
            _ if status.error.is_some() => Self::Failure,
            TailscaleState::NeedsLogin => Self::SignIn,
            TailscaleState::NeedsMachineApproval => Self::Approval,
            _ => Self::Clear,
        })
    }

    fn notification(self, prefs: Preferences) -> Option<NotificationRequest> {
        let (summary, body) = match self {
            Self::SignIn if prefs.sign_in => {
                ("Tailscale sign-in required", "Open Settings > Server in Rex to sign in.")
            }
            Self::Approval if prefs.approval => (
                "Tailscale device approval required",
                "A tailnet admin needs to approve this computer. Settings > Server in Rex shows the status.",
            ),
            Self::Failure if prefs.failure => {
                ("Tailscale connection failed", "Open Settings > Server in Rex to see what went wrong.")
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
    let mut transitions = Transitions::baseline(ServerStatus::parse(&snapshot), seq);
    while let Some(Event::Server { seq, event, .. }) = events.recv().await {
        if let Some(attention) = transitions.as_mut().and_then(|state| state.event(seq, &event))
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
        assert_eq!(notice.body, "Open Settings > Server in Rex to sign in.");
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
