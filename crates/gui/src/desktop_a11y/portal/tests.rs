use std::{cell::RefCell, collections::VecDeque, process::Stdio};

use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};
use zbus::object_server::InterfaceRef;

use super::*;

#[derive(Clone, Copy)]
enum Snapshot {
    Values(Option<u32>, Option<u32>),
    MalformedContrast,
    Unavailable,
}

const MISSING: Snapshot = Snapshot::Values(None, None);

struct HeldRead {
    number: usize,
    started: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
    snapshot: Snapshot,
}

impl HeldRead {
    fn new(number: usize, snapshot: Snapshot) -> (Self, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (started, waiting) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        (Self { number, started, resume, snapshot }, waiting, release)
    }
}

struct SettingsPortal {
    snapshot: Snapshot,
    reads: usize,
    held_reads: VecDeque<HeldRead>,
}

#[zbus::interface(name = "org.freedesktop.portal.Settings")]
impl SettingsPortal {
    #[zbus(name = "ReadAll")]
    async fn read_all(&mut self, namespaces: Vec<String>) -> zbus::fdo::Result<Settings<'static>> {
        assert_eq!(namespaces, [APPEARANCE]);
        self.reads += 1;
        let snapshot = if self.held_reads.front().is_some_and(|read| read.number == self.reads) {
            let read = self.held_reads.pop_front().unwrap();
            read.started.send(()).unwrap();
            read.resume.await.unwrap();
            read.snapshot
        } else {
            self.snapshot
        };
        let keys = match snapshot {
            Snapshot::Values(motion, contrast) => [(REDUCED_MOTION, motion), (CONTRAST, contrast)]
                .into_iter()
                .filter_map(|(key, value)| Some((key, Variant::U32(value?))))
                .collect(),
            Snapshot::MalformedContrast => HashMap::from([(CONTRAST, Variant::Bool(false))]),
            Snapshot::Unavailable => return Err(zbus::fdo::Error::Failed("temporarily unavailable".into())),
        };
        Ok(HashMap::from([(APPEARANCE, keys)]))
    }
}

async fn emit(service: &Connection, key: &str, value: Variant<'_>) {
    service.emit_signal(None::<&str>, PATH, INTERFACE, "SettingChanged", &(APPEARANCE, key, value)).await.unwrap();
}

async fn start_service(
    address: &str,
    settings: SettingsPortal,
    replace: bool,
) -> (Connection, InterfaceRef<SettingsPortal>) {
    let service = zbus::connection::Builder::address(address)
        .name(DESTINATION)
        .allow_name_replacements(true)
        .replace_existing_names(replace)
        .serve_at(PATH, settings)
        .build()
        .await
        .unwrap();
    let portal = service.object_server().interface::<_, SettingsPortal>(PATH).await.unwrap();
    (service, portal)
}

struct Fixture {
    address: String,
    service: Connection,
    portal: InterfaceRef<SettingsPortal>,
    changes: mpsc::UnboundedReceiver<Update>,
}

impl Fixture {
    async fn expect(&mut self, reduced_motion: Option<bool>, higher_contrast: Option<bool>) {
        self.expect_update(reduced_motion, higher_contrast, true).await;
    }

    async fn expect_update(&mut self, reduced_motion: Option<bool>, higher_contrast: Option<bool>, motion_ready: bool) {
        assert_eq!(
            self.changes.recv().await,
            Some(Update { appearance: Appearance { reduced_motion, higher_contrast }, motion_ready })
        );
    }

    async fn replace(&self, snapshot: Snapshot) -> (Connection, InterfaceRef<SettingsPortal>) {
        start_service(&self.address, SettingsPortal { snapshot, reads: 0, held_reads: VecDeque::new() }, true).await
    }

    async fn hold_read(&self, offset: usize, snapshot: Snapshot) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let mut portal = self.portal.get_mut().await;
        let (held_read, waiting, release) = HeldRead::new(portal.reads + offset, snapshot);
        portal.held_reads.push_back(held_read);
        (waiting, release)
    }
}

fn private_bus(deny_add_match: bool) -> (tempfile::TempDir, Child) {
    let dir = crate::test_socket::socket_dir(&["bus"]);
    let config = dir.path().join("bus.conf");
    let policy = if deny_add_match {
        r#"<deny send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus" send_member="AddMatch"/>"#
    } else {
        ""
    };
    // A session bus config would allow activation of installed services during an ownership gap.
    std::fs::write(
        &config,
        format!(
            r#"<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
    {policy}
  </policy>
</busconfig>"#,
            dir.path().join("bus").display()
        ),
    )
    .unwrap();
    let daemon = Command::new("dbus-daemon")
        .args(["--nofork", "--nopidfile", "--print-address=1"])
        .arg(format!("--config-file={}", config.display()))
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("dbus-daemon is required for the private bus test");
    (dir, daemon)
}

async fn with_bus(deny_add_match: bool, test: impl AsyncFnOnce(String)) {
    let (_dir, mut daemon) = private_bus(deny_add_match);
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
        test(address.trim().to_owned()).await;
    })
    .await
    .expect("private Settings portal round trip timed out");
}

async fn with_portal(snapshot: Snapshot, test: impl AsyncFnOnce(Fixture)) {
    with_portal_state(SettingsPortal { snapshot, reads: 0, held_reads: VecDeque::new() }, test).await;
}

async fn with_portal_state(settings: SettingsPortal, test: impl AsyncFnOnce(Fixture)) {
    with_bus(false, async |address| {
        let (service, portal) = start_service(&address, settings, false).await;
        let client = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
        let (send, changes) = mpsc::unbounded_channel();
        let watcher = tokio::spawn(async move {
            watch_connection(&client, move |value| {
                let _ = send.send(value);
            })
            .await;
        });
        test(Fixture { address, service, portal, changes }).await;
        watcher.abort();
    })
    .await;
}

#[tokio::test]
async fn retains_portal_motion_until_the_owner_changes() {
    with_portal(Snapshot::Values(Some(0), Some(0)), async |mut fixture| {
        fixture.expect(Some(false), Some(false)).await;
        emit(&fixture.service, REDUCED_MOTION, Variant::U32(1)).await;
        fixture.expect(Some(false), Some(false)).await;
        let startup_reads = fixture.portal.get().await.reads;
        fixture.portal.get_mut().await.snapshot = Snapshot::Unavailable;
        let (waiting, release) = fixture.hold_read(2, Snapshot::Values(None, Some(1))).await;
        emit(&fixture.service, REDUCED_MOTION, Variant::U32(1)).await;
        fixture.expect(Some(true), Some(false)).await;
        waiting.await.unwrap();
        release.send(()).unwrap();
        fixture.expect(Some(true), Some(true)).await;
        let failed_reads = fixture.portal.get().await.reads;
        assert!(failed_reads > startup_reads, "a failed ReadAll must keep the new signal value");

        fixture.portal.get_mut().await.snapshot = MISSING;
        // Trigger a refresh without supplying another usable signal value.
        emit(&fixture.service, REDUCED_MOTION, Variant::Bool(false)).await;
        fixture.expect(Some(true), Some(true)).await;
        assert!(fixture.portal.get().await.reads > failed_reads, "a missing key must keep the previous value");

        // Replace the owner directly so a gap with no owner cannot clear the value first.
        let (replacement, portal) = fixture.replace(MISSING).await;
        fixture.expect_update(None, None, false).await;
        fixture.expect(None, None).await;
        assert_eq!(portal.get().await.reads, 2, "the watcher must resolve motion for the new owner");

        emit(&replacement, REDUCED_MOTION, Variant::U32(1)).await;
        fixture.expect(Some(true), None).await;
    })
    .await;
}

#[tokio::test]
async fn reads_and_updates_contrast_independently_of_motion() {
    with_portal(Snapshot::Values(Some(0), Some(1)), async |mut fixture| {
        fixture.expect(Some(false), Some(true)).await;
        for (value, expected) in [(0, false), (1, true), (99, false)] {
            fixture.portal.get_mut().await.snapshot = Snapshot::Values(Some(0), Some(value));
            let signal = if value == 99 { 1 } else { value };
            emit(&fixture.service, CONTRAST, Variant::U32(signal)).await;
            fixture.expect(Some(false), Some(expected)).await;
        }

        fixture.portal.get_mut().await.snapshot = Snapshot::Unavailable;
        let (waiting, release) = fixture.hold_read(2, Snapshot::Values(Some(1), None)).await;
        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;
        fixture.expect(Some(false), Some(true)).await;
        waiting.await.unwrap();
        release.send(()).unwrap();
        fixture.expect(Some(true), Some(true)).await;

        fixture.portal.get_mut().await.snapshot = Snapshot::MalformedContrast;
        let (waiting, release) = fixture.hold_read(2, Snapshot::Values(Some(0), None)).await;
        emit(&fixture.service, CONTRAST, Variant::Bool(false)).await;
        fixture.expect(Some(true), Some(true)).await;
        waiting.await.unwrap();
        release.send(()).unwrap();
        fixture.expect(Some(false), Some(true)).await;

        fixture.portal.get_mut().await.snapshot = MISSING;
        emit(&fixture.service, REDUCED_MOTION, Variant::U32(0)).await;
        fixture.expect(Some(false), Some(true)).await;
        emit(&fixture.service, CONTRAST, Variant::U32(99)).await;
        fixture.expect(Some(false), Some(false)).await;
    })
    .await;
}

#[tokio::test]
async fn publishes_available_values_before_retrying_and_only_fills_missing_fields() {
    with_portal(Snapshot::Values(Some(1), Some(0)), async |mut fixture| {
        fixture.expect(Some(true), Some(false)).await;
        fixture.portal.get_mut().await.snapshot = Snapshot::Values(Some(0), None);
        let (waiting, release) = fixture.hold_read(2, Snapshot::Values(Some(1), Some(0))).await;
        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;
        waiting.await.unwrap();
        // The usable motion snapshot and contrast signal must arrive even while the retry is blocked.
        fixture.expect(Some(false), Some(true)).await;
        release.send(()).unwrap();
        // The retry beats the provisional contrast signal, but cannot replace motion from the first read.
        fixture.expect(Some(false), Some(false)).await;
    })
    .await;
}

#[tokio::test]
async fn contrast_only_startup_keeps_motion_pending_until_retry() {
    for retry_motion in [Some(1), None] {
        let (held_read, waiting, release) = HeldRead::new(2, Snapshot::Values(retry_motion, None));
        let settings =
            SettingsPortal { snapshot: Snapshot::Values(None, Some(1)), reads: 0, held_reads: [held_read].into() };
        with_portal_state(settings, async move |mut fixture| {
            waiting.await.unwrap();
            fixture.expect_update(None, Some(true), false).await;
            assert!(fixture.changes.try_recv().is_err());
            release.send(()).unwrap();
            fixture.expect(retry_motion.map(|n| n == 1), Some(true)).await;
        })
        .await;
    }
}

#[tokio::test]
async fn motion_signal_during_held_contrast_retry_wins_over_the_reply() {
    let (retry, waiting, release) = HeldRead::new(2, Snapshot::Values(Some(0), Some(1)));
    let settings = SettingsPortal { snapshot: Snapshot::Values(Some(0), None), reads: 0, held_reads: [retry].into() };
    with_portal_state(settings, async move |mut fixture| {
        waiting.await.unwrap();
        fixture.expect(Some(false), None).await;
        emit(&fixture.service, REDUCED_MOTION, Variant::U32(1)).await;
        tokio::time::timeout(Duration::from_secs(1), fixture.expect(Some(true), None))
            .await
            .expect("motion signal must publish before the contrast retry answers");
        release.send(()).unwrap();
        fixture.expect(Some(true), Some(true)).await;
    })
    .await;
}

#[tokio::test]
async fn contrast_signal_during_startup_read_wins_over_the_held_retry() {
    let (first, first_waiting, first_release) = HeldRead::new(1, Snapshot::Values(None, Some(0)));
    let (retry, retry_waiting, retry_release) = HeldRead::new(2, Snapshot::Values(Some(0), Some(0)));
    let settings = SettingsPortal { snapshot: MISSING, reads: 0, held_reads: [first, retry].into() };
    with_portal_state(settings, async move |mut fixture| {
        first_waiting.await.unwrap();
        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;
        first_release.send(()).unwrap();
        retry_waiting.await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), fixture.expect_update(None, Some(true), false))
            .await
            .expect("contrast queued during startup must publish before the retry answers");
        retry_release.send(()).unwrap();
        fixture.expect(Some(false), Some(true)).await;
    })
    .await;
}

#[tokio::test]
async fn malformed_signal_during_a_complete_read_requests_a_fresh_snapshot() {
    with_portal(Snapshot::Values(Some(0), Some(0)), async |mut fixture| {
        fixture.expect(Some(false), Some(false)).await;
        fixture.portal.get_mut().await.snapshot = Snapshot::Values(Some(0), Some(1));
        let (waiting, release) = fixture.hold_read(1, Snapshot::Values(Some(0), Some(0))).await;
        emit(&fixture.service, CONTRAST, Variant::U32(0)).await;
        waiting.await.unwrap();
        emit(&fixture.service, CONTRAST, Variant::Bool(true)).await;
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while let Some(update) = fixture.changes.recv().await {
                if update.appearance.higher_contrast == Some(true) {
                    return;
                }
            }
            panic!("watcher ended before the follow-up read");
        })
        .await
        .expect("the unusable signal must trigger a fresh snapshot");
    })
    .await;
}

#[tokio::test]
async fn readable_snapshot_wins_over_gnome_motion_when_add_match_is_denied() {
    use super::super::{Sources, Style};
    use zbus::fdo::{RequestNameFlags, RequestNameReply};

    with_bus(true, async |address| {
        // Register the fixture name directly: zbus's name helper also needs AddMatch.
        let service = zbus::connection::Builder::address(address.as_str())
            .serve_at(
                PATH,
                SettingsPortal { snapshot: Snapshot::Values(Some(0), None), reads: 0, held_reads: VecDeque::new() },
            )
            .build()
            .await
            .unwrap();
        let bus = DBusProxy::builder(&service).cache_properties(CacheProperties::No).build().await.unwrap();
        assert_eq!(
            bus.request_name(DESTINATION.try_into().unwrap(), RequestNameFlags::DO_NOT_QUEUE).await.unwrap(),
            RequestNameReply::PrimaryOwner
        );
        let client = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
        let bus = DBusProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();
        let rule = MatchRule::builder().msg_type(Type::Signal).build().unwrap();
        assert!(matches!(bus.add_match_rule(rule).await, Err(zbus::fdo::Error::AccessDenied(_))));

        let updates = RefCell::new(Vec::new());
        watch_connection(&client, |update| updates.borrow_mut().push(update)).await;
        let updates = updates.into_inner();
        let [portal] = updates.as_slice() else { panic!("expected one startup update, got {updates:?}") };
        let sources = Sources { portal: *portal, gnome_reduced_motion: Some(true), animations_enabled: Some(true) };
        assert_eq!(sources.motion(), Style::Natural);
        assert_eq!(service.object_server().interface::<_, SettingsPortal>(PATH).await.unwrap().get().await.reads, 1);
    })
    .await;
}

#[tokio::test]
async fn reacquiring_on_the_same_connection_discards_prior_reads_and_signals() {
    with_portal(Snapshot::Values(Some(0), Some(1)), async |mut fixture| {
        fixture.expect(Some(false), Some(true)).await;
        fixture.portal.get_mut().await.snapshot = Snapshot::Values(Some(1), None);
        let (waiting, release) = fixture.hold_read(1, Snapshot::Values(Some(0), Some(1))).await;
        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;
        waiting.await.unwrap();
        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;
        assert!(fixture.service.release_name(DESTINATION).await.unwrap());
        fixture.service.request_name(DESTINATION).await.unwrap();

        // The loss must clear the cache without waiting for the old read to time out.
        tokio::time::timeout(Duration::from_secs(1), fixture.expect(None, None))
            .await
            .expect("owner loss must interrupt the held read");
        release.send(()).unwrap();
        fixture.expect(Some(true), None).await;
        emit(&fixture.service, CONTRAST, Variant::U32(0)).await;
        fixture.expect(Some(true), Some(false)).await;
    })
    .await;
}

#[tokio::test]
async fn discards_reads_and_signals_from_the_previous_owner() {
    with_portal(Snapshot::Values(Some(0), Some(1)), async |mut fixture| {
        fixture.expect(Some(false), Some(true)).await;
        let (waiting, release) = fixture.hold_read(1, Snapshot::Values(Some(0), Some(1))).await;
        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;
        waiting.await.unwrap();
        // Queue another signal while the watcher is still reading from the old owner.
        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;

        let (replacement, _) = fixture.replace(Snapshot::Values(Some(1), None)).await;
        release.send(()).unwrap();
        // The stale reply is not published and the replacement does not inherit contrast.
        fixture.expect(Some(true), None).await;

        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;
        assert!(tokio::time::timeout(Duration::from_millis(250), fixture.changes.recv()).await.is_err());
        emit(&replacement, CONTRAST, Variant::U32(1)).await;
        fixture.expect(Some(true), Some(true)).await;

        assert!(replacement.release_name(DESTINATION).await.unwrap());
        fixture.expect(None, None).await;
    })
    .await;
}
