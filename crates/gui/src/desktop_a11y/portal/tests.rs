use std::process::Stdio;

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
    held_read: Option<HeldRead>,
}

#[zbus::interface(name = "org.freedesktop.portal.Settings")]
impl SettingsPortal {
    #[zbus(name = "ReadAll")]
    async fn read_all(&mut self, namespaces: Vec<String>) -> zbus::fdo::Result<Settings<'static>> {
        assert_eq!(namespaces, [APPEARANCE]);
        self.reads += 1;
        let snapshot = if self.held_read.as_ref().is_some_and(|read| read.number == self.reads) {
            let read = self.held_read.take().unwrap();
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
        start_service(&self.address, SettingsPortal { snapshot, reads: 0, held_read: None }, true).await
    }

    async fn hold_read(&self, offset: usize, snapshot: Snapshot) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let mut portal = self.portal.get_mut().await;
        let (held_read, waiting, release) = HeldRead::new(portal.reads + offset, snapshot);
        portal.held_read = Some(held_read);
        (waiting, release)
    }
}

fn private_bus() -> (tempfile::TempDir, Child) {
    let dir = crate::test_socket::socket_dir(&["bus"]);
    let config = dir.path().join("bus.conf");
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

async fn with_portal(snapshot: Snapshot, test: impl AsyncFnOnce(Fixture)) {
    with_portal_state(SettingsPortal { snapshot, reads: 0, held_read: None }, test).await;
}

async fn with_portal_state(settings: SettingsPortal, test: impl AsyncFnOnce(Fixture)) {
    let (_dir, mut daemon) = private_bus();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
        let address = address.trim().to_owned();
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
    .await
    .expect("private Settings portal round trip timed out");
}

#[tokio::test]
async fn retains_portal_motion_until_the_owner_changes() {
    with_portal(Snapshot::Values(Some(0), None), async |mut fixture| {
        fixture.expect(Some(false), None).await;
        emit(&fixture.service, REDUCED_MOTION, Variant::U32(1)).await;
        fixture.expect(Some(false), None).await;
        let startup_reads = fixture.portal.get().await.reads;
        fixture.portal.get_mut().await.snapshot = Snapshot::Unavailable;
        emit(&fixture.service, REDUCED_MOTION, Variant::U32(1)).await;
        fixture.expect(Some(true), None).await;
        let failed_reads = fixture.portal.get().await.reads;
        assert!(failed_reads > startup_reads, "a failed ReadAll must keep the new signal value");

        fixture.portal.get_mut().await.snapshot = MISSING;
        // Trigger a refresh without supplying another usable signal value.
        emit(&fixture.service, REDUCED_MOTION, Variant::Bool(false)).await;
        fixture.expect(Some(true), None).await;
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
        emit(&fixture.service, CONTRAST, Variant::U32(1)).await;
        fixture.expect(Some(false), Some(true)).await;

        fixture.portal.get_mut().await.snapshot = Snapshot::MalformedContrast;
        emit(&fixture.service, CONTRAST, Variant::Bool(false)).await;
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
            SettingsPortal { snapshot: Snapshot::Values(None, Some(1)), reads: 0, held_read: Some(held_read) };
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

        // The loss must clear the cache without waiting for the old read to finish.
        fixture.expect(None, None).await;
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
