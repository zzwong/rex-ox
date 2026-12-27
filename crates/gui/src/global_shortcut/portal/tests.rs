use std::future::Future;

use ashpd::{
    zbus::{self, message::Header},
    zvariant::Value,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::{mpsc, oneshot},
};

use super::*;

const IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
const VIS: Action = Action::Visibility;
const QUICK: Action = Action::QuickTerminal;

async fn step<T>(name: &str, fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .unwrap_or_else(|_| panic!("portal test step '{name}' timed out"))
}

fn string(s: &str) -> OwnedValue {
    Value::from(s).try_into().unwrap()
}

fn keys(entries: &[(Action, Option<&str>)]) -> Bindings {
    entries
        .iter()
        .map(|(action, key)| {
            let mut props = Properties::from([("description".into(), string(action.purpose()))]);
            if let Some(key) = key {
                props.insert("trigger_description".into(), string(key));
            }
            (action.id().into(), props)
        })
        .collect()
}

struct BackendSession;
#[zbus::interface(name = "org.freedesktop.impl.portal.Session", crate = "ashpd::zbus")]
impl BackendSession {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        0
    }
}

struct FrontendSession;
#[zbus::interface(name = "org.freedesktop.portal.Session", crate = "ashpd::zbus")]
impl FrontendSession {
    fn close(&self) {}
}

struct PendingRequest(Option<oneshot::Sender<()>>);
#[zbus::interface(name = "org.freedesktop.portal.Request", crate = "ashpd::zbus")]
impl PendingRequest {
    fn close(&mut self) {
        if let Some(closed) = self.0.take() {
            let _ = closed.send(());
        }
    }
}

struct BindCall {
    session: OwnedObjectPath,
    request: OwnedObjectPath,
    ids: Vec<String>,
    closed: oneshot::Receiver<()>,
}

struct Fixture(UnboundedSender<BindCall>);

fn handle(header: &Header<'_>, kind: &str, opts: &Properties, key: &str) -> OwnedObjectPath {
    let sender = header.sender().unwrap().as_str().trim_start_matches(':').replace('.', "_");
    let token = <&str>::try_from(&opts[key]).unwrap();
    format!("{DESKTOP}/{kind}/{sender}/{token}").try_into().unwrap()
}

#[zbus::interface(name = "org.freedesktop.portal.GlobalShortcuts", crate = "ashpd::zbus")]
impl Fixture {
    async fn create_session(
        &self,
        opts: Properties,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] c: &Connection,
    ) -> OwnedObjectPath {
        let session = handle(&h, "session", &opts, "session_handle_token");
        let request = handle(&h, "request", &opts, "handle_token");
        c.object_server().at(&session, BackendSession).await.unwrap();
        c.object_server().at(&session, FrontendSession).await.unwrap();
        let data = Properties::from([("session_handle".into(), string(session.as_str()))]);
        c.emit_signal(h.sender().cloned(), &request, "org.freedesktop.portal.Request", "Response", &(0u32, data))
            .await
            .unwrap();
        request
    }

    async fn bind_shortcuts(
        &self,
        session: OwnedObjectPath,
        shortcuts: Bindings,
        _parent: String,
        opts: Properties,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] c: &Connection,
    ) -> OwnedObjectPath {
        let request = handle(&h, "request", &opts, "handle_token");
        let (closed, observed) = oneshot::channel();
        c.object_server().at(&request, PendingRequest(Some(closed))).await.unwrap();
        let ids = shortcuts.into_iter().map(|(id, _)| id).collect();
        self.0.send(BindCall { session, request: request.clone(), ids, closed: observed }).unwrap();
        request
    }
}

struct Lab {
    _dir: tempfile::TempDir,
    _daemon: tokio::process::Child,
    _profile: tempfile::TempDir,
    address: String,
    service: Connection,
    calls: UnboundedReceiver<BindCall>,
    paths: [PathBuf; 2],
}

impl Lab {
    async fn start() -> Self {
        let (_dir, mut daemon) = crate::test_bus::private_bus();
        let mut address = String::new();
        step("bus start", BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address)).await.unwrap();
        let address = address.trim().to_owned();
        let (send, calls) = mpsc::unbounded_channel();
        let service = step(
            "service connection",
            zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .name(SERVICE)
                .unwrap()
                .name(GNOME)
                .unwrap()
                .serve_at(DESKTOP, Fixture(send))
                .unwrap()
                .build(),
        )
        .await
        .unwrap();
        let profile = tempfile::Builder::new().prefix("shortcut-").tempdir_in("/var/tmp").unwrap();
        let paths = Action::ALL.map(|a| profile.path().join(a.marker()));
        Self { _dir, _daemon: daemon, _profile: profile, address, service, calls, paths }
    }

    fn worker(&self) -> Worker {
        let (send, requests) = mpsc::unbounded_channel();
        let (events, received) = mpsc::unbounded_channel();
        let preferences = self.paths.each_ref().map(|path| Arc::new(Preference::new(Some(path.clone()))));
        let slots = preferences.clone().map(Slot::new);
        let address = self.address.clone();
        let task = tokio::spawn(async move {
            run_ready(requests, events, slots, move || {
                let address = address.clone();
                async move {
                    let connection = zbus::connection::Builder::address(address.as_str())?.build().await?;
                    Ok(GlobalShortcuts::with_connection(connection).await?)
                }
            })
            .await;
        });
        Worker { send, received, task, preferences }
    }

    async fn bind(&mut self, actions: &[Action]) -> BindCall {
        let call = step("BindShortcuts", self.calls.recv()).await.unwrap();
        assert_eq!(call.ids, actions.iter().map(|a| a.id()).collect::<Vec<_>>());
        call
    }

    async fn reply(&self, call: &BindCall, code: u32, entries: &[(Action, Option<&str>)]) {
        let data = Properties::from([("shortcuts".into(), Value::new(keys(entries)).try_into().unwrap())]);
        step(
            "response",
            self.service.emit_signal(
                None::<&str>,
                &call.request,
                "org.freedesktop.portal.Request",
                "Response",
                &(code, data),
            ),
        )
        .await
        .unwrap();
    }

    async fn changed(&self, call: &BindCall, entries: &[(Action, Option<&str>)]) {
        step(
            "change",
            self.service.emit_signal(None::<&str>, DESKTOP, IFACE, "ShortcutsChanged", &(&call.session, keys(entries))),
        )
        .await
        .unwrap();
    }

    async fn key(&self, call: &BindCall, action: Action, signal: &str, stamp: u64, token: Option<&str>) {
        let props = Properties::from_iter(token.map(|t| ("activation_token".into(), string(t))));
        step(
            "key event",
            self.service.emit_signal(None::<&str>, DESKTOP, IFACE, signal, &(&call.session, action.id(), stamp, props)),
        )
        .await
        .unwrap();
    }

    fn opted_in(&self, action: Action) -> bool {
        self.paths[action as usize].exists()
    }

    async fn contender_queued(&self) {
        step("shortcut owner queued", async {
            let bus = fdo::DBusProxy::new(&self.service).await.unwrap();
            while bus.list_queued_owners(OWNER.try_into().unwrap()).await.unwrap().len() < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    async fn released(&self) {
        step("owner release", async {
            let bus = fdo::DBusProxy::new(&self.service).await.unwrap();
            while bus.name_has_owner(OWNER.try_into().unwrap()).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }
}

struct Worker {
    send: UnboundedSender<Request>,
    received: UnboundedReceiver<Event>,
    task: tokio::task::JoinHandle<()>,
    preferences: Preferences,
}

impl Worker {
    fn enable(&self, action: Action, revision: u64) {
        let (parent, reply) = oneshot::channel();
        parent.send(None).unwrap();
        self.send.send(Request(action, revision, Change::Enable(reply))).ok().unwrap();
    }

    fn disable(&self, action: Action, revision: u64) {
        let request = Request::new(action, revision, Change::Disable(action.purpose()), Some(&self.preferences));
        self.send.send(request).ok().unwrap();
    }

    async fn waiting(&mut self, action: Action, revision: u64) {
        self.status(action, revision, |s| s == Status::Waiting).await;
    }

    async fn status(&mut self, action: Action, revision: u64, check: impl FnOnce(Status) -> bool) {
        match step("status", self.received.recv()).await.unwrap() {
            Event::Status(a, v, state) => {
                assert_eq!((a, v), (action, revision), "{state:?}");
                assert!(check(state.clone()), "{state:?}");
            }
            Event::Activate(..) => panic!("expected status, got activation"),
        }
    }

    async fn on(&mut self, action: Action, revision: u64, trigger: &str) {
        self.status(action, revision, |s| s == Status::On(trigger.into())).await;
    }

    async fn off(&mut self, action: Action, revision: u64, reason: &str) {
        self.status(action, revision, |s| matches!(s, Status::Off(detail) if detail.contains(reason))).await;
    }

    async fn activation(&mut self, action: Action, token: &str) -> Activation {
        match step("activation", self.received.recv()).await.unwrap() {
            Event::Activate(event, received) => {
                assert_eq!(event.action, action);
                assert_eq!(received, token);
                event
            }
            Event::Status(_, _, status) => panic!("expected activation, got {status:?}"),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn shared_grant_routes_both_actions_and_rebinding_revokes_only_the_changed_key() {
    let mut lab = Lab::start().await;
    for path in &lab.paths {
        remember(Some(path), true);
    }
    let mut worker = lab.worker();
    for action in Action::ALL {
        worker.waiting(action, 0).await;
    }
    let call = lab.bind(&[VIS, QUICK]).await;
    lab.reply(&call, 0, &[(VIS, Some("Alt+F8")), (QUICK, Some("Alt+F9"))]).await;
    worker.on(VIS, 0, "Alt+F8").await;
    worker.on(QUICK, 0, "Alt+F9").await;
    lab.key(&call, VIS, "Activated", 1, Some("visibility")).await;
    lab.key(&call, QUICK, "Activated", 1, Some("quick")).await;
    let visibility = worker.activation(VIS, "visibility").await;
    let quick = worker.activation(QUICK, "quick").await;
    lab.key(&call, QUICK, "Activated", 2, Some("repeat")).await;
    lab.key(&call, QUICK, "Deactivated", 3, None).await;
    lab.key(&call, QUICK, "Activated", 1, Some("duplicate")).await;
    lab.changed(&call, &[(VIS, Some("Alt+F8")), (QUICK, Some("Super+R"))]).await;
    worker.on(QUICK, 0, "Super+R").await;
    assert!(visibility.grant.upgrade().is_some());
    assert!(quick.grant.upgrade().is_none());
    lab.key(&call, VIS, "Activated", 4, Some("visibility still held")).await;
    lab.key(&call, QUICK, "Activated", 4, Some("rebound")).await;
    let rebound = worker.activation(QUICK, "rebound").await;
    lab.changed(&call, &[(VIS, Some("Alt+F8")), (QUICK, None)]).await;
    worker.off(QUICK, 0, "removed").await;
    assert!(rebound.grant.upgrade().is_none());
    assert!(!lab.opted_in(QUICK));
    assert!(lab.opted_in(VIS));
    lab.key(&call, QUICK, "Activated", 5, Some("revoked")).await;
    lab.key(&call, VIS, "Deactivated", 6, None).await;
    lab.key(&call, VIS, "Activated", 7, Some("unchanged")).await;
    worker.activation(VIS, "unchanged").await;
}

#[tokio::test]
async fn cancelled_or_denied_offer_recovers_visibility_and_rejects_late_events() {
    let mut lab = Lab::start().await;
    remember(Some(&lab.paths[VIS as usize]), true);
    let mut worker = lab.worker();
    worker.waiting(VIS, 0).await;
    worker.off(QUICK, 0, QUICK.purpose()).await;
    let initial = lab.bind(&[VIS]).await;
    lab.reply(&initial, 0, &[(VIS, Some("Alt+F8"))]).await;
    worker.on(VIS, 0, "Alt+F8").await;
    lab.key(&initial, VIS, "Activated", 1, Some("initial")).await;
    let old = worker.activation(VIS, "initial").await;

    worker.enable(QUICK, 1);
    worker.waiting(VIS, 0).await;
    let mut pending = lab.bind(&[VIS, QUICK]).await;
    assert!(old.grant.upgrade().is_none());
    worker.disable(QUICK, 2);
    step("pending request is closed", &mut pending.closed).await.unwrap();
    worker.off(QUICK, 2, QUICK.purpose()).await;
    assert!(lab.opted_in(VIS));
    let restored = lab.bind(&[VIS]).await;
    lab.reply(&pending, 0, &[(VIS, Some("Alt+F8")), (QUICK, Some("Alt+F9"))]).await;
    lab.reply(&restored, 0, &[(VIS, Some("Alt+F8"))]).await;
    worker.on(VIS, 0, "Alt+F8").await;
    lab.key(&pending, QUICK, "Activated", 2, Some("cancelled")).await;
    lab.key(&initial, VIS, "Activated", 2, Some("old session")).await;
    lab.key(&restored, VIS, "Activated", 2, Some("restored")).await;
    worker.activation(VIS, "restored").await;

    worker.enable(QUICK, 3);
    worker.waiting(VIS, 0).await;
    let denied = lab.bind(&[VIS, QUICK]).await;
    lab.reply(&denied, 1, &[]).await;
    worker.off(QUICK, 3, "did not approve").await;
    assert!(lab.opted_in(VIS));
    let restored = lab.bind(&[VIS]).await;
    lab.reply(&restored, 0, &[(VIS, Some("Alt+F8"))]).await;
    worker.on(VIS, 0, "Alt+F8").await;

    worker.enable(QUICK, 4);
    worker.waiting(VIS, 0).await;
    let partial = lab.bind(&[VIS, QUICK]).await;
    lab.reply(&partial, 0, &[(VIS, Some("Alt+F8")), (QUICK, None)]).await;
    worker.on(VIS, 0, "Alt+F8").await;
    worker.off(QUICK, 4, "No key was granted").await;
    assert!(!lab.opted_in(QUICK));
    assert!(lab.opted_in(VIS));

    worker.enable(QUICK, 5);
    worker.waiting(VIS, 0).await;
    let both = lab.bind(&[VIS, QUICK]).await;
    lab.reply(&both, 0, &[(VIS, Some("Alt+F8")), (QUICK, Some("Alt+F9"))]).await;
    worker.on(VIS, 0, "Alt+F8").await;
    worker.on(QUICK, 5, "Alt+F9").await;
    worker.disable(QUICK, 6);
    worker.off(QUICK, 6, QUICK.purpose()).await;
    worker.waiting(VIS, 0).await;
    let restored = lab.bind(&[VIS]).await;
    lab.reply(&restored, 0, &[(VIS, Some("Alt+F8"))]).await;
    worker.on(VIS, 0, "Alt+F8").await;
    assert!(!lab.opted_in(QUICK));
    assert!(lab.opted_in(VIS));

    let mut other = lab.worker();
    other.waiting(VIS, 0).await;
    other.off(QUICK, 0, QUICK.purpose()).await;
    other.enable(QUICK, 1);
    other.off(QUICK, 1, "Another instance").await;
    lab.contender_queued().await;
    drop(worker);
    let restored = lab.bind(&[VIS]).await;
    lab.reply(&restored, 0, &[(VIS, Some("Alt+F8"))]).await;
    other.on(VIS, 0, "Alt+F8").await;
    drop(other);
    lab.released().await;
    assert!(lab.opted_in(VIS), "quit releases the session but remembers the opt-in");
}

#[tokio::test]
async fn ownership_handoff_restores_only_shortcuts_still_enabled() {
    for disabled in [None, Some(VIS), Some(QUICK)] {
        let mut lab = Lab::start().await;
        lab.service.request_name(OWNER).await.unwrap();
        for path in &lab.paths {
            remember(Some(path), true);
        }
        let mut worker = lab.worker();
        for action in Action::ALL {
            worker.waiting(action, 0).await;
        }
        lab.contender_queued().await;
        assert!(lab.calls.try_recv().is_err());
        if disabled == Some(VIS) {
            worker.disable(VIS, 1);
            worker.off(VIS, 1, VIS.purpose()).await;
        } else if disabled == Some(QUICK) {
            // The outgoing owner turned off Quick Terminal while this process was queued.
            remember(Some(&lab.paths[QUICK as usize]), false);
        }
        assert!(lab.service.release_name(OWNER).await.unwrap());
        if disabled == Some(QUICK) {
            worker.off(QUICK, 0, QUICK.purpose()).await;
        }
        let actions: Vec<_> = Action::ALL.into_iter().filter(|a| Some(*a) != disabled).collect();
        let restored = lab.bind(&actions).await;
        lab.reply(&restored, 0, &[(VIS, Some("Alt+F8")), (QUICK, Some("Alt+F9"))]).await;
        for (action, key) in [(VIS, "Alt+F8"), (QUICK, "Alt+F9")] {
            if Some(action) == disabled {
                assert!(!lab.opted_in(action));
            } else {
                worker.on(action, 0, key).await;
            }
        }
        for action in actions {
            lab.key(&restored, action, "Activated", 1, Some("handoff")).await;
            worker.activation(action, "handoff").await;
        }
    }
}

#[tokio::test]
async fn a_late_restore_grant_cannot_undo_another_process_disabling_the_shortcut() {
    let mut lab = Lab::start().await;
    remember(Some(&lab.paths[VIS as usize]), true);
    let mut worker = lab.worker();
    worker.waiting(VIS, 0).await;
    worker.off(QUICK, 0, QUICK.purpose()).await;
    let pending = lab.bind(&[VIS]).await;
    remember(Some(&lab.paths[VIS as usize]), false);
    lab.reply(&pending, 0, &[(VIS, Some("Alt+F8"))]).await;
    worker.off(VIS, 0, VIS.purpose()).await;
    lab.released().await;
    assert!(!lab.opted_in(VIS));
}

#[tokio::test]
async fn unauthorised_and_disabled_keys_do_not_stop_the_other_action() {
    let mut lab = Lab::start().await;
    for path in &lab.paths {
        remember(Some(path), true);
    }
    let mut worker = lab.worker();
    for action in Action::ALL {
        worker.waiting(action, 0).await;
    }
    let call = lab.bind(&[VIS, QUICK]).await;
    lab.reply(&call, 0, &[(VIS, Some("Alt+F8")), (QUICK, Some("Alt+F9"))]).await;
    worker.on(VIS, 0, "Alt+F8").await;
    worker.on(QUICK, 0, "Alt+F9").await;
    lab.key(&call, VIS, "Activated", 1, None).await;
    worker.off(VIS, 0, "did not authorize").await;
    worker.waiting(QUICK, 0).await;
    let call = lab.bind(&[QUICK]).await;
    lab.reply(&call, 0, &[(QUICK, Some("Alt+F9"))]).await;
    worker.on(QUICK, 0, "Alt+F9").await;
    lab.key(&call, VIS, "Activated", 2, Some("not bound")).await;
    lab.key(&call, QUICK, "Activated", 2, Some("quick alone")).await;
    worker.activation(QUICK, "quick alone").await;
    worker.disable(QUICK, 1);
    worker.off(QUICK, 1, QUICK.purpose()).await;
    assert!(!lab.opted_in(QUICK));
    assert!(!lab.opted_in(VIS));
    lab.released().await;
}

#[tokio::test]
async fn startup_rejection_and_close_clear_saved_opt_ins_but_portal_restart_does_not() {
    for (reason, keep) in [("did not approve", false), ("closed the shortcut session", false), ("restarted", true)] {
        let mut lab = Lab::start().await;
        for path in &lab.paths {
            remember(Some(path), true);
        }
        let mut worker = lab.worker();
        for action in Action::ALL {
            worker.waiting(action, 0).await;
        }
        let pending = lab.bind(&[VIS, QUICK]).await;
        match reason {
            "did not approve" => lab.reply(&pending, 1, &[]).await,
            "closed the shortcut session" => step(
                "session closed",
                lab.service.emit_signal(
                    None::<&str>,
                    &pending.session,
                    "org.freedesktop.portal.Session",
                    "Closed",
                    &(Properties::new(),),
                ),
            )
            .await
            .unwrap(),
            _ => assert!(step("portal restart", lab.service.release_name(SERVICE)).await.unwrap()),
        }
        for action in Action::ALL {
            worker.off(action, 0, reason).await;
            assert_eq!(lab.opted_in(action), keep, "{action:?}: {reason}");
        }
    }
}

#[tokio::test]
async fn quit_before_disable_is_processed_keeps_the_opt_out_and_rejects_late_grants() {
    for rebinding in [false, true] {
        let mut lab = Lab::start().await;
        remember(Some(&lab.paths[VIS as usize]), true);
        let mut worker = lab.worker();
        worker.waiting(VIS, 0).await;
        worker.off(QUICK, 0, QUICK.purpose()).await;
        let initial = lab.bind(&[VIS]).await;
        lab.reply(&initial, 0, &[(VIS, Some("Alt+F8"))]).await;
        worker.on(VIS, 0, "Alt+F8").await;

        let _pending = if rebinding {
            worker.enable(QUICK, 1);
            worker.waiting(VIS, 0).await;
            Some(lab.bind(&[VIS, QUICK]).await)
        } else {
            None
        };
        worker.disable(VIS, 1);
        let preference = &worker.preferences[VIS as usize];
        assert!(!lab.opted_in(VIS));
        assert!(!preference.grant(0), "a late grant must not recreate the marker");
        worker.task.abort();
        assert!(step("quit", &mut worker.task).await.unwrap_err().is_cancelled());
        lab.released().await;
        assert!(!lab.opted_in(VIS));
    }
}
