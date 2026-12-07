use std::{
    collections::HashMap,
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use ashpd::{
    zbus::{self, message::Header},
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::mpsc,
};

use super::*;

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
type Dict = HashMap<String, OwnedValue>;
type Keys = Vec<(String, Dict)>;

async fn step<T>(name: &str, fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .unwrap_or_else(|_| panic!("portal test step '{name}' timed out"))
}

async fn wait_for_owner_release(name: &str, service: &Connection) {
    step(name, async {
        let daemon = fdo::DBusProxy::new(service).await.unwrap();
        while daemon.name_has_owner(OWNER.try_into().unwrap()).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

fn string(s: &str) -> OwnedValue {
    Value::from(s).try_into().unwrap()
}
fn keys(trigger: &str) -> Keys {
    vec![(
        ID.into(),
        Dict::from([
            ("description".into(), string("Toggle Visibility")),
            ("trigger_description".into(), string(trigger)),
        ]),
    )]
}

struct BackendSession;

#[zbus::interface(name = "org.freedesktop.impl.portal.Session", crate = "ashpd::zbus")]
impl BackendSession {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        0
    }
}

struct Fixture {
    code: Arc<AtomicU32>,
    bound: UnboundedSender<OwnedObjectPath>,
}
fn handle(header: &Header<'_>, kind: &str, opts: &Dict, key: &str) -> OwnedObjectPath {
    let sender = header.sender().unwrap().as_str().trim_start_matches(':').replace('.', "_");
    let token = <&str>::try_from(&opts[key]).unwrap();
    format!("{DESKTOP}/{kind}/{sender}/{token}").try_into().unwrap()
}

#[zbus::interface(name = "org.freedesktop.portal.GlobalShortcuts", crate = "ashpd::zbus")]
impl Fixture {
    async fn create_session(
        &self,
        opts: Dict,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] c: &Connection,
    ) -> OwnedObjectPath {
        let session = handle(&h, "session", &opts, "session_handle_token");
        let request = handle(&h, "request", &opts, "handle_token");
        c.object_server().at(&session, BackendSession).await.unwrap();
        let data = Dict::from([("session_handle".into(), string(session.as_str()))]);
        c.emit_signal(h.sender().cloned(), &request, "org.freedesktop.portal.Request", "Response", &(0u32, data))
            .await
            .unwrap();
        request
    }
    async fn bind_shortcuts(
        &self,
        session: OwnedObjectPath,
        shortcuts: Keys,
        _parent: String,
        opts: Dict,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] c: &Connection,
    ) -> OwnedObjectPath {
        assert_eq!(shortcuts.len(), 1);
        assert_eq!(shortcuts[0].0, ID);
        let request = handle(&h, "request", &opts, "handle_token");
        let mode = self.code.load(Ordering::Relaxed);
        let grants = if mode == 2 { vec![] } else { keys("Alt+F9") };
        let data = Dict::from([("shortcuts".into(), Value::new(grants).try_into().unwrap())]);
        c.emit_signal(
            h.sender().cloned(),
            &request,
            "org.freedesktop.portal.Request",
            "Response",
            &(u32::from(mode == 1), data),
        )
        .await
        .unwrap();
        self.bound.send(session).unwrap();
        request
    }
}

#[tokio::test]
async fn grants_conflicts_changes_duplicates_revocation_and_quit_on_private_bus() {
    let profile = tempfile::Builder::new()
        .prefix("shortcut-")
        .tempdir_in(std::env::var_os("TMPDIR").unwrap_or_else(|| "/var/tmp".into()))
        .unwrap();
    let (_dir, mut daemon) = crate::test_bus::private_bus();
    tokio::time::timeout(Duration::from_secs(60), async {
        let mut address = String::new();
        step("bus start", BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address)).await.unwrap();
        let bus = || zbus::connection::Builder::address(address.trim()).unwrap();
        let (bound, mut sessions) = mpsc::unbounded_channel();
        let code = Arc::new(AtomicU32::new(0));
        let service = step(
            "service connection",
            bus()
                .name(SERVICE)
                .unwrap()
                .name(GNOME)
                .unwrap()
                .serve_at(DESKTOP, Fixture { bound, code: code.clone() })
                .unwrap()
                .build(),
        )
        .await
        .unwrap();
        let (events, mut received) = mpsc::unbounded_channel();
        let pref = profile.path().join("enabled");
        let start = || {
            let events = events.clone();
            let pref = pref.clone();
            let conn = bus().build();
            tokio::spawn(async move {
                let portal = GlobalShortcuts::with_connection(conn.await.unwrap()).await.unwrap();
                listen(&portal, None, &events, Some(&pref)).await
            })
        };
        for (mode, error) in [(1, "did not approve"), (2, "No key was granted")] {
            if mode == 2 {
                wait_for_owner_release("owner release before empty grant", &service).await;
            }
            code.store(mode, Ordering::Relaxed);
            let result = step(if mode == 1 { "denied portal reply" } else { "empty grant portal reply" }, start())
                .await
                .unwrap()
                .unwrap_err();
            assert!(result.to_string().contains(error), "{result:#}");
            step("rejected session notification", sessions.recv()).await.unwrap();
            assert!(!pref.exists());
        }
        code.store(0, Ordering::Relaxed);
        wait_for_owner_release("owner release before grant", &service).await;
        let granted = start();
        let session = step("granted session notification", sessions.recv()).await.unwrap();
        step("initial grant status", async {
            assert!(matches!(received.recv().await,Some(Event::Status(Status::On(t))) if t=="Alt+F9"));
        })
        .await;
        step("conflicting portal reply", async {
            assert_eq!(
                start().await.unwrap().unwrap_err().to_string(),
                "Another instance of Rex Ox is using the desktop shortcut."
            );
        })
        .await;
        async fn signal(c: &Connection, path: &OwnedObjectPath, member: &str, t: u64) {
            let opts = Dict::from([("activation_token".into(), string("fixture-token"))]);
            c.emit_signal(None::<&str>, DESKTOP, IFACE, member, &(path, ID, t, opts)).await.unwrap();
        }
        step("foreign activation signal", signal(&service, &"/foreign".try_into().unwrap(), "Activated", 1)).await;
        for (member, time) in [
            ("Activated", 1),
            ("Activated", 1),
            ("Activated", 2),
            ("Deactivated", 3),
            ("Activated", 1),
            ("Activated", 4),
        ] {
            step(&format!("{member} signal {time}"), signal(&service, &session, member, time)).await;
        }
        step(
            "shortcut change signal",
            service.emit_signal(None::<&str>, DESKTOP, IFACE, "ShortcutsChanged", &(&session, keys("Super+R"))),
        )
        .await
        .unwrap();
        for _ in 0..2 {
            step("activation event", async {
                assert!(matches!(received.recv().await,Some(Event::Activate(t)) if t=="fixture-token"));
            })
            .await;
        }
        step("changed shortcut status", async {
            assert!(matches!(received.recv().await,Some(Event::Status(Status::On(t))) if t=="Super+R"));
        })
        .await;
        assert!(pref.exists());
        let cleared = vec![(ID, Dict::from([("description".into(), string("Toggle Visibility"))]))];
        step(
            "revocation signal",
            service.emit_signal(None::<&str>, DESKTOP, IFACE, "ShortcutsChanged", &(&session, cleared)),
        )
        .await
        .unwrap();
        step("revocation reply", async {
            assert!(granted.await.unwrap().unwrap_err().to_string().contains("removed"));
        })
        .await;
        assert!(!pref.exists());
        wait_for_owner_release("owner release before unauthorized session", &service).await;
        let no_token = start();
        let session = step("unauthorized session notification", sessions.recv()).await.unwrap();
        step("unauthorized session status", async {
            assert!(matches!(received.recv().await, Some(Event::Status(Status::On(_)))));
        })
        .await;
        step(
            "activation without token signal",
            service.emit_signal(None::<&str>, DESKTOP, IFACE, "Activated", &(&session, ID, 5u64, Dict::new())),
        )
        .await
        .unwrap();
        step("unauthorized activation reply", async {
            assert!(no_token.await.unwrap().unwrap_err().to_string().contains("did not authorize"));
        })
        .await;
        assert!(!pref.exists());

        wait_for_owner_release("owner release before quit session", &service).await;
        let listening = start();
        step("quit session notification", sessions.recv()).await.unwrap();
        step("quit session status", async {
            assert!(matches!(received.recv().await, Some(Event::Status(Status::On(_)))));
        })
        .await;
        listening.abort();
        step("listener cancellation", async {
            assert!(listening.await.unwrap_err().is_cancelled());
        })
        .await;
        let daemon = step("bus proxy", fdo::DBusProxy::new(&service)).await.unwrap();
        step("owner release", async {
            while daemon.name_has_owner(OWNER.try_into().unwrap()).await.unwrap() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(pref.exists(), "quit releases the grant but remembers the opt-in");
    })
    .await
    .expect("desktop portal test timed out");
    daemon.kill().await.unwrap();
}
