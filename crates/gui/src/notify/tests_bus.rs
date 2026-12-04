use std::sync::{Mutex, atomic::AtomicU32};

use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::oneshot,
    time::timeout,
};
use zbus::{Address, Connection, connection::Builder, message::Header, object_server::ResponseDispatchNotifier};

use super::*;

struct Call {
    id: u32,
    caller: String,
    summary: String,
    actions: Vec<String>,
}

struct Daemon {
    calls: mpsc::UnboundedSender<Call>,
    next_id: AtomicU32,
    hold: Mutex<Option<HeldReply>>,
    capabilities: &'static [&'static str],
}

struct HeldReply {
    release: oneshot::Receiver<()>,
    dispatched: oneshot::Sender<()>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Daemon {
    fn get_capabilities(&self) -> Vec<&str> {
        self.capabilities.to_vec()
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        _app: &str,
        replace: u32,
        _icon: &str,
        summary: &str,
        _body: &str,
        actions: Vec<&str>,
        _hints: HashMap<&str, Variant<'_>>,
        _expires: i32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> ResponseDispatchNotifier<u32> {
        assert_eq!(replace, 0);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let hold = if summary == "late" { self.hold.lock().unwrap().take() } else { None };
        let caller = header.sender().unwrap().to_string();
        let actions = actions.into_iter().map(Into::into).collect();
        self.calls.send(Call { id, caller, summary: summary.into(), actions }).unwrap();
        if let Some(hold) = hold {
            hold.release.await.unwrap();
            return ResponseDispatchNotifier::followed_by(id, connection, async move {
                let _ = hold.dispatched.send(());
            });
        }
        ResponseDispatchNotifier::new(id).0
    }
}

const FOCUS: [&str; 2] = ["default", "Focus"];

async fn serve(
    address: &Address,
    calls: mpsc::UnboundedSender<Call>,
    first_id: u32,
    hold: Option<HeldReply>,
    capabilities: &'static [&'static str],
) -> Connection {
    let daemon = Daemon { calls, next_id: AtomicU32::new(first_id), hold: Mutex::new(hold), capabilities };
    Builder::address(address.clone()).name(DBUS_DEST).serve_at(DBUS_PATH, daemon).build().await.unwrap()
}

fn alert(requests: &mpsc::UnboundedSender<NotificationRequest>, summary: &str) {
    requests
        .send(NotificationRequest {
            summary: summary.into(),
            body: String::new(),
            urgency: Urgency::Normal,
            target: Some(NotificationTarget {
                source: WindowId::from(1),
                host: "host".into(),
                session: "session".into(),
                block: Some(summary.into()),
            }),
        })
        .unwrap();
}

async fn activate(daemon: &Connection, call: &Call, token: &str) {
    // GNOME directs actions to the original sender, even for grouped alerts.
    let destination = Some(call.caller.as_str());
    daemon.emit_signal(destination, DBUS_PATH, DBUS_IFACE, "ActivationToken", &(call.id, token)).await.unwrap();
    daemon.emit_signal(destination, DBUS_PATH, DBUS_IFACE, "ActionInvoked", &(call.id, "default")).await.unwrap();
}

async fn round_trip(
    address: &Address,
    requests: &mpsc::UnboundedSender<NotificationRequest>,
    activations: &mut mpsc::UnboundedReceiver<NotificationActivation>,
    first_id: u32,
    click_before_next: bool,
) {
    let (calls, mut seen) = mpsc::unbounded_channel();
    let (release, wait_for_release) = oneshot::channel();
    let (dispatched, wait_for_dispatch) = oneshot::channel();
    let hold = HeldReply { release: wait_for_release, dispatched };
    let daemon = serve(address, calls, first_id, Some(hold), &["actions"]).await;
    let send = |summary: &str| alert(requests, summary);
    let click = async |call: &Call, token: &str| {
        assert_eq!(call.actions, FOCUS);
        activate(&daemon, call, token).await;
    };

    send("warm");
    let warm = seen.recv().await.unwrap();
    send("late");
    let late = seen.recv().await.unwrap();
    assert_eq!(late.caller, warm.caller, "the reply must be withheld on a warm connection");
    let mut next = None;
    if click_before_next {
        tokio::time::sleep(DBUS_TIMEOUT + Duration::from_millis(300)).await;
    } else {
        send("next");
        // The deadline lets the next alert through even while the daemon holds the reply.
        let call = timeout(DBUS_TIMEOUT * 2, seen.recv()).await.expect("next alert stalled").unwrap();
        assert_eq!(call.summary, "next");
        next = Some(call);
    }
    release.send(()).unwrap();
    wait_for_dispatch.await.unwrap();
    assert!(seen.try_recv().is_err(), "the warm connection sent the late alert again");

    click(&late, "late-token").await;
    click(&warm, "warm-token").await;
    let activated = timeout(Duration::from_secs(2), activations.recv()).await.expect("warm click lost").unwrap();
    assert_eq!(activated.target.block.as_deref(), Some("warm"));
    assert_eq!(activated.token.as_deref(), Some("warm-token"));

    let next = if let Some(next) = next {
        next
    } else {
        send("next");
        seen.recv().await.unwrap()
    };
    assert_eq!(next.summary, "next");
    assert_eq!(next.caller, warm.caller, "grouped alerts must keep their sender identity");
    click(&next, "next-token").await;
    let activated = activations.recv().await.unwrap();
    assert_eq!(activated.target.block.as_deref(), Some("next"));
    assert_eq!(activated.token.as_deref(), Some("next-token"));

    send("equal");
    send("equal");
    for id in next.id + 1..=next.id + 2 {
        let call = seen.recv().await.unwrap();
        assert_eq!((call.id, call.summary.as_str()), (id, "equal"));
        assert_eq!(call.actions, FOCUS);
    }
    // Wait until both equal alerts have replies before leaving their IDs behind.
    send("barrier");
    let barrier = seen.recv().await.unwrap();
    assert_eq!(barrier.summary, "barrier");
    click(&barrier, "barrier-token").await;
    assert_eq!(activations.recv().await.unwrap().token.as_deref(), Some("barrier-token"));
    assert!(daemon.release_name(DBUS_DEST).await.unwrap());
    daemon.close().await.unwrap();
}

async fn start_bus(address: &Address) -> tokio::process::Child {
    let mut bus = tokio::process::Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
        .arg(format!("--address={address}"))
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(bus.stdout.take().unwrap()).read_line(&mut ready).await.unwrap();
    assert!(!ready.is_empty(), "private bus failed to start");
    bus
}

fn bus_path() -> (tempfile::TempDir, Address) {
    let tmp = std::env::var_os("TMPDIR").unwrap_or_else(|| "/var/tmp".into());
    let dir = tempfile::tempdir_in(tmp).unwrap();
    let address = format!("unix:path={}", dir.path().join("bus").display()).parse().unwrap();
    (dir, address)
}

#[tokio::test]
async fn late_reply_is_not_replayed_on_a_private_bus_even_after_daemon_restart() {
    let (_dir, address) = bus_path();
    timeout(Duration::from_secs(25), async {
        let mut bus = start_bus(&address).await;
        let private = address.clone();
        let (requests, rx) = mpsc::unbounded_channel();
        let (activated, mut activations) = mpsc::unbounded_channel();
        let notifier = tokio::spawn(run_notifier(rx, activated, async move || {
            connect_dbus(notification_connection(Builder::address(private.clone()))).await
        }));
        round_trip(&address, &requests, &mut activations, 1, true).await;
        // The restarted daemon can reuse an ID the old daemon did not close.
        round_trip(&address, &requests, &mut activations, 4, false).await;
        drop(requests);
        notifier.await.unwrap();
        assert!(activations.recv().await.is_none());
        bus.kill().await.unwrap();
    })
    .await
    .expect("private notification bus test timed out");
}

#[tokio::test]
async fn first_new_alert_reaches_a_replacement_bus() {
    let (_dir, address) = bus_path();
    timeout(Duration::from_secs(10), async {
        let mut bus = start_bus(&address).await;
        let (requests, rx) = mpsc::unbounded_channel();
        let (activated, mut activations) = mpsc::unbounded_channel();
        let (connections, mut accepted) = mpsc::unbounded_channel();
        let private = address.clone();
        let notifier = tokio::spawn(run_notifier(rx, activated, async move || {
            connect_dbus(async {
                let conn = notification_connection(Builder::address(private.clone())).await?;
                connections.send(conn.clone()).unwrap();
                Ok(conn)
            })
            .await
        }));
        for summary in ["warm", "after restart"] {
            let (calls, mut seen) = mpsc::unbounded_channel();
            let daemon = serve(&address, calls, 1, None, &["actions"]).await;
            alert(&requests, summary);
            let call = timeout(Duration::from_secs(4), seen.recv()).await.expect("first alert was lost").unwrap();
            assert_eq!(call.summary, summary);
            assert_eq!(call.actions, FOCUS);
            // A successful action proves Notify completed before the bus is stopped.
            daemon
                .emit_signal(Some(call.caller.as_str()), DBUS_PATH, DBUS_IFACE, "ActionInvoked", &(call.id, "default"))
                .await
                .unwrap();
            assert!(activations.recv().await.is_some());
            let conn = accepted.recv().await.unwrap();
            if summary == "warm" {
                bus.kill().await.unwrap();
                conn.closed().await;
                bus = start_bus(&address).await;
            }
        }
        drop(requests);
        notifier.await.unwrap();
        bus.kill().await.unwrap();
    })
    .await
    .expect("bus replacement test timed out");
}

#[tokio::test]
async fn focus_action_follows_the_capabilities_of_a_replacement_daemon() {
    let (_dir, address) = bus_path();
    timeout(Duration::from_secs(25), async {
        let mut bus = start_bus(&address).await;
        let private = address.clone();
        let (requests, rx) = mpsc::unbounded_channel();
        let (activated, mut activations) = mpsc::unbounded_channel();
        let notifier = tokio::spawn(run_notifier(rx, activated, async move || {
            connect_dbus(notification_connection(Builder::address(private.clone()))).await
        }));
        let (calls, mut seen) = mpsc::unbounded_channel();

        let plain = serve(&address, calls.clone(), 1, None, &["body"]).await;
        alert(&requests, "warm");
        let warm = seen.recv().await.unwrap();
        assert!(warm.actions.is_empty(), "a daemon without actions was offered {:?}", warm.actions);
        assert!(plain.release_name(DBUS_DEST).await.unwrap());
        plain.close().await.unwrap();

        // The replacement reuses the first daemon's ID and holds one reply past the deadline.
        let (release, wait_for_release) = oneshot::channel();
        let (dispatched, wait_for_dispatch) = oneshot::channel();
        let hold = HeldReply { release: wait_for_release, dispatched };
        let replacement = serve(&address, calls.clone(), 1, Some(hold), &["body", "actions"]).await;
        alert(&requests, "late");
        let late = seen.recv().await.unwrap();
        assert_eq!(late.caller, warm.caller, "the sender must survive a daemon restart");
        alert(&requests, "next");
        let next = timeout(DBUS_TIMEOUT * 2, seen.recv()).await.expect("next alert stalled").unwrap();
        assert_eq!(next.summary, "next");
        assert_eq!(next.actions, FOCUS, "the replacement daemon advertises actions");
        release.send(()).unwrap();
        wait_for_dispatch.await.unwrap();
        assert!(seen.try_recv().is_err(), "the late alert was sent again");

        activate(&replacement, &late, "late-token").await;
        activate(&replacement, &next, "next-token").await;
        let activated = timeout(Duration::from_secs(2), activations.recv()).await.expect("Focus click lost").unwrap();
        assert_eq!(activated.target.block.as_deref(), Some("next"));
        assert_eq!(activated.token.as_deref(), Some("next-token"));
        assert!(replacement.release_name(DBUS_DEST).await.unwrap());
        replacement.close().await.unwrap();

        // A replacement without actions must not be offered the previous daemon's Focus action.
        let _plain = serve(&address, calls, 1, None, &["body"]).await;
        alert(&requests, "after downgrade");
        let downgraded = seen.recv().await.unwrap();
        assert!(downgraded.actions.is_empty(), "a daemon without actions was offered {:?}", downgraded.actions);

        drop(requests);
        notifier.await.unwrap();
        assert!(activations.recv().await.is_none());
        bus.kill().await.unwrap();
    })
    .await
    .expect("daemon replacement capability test timed out");
}
