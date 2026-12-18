//! The launcher badge is independent of the desktop notification daemon.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions, TryLockError},
    future::{Future, pending},
    io::{self, Read, Seek, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rustix::process::geteuid;

use futures::StreamExt as _;
use tokio::{
    sync::{Mutex, oneshot, watch},
    time::{sleep, timeout},
};
use zbus::{Connection, Variant, fdo};

const PATH: &str = "/com/canonical/Unity/LauncherEntry/rex_ox";
const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const SEND_TIMEOUT: Duration = Duration::from_millis(250);
const QUIT_TIMEOUT: Duration = Duration::from_millis(200);
const RETRY_AFTER: Duration = Duration::from_secs(5);
const REFRESH_EVERY: Duration = Duration::from_secs(30);

pub(crate) async fn run_publisher(desired: watch::Receiver<i64>, shutdown: oneshot::Receiver<()>) {
    run_with(desired, shutdown, Bus::session, sleep).await;
}

/// The session connection and the launcher subscription that rides on it.
/// If the subscription fails the connection still serves the badge, and the
/// refresh timer remains the only way to reach a dock that starts later.
struct Bus {
    connection: Connection,
    launcher: Mutex<Option<fdo::NameOwnerChangedStream>>,
}

impl Bus {
    async fn session() -> zbus::Result<Self> {
        Self::from_connection(Connection::session().await?).await
    }

    async fn from_connection(connection: Connection) -> zbus::Result<Self> {
        let launcher = match fdo::DBusProxy::new(&connection).await {
            Ok(bus) => bus.receive_name_owner_changed_with_args(&[(0, "com.canonical.Unity")]).await.ok(),
            Err(_) => None,
        };
        Ok(Self { connection, launcher: Mutex::new(launcher) })
    }
}

trait Transport {
    async fn publish(&self, count: i64) -> zbus::Result<()>;
    async fn publish_changed(&self, count: i64) -> zbus::Result<()> {
        self.publish(count).await
    }
    async fn publish_forced(&self, count: i64) -> zbus::Result<()> {
        self.publish(count).await
    }
    async fn closed(&self);
    async fn launcher_started(&self);
    async fn flush(&self) -> zbus::Result<()>;
}

fn published_path() -> Option<PathBuf> {
    crate::notify::claims::bus_state_path("badge")
}

fn process_start(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    rest.split_whitespace().nth(19)?.parse().ok()
}

struct Published {
    count: i64,
    pid: u32,
    started: u64,
}

impl Published {
    fn owner_alive(&self) -> bool {
        process_start(self.pid) == Some(self.started)
    }
}

fn parse_published(text: &str) -> Option<Published> {
    if text.trim().is_empty() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    Some(Published {
        count: value.get("count").and_then(serde_json::Value::as_i64).unwrap_or(i64::MIN),
        pid: value.get("pid").and_then(serde_json::Value::as_u64).unwrap_or(0) as u32,
        started: value.get("started").and_then(serde_json::Value::as_u64).unwrap_or(u64::MAX),
    })
}

fn open_published(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

fn write_published(file: &mut File, count: i64) -> io::Result<()> {
    let pid = std::process::id();
    let started = process_start(pid).unwrap_or(0);
    let mut text = serde_json::to_string(&serde_json::json!({"count": count, "pid": pid, "started": started}))
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    text.push('\n');
    file.set_len(0)?;
    file.rewind()?;
    file.write_all(text.as_bytes())?;
    file.flush()
}

async fn lock_published(file: &File) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_millis(100);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "badge state is busy"));
            }
            Err(TryLockError::Error(err)) => return Err(err),
        }
    }
}

impl Bus {
    async fn publish_recorded_at(&self, path: Option<&Path>, count: i64, skip_duplicate: bool) -> zbus::Result<()> {
        let Some(path) = path else { return self.publish(count).await };
        let Ok(mut file) = open_published(path) else { return self.publish(count).await };
        if lock_published(&file).await.is_err() {
            return self.publish(count).await;
        }
        if skip_duplicate {
            let mut text = String::new();
            if file.read_to_string(&mut text).is_ok()
                && let Some(published) = parse_published(&text)
                && published.count == count
                && published.owner_alive()
            {
                return Ok(());
            }
        }
        let result = self.publish(count).await;
        if result.is_ok() {
            let _ = write_published(&mut file, count);
        }
        result
    }

    async fn publish_changed_at(&self, path: Option<&Path>, count: i64) -> zbus::Result<()> {
        self.publish_recorded_at(path, count, true).await
    }

    async fn publish_forced_at(&self, path: Option<&Path>, count: i64) -> zbus::Result<()> {
        self.publish_recorded_at(path, count, false).await
    }
}

impl Transport for Bus {
    async fn publish(&self, count: i64) -> zbus::Result<()> {
        let uri = format!("application://{}.desktop", crate::DESKTOP_APP_ID);
        let properties = HashMap::from([("count", Variant::I64(count)), ("count-visible", Variant::Bool(count > 0))]);
        self.connection.emit_signal(None::<&str>, PATH, INTERFACE, "Update", &(uri, properties)).await
    }

    async fn publish_changed(&self, count: i64) -> zbus::Result<()> {
        self.publish_changed_at(published_path().as_deref(), count).await
    }

    async fn publish_forced(&self, count: i64) -> zbus::Result<()> {
        self.publish_forced_at(published_path().as_deref(), count).await
    }

    async fn closed(&self) {
        Connection::closed(&self.connection).await;
    }

    async fn launcher_started(&self) {
        let mut launcher = self.launcher.lock().await;
        let Some(stream) = launcher.as_mut() else { return pending().await };
        // Releasing the name also changes the owner; only a dock taking it is a start.
        while let Some(signal) = stream.next().await {
            if signal.args().is_ok_and(|args| args.new_owner().is_some()) {
                return;
            }
        }
        pending().await
    }

    async fn flush(&self) -> zbus::Result<()> {
        // A round trip on the same socket ensures the bus has processed the clear.
        self.connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            )
            .await?;
        Ok(())
    }
}

async fn run_with<T: Transport, C: Future<Output = zbus::Result<T>>, S: Future<Output = ()>>(
    mut desired: watch::Receiver<i64>,
    mut shutdown: oneshot::Receiver<()>,
    mut connect: impl FnMut() -> C,
    delay: impl Fn(Duration) -> S,
) {
    // Don't claim a spot on the launcher (or need a bus) before there's anything to show.
    tokio::select! {
        biased;
        _ = &mut shutdown => return,
        first = desired.wait_for(|&count| count > 0) => if first.is_err() { return; },
    }

    let mut needs_clear = false;
    let mut republish = false;
    while desired.has_changed().is_ok() {
        let connected = tokio::select! {
            biased;
            _ = &mut shutdown => return,
            result = timeout(CONNECT_TIMEOUT, async { connect().await }) => result,
        };
        if let Ok(Ok(bus)) = connected {
            let mut published = None;
            loop {
                let refresh = async {
                    if published.is_some_and(|count| count > 0) {
                        delay(REFRESH_EVERY).await;
                    } else {
                        pending::<()>().await;
                    }
                };
                let changed =
                    async { desired.wait_for(|&count| Some(count) != published).await.ok().map(|count| *count) };
                let next = tokio::select! {
                    biased;
                    _ = &mut shutdown => None,
                    _ = bus.closed() => break,
                    // Read every owner change, even with nothing to resend: an unread
                    // match queue fills and then stalls the whole connection.
                    _ = bus.launcher_started() => {
                        // A dock that just started shows nothing, so only a nonzero count needs resending.
                        if !published.is_some_and(|count| count > 0) {
                            continue;
                        }
                        Some((*desired.borrow_and_update(), true))
                    }
                    _ = refresh => Some((*desired.borrow_and_update(), true)),
                    current = changed => current.map(|count| (count, false)),
                };
                let Some((count, force)) = next else {
                    if needs_clear || published.is_some() {
                        let _ = timeout(QUIT_TIMEOUT, async {
                            if needs_clear {
                                bus.publish_forced(0).await?;
                            }
                            bus.flush().await
                        })
                        .await;
                    }
                    return;
                };
                // Finish the write before honoring shutdown: canceling it could leave a partial message.
                let sent = {
                    let publish = async {
                        if force || republish {
                            bus.publish_forced(count).await
                        } else {
                            bus.publish_changed(count).await
                        }
                    };
                    timeout(SEND_TIMEOUT, publish).await
                };
                if !sent.is_ok_and(|result| result.is_ok()) {
                    break;
                }
                republish = false;
                needs_clear = count > 0;
                published = Some(count);
            }
            republish = true;
        }
        // A terminal event must not rush a retry when the bus is unavailable.
        tokio::select! {
            biased;
            _ = &mut shutdown => return,
            _ = delay(RETRY_AFTER) => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        future::ready,
        task::Poll,
    };

    use futures::{StreamExt, poll};
    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::*;

    struct Clock(watch::Sender<Duration>);

    impl Clock {
        fn new() -> Self {
            Self(watch::Sender::new(Duration::ZERO))
        }

        fn sleep(&self, duration: Duration) -> impl Future<Output = ()> + use<> {
            let mut now = self.0.subscribe();
            let deadline = *now.borrow() + duration;
            async move {
                now.wait_for(|&now| now >= deadline).await.unwrap();
            }
        }

        fn advance(&self, duration: Duration) {
            self.0.send_modify(|now| *now += duration);
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Connect,
        Publish(i64),
        Flush,
    }

    struct FakeBus {
        events: RefCell<Vec<Event>>,
        disconnected: Cell<bool>,
        launcher: tokio::sync::Notify,
    }

    impl Default for FakeBus {
        fn default() -> Self {
            Self { events: RefCell::default(), disconnected: Cell::default(), launcher: tokio::sync::Notify::new() }
        }
    }

    impl FakeBus {
        fn connect(&self) -> zbus::Result<&Self> {
            self.events.borrow_mut().push(Event::Connect);
            self.disconnected.set(false);
            Ok(self)
        }

        fn start_launcher(&self) {
            self.launcher.notify_one();
        }

        fn take(&self) -> Vec<Event> {
            self.events.take()
        }
    }

    impl Transport for &FakeBus {
        async fn publish(&self, count: i64) -> zbus::Result<()> {
            self.events.borrow_mut().push(Event::Publish(count));
            Ok(())
        }

        async fn closed(&self) {
            std::future::poll_fn(|_| if self.disconnected.get() { Poll::Ready(()) } else { Poll::Pending }).await;
        }

        async fn launcher_started(&self) {
            self.launcher.notified().await;
        }

        async fn flush(&self) -> zbus::Result<()> {
            self.events.borrow_mut().push(Event::Flush);
            Ok(())
        }
    }

    #[tokio::test]
    async fn coalesces_counts_refreshes_nonzero_and_clears_on_quit() {
        use Event::*;

        let clock = Clock::new();
        let bus = FakeBus::default();
        let (set, desired) = watch::channel(0);
        let (quit, shutdown) = oneshot::channel();
        let run = run_with(desired, shutdown, || ready(bus.connect()), |d| clock.sleep(d));
        tokio::pin!(run);
        assert!(poll!(&mut run).is_pending());
        assert!(bus.take().is_empty());

        set.send(1).unwrap();
        set.send(2).unwrap();
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Connect, Publish(2)]);

        clock.advance(Duration::from_secs(29));
        set.send(2).unwrap();
        assert!(poll!(&mut run).is_pending());
        assert!(bus.take().is_empty());
        clock.advance(Duration::from_secs(1));
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Publish(2)]);

        set.send(0).unwrap();
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Publish(0)]);
        clock.advance(REFRESH_EVERY);
        assert!(poll!(&mut run).is_pending());
        assert!(bus.take().is_empty());

        set.send(4).unwrap();
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Publish(4)]);
        set.send(9).unwrap();
        quit.send(()).unwrap();
        assert!(poll!(&mut run).is_ready());
        assert_eq!(bus.take(), [Publish(0), Flush]);
    }

    #[tokio::test]
    async fn a_started_launcher_republishes_only_a_nonzero_count() {
        use Event::*;

        // Nothing is published yet, so a dock that starts has nothing to show.
        let bus = FakeBus::default();
        let (_set, desired) = watch::channel(0);
        let (quit, shutdown) = oneshot::channel();
        let run = run_with(desired, shutdown, || ready(bus.connect()), sleep);
        tokio::pin!(run);
        assert!(poll!(&mut run).is_pending());
        bus.start_launcher();
        assert!(poll!(&mut run).is_pending());
        assert!(bus.take().is_empty());
        drop(quit);
        assert!(poll!(&mut run).is_ready());

        let clock = Clock::new();
        let bus = FakeBus::default();
        let (set, desired) = watch::channel(3);
        let (quit, shutdown) = oneshot::channel();
        let run = run_with(desired, shutdown, || ready(bus.connect()), |d| clock.sleep(d));
        tokio::pin!(run);
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Connect, Publish(3)]);

        bus.start_launcher();
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Publish(3)]);
        assert!(poll!(&mut run).is_pending());
        assert!(bus.take().is_empty());

        set.send(0).unwrap();
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Publish(0)]);

        // A fresh dock already shows nothing, so the zero clear is not sent again.
        bus.start_launcher();
        assert!(poll!(&mut run).is_pending());
        assert!(bus.take().is_empty());

        quit.send(()).unwrap();
        assert!(poll!(&mut run).is_ready());
        assert_eq!(bus.take(), [Flush]);
    }

    #[tokio::test]
    async fn quit_after_reconnect_clears_without_publishing_the_count_again() {
        use Event::*;

        let clock = Clock::new();
        let bus = FakeBus::default();
        let (_set, desired) = watch::channel(1);
        let (quit, shutdown) = oneshot::channel();
        let mut quit = Some(quit);
        let mut first = true;
        let run = run_with(
            desired,
            shutdown,
            || {
                if !std::mem::take(&mut first) {
                    quit.take().unwrap().send(()).unwrap();
                }
                ready(bus.connect())
            },
            |d| clock.sleep(d),
        );
        tokio::pin!(run);
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Connect, Publish(1)]);
        bus.disconnected.set(true);
        assert!(poll!(&mut run).is_pending());
        clock.advance(RETRY_AFTER);
        assert!(poll!(&mut run).is_ready());
        assert_eq!(bus.take(), [Connect, Publish(0), Flush]);
    }

    #[tokio::test]
    async fn backs_off_and_republishes_only_latest_on_reconnect() {
        use Event::*;

        let clock = Clock::new();
        let bus = FakeBus::default();
        let fail_once = Cell::new(true);
        let connect = || {
            let connected = bus.connect();
            ready(if fail_once.replace(false) { Err(zbus::Error::Failure("unavailable".into())) } else { connected })
        };
        let (set, desired) = watch::channel(1);
        let (quit, shutdown) = oneshot::channel();
        let run = run_with(desired, shutdown, connect, |d| clock.sleep(d));
        tokio::pin!(run);
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Connect]);

        set.send(2).unwrap();
        clock.advance(Duration::from_secs(4));
        assert!(poll!(&mut run).is_pending());
        assert!(bus.take().is_empty());
        set.send(3).unwrap();
        clock.advance(Duration::from_secs(1));
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Connect, Publish(3)]);

        bus.disconnected.set(true);
        assert!(poll!(&mut run).is_pending());
        set.send(0).unwrap();
        assert!(poll!(&mut run).is_pending());
        assert!(bus.take().is_empty());
        clock.advance(RETRY_AFTER);
        assert!(poll!(&mut run).is_pending());
        assert_eq!(bus.take(), [Connect, Publish(0)]);

        quit.send(()).unwrap();
        assert!(poll!(&mut run).is_ready());
        assert_eq!(bus.take(), [Flush]);
    }

    #[tokio::test]
    async fn quit_before_first_publish_does_not_connect() {
        let bus = FakeBus::default();
        let (_set, desired) = watch::channel(1);
        let (quit, shutdown) = oneshot::channel();
        quit.send(()).unwrap();
        run_with(desired, shutdown, || ready(bus.connect()), sleep).await;
        assert!(bus.take().is_empty());
    }

    #[tokio::test]
    async fn exact_broadcast_and_quit_clear_on_private_bus() {
        async fn expect_update(updates: &mut zbus::MessageStream, expected: i64, within: Duration) {
            let msg = timeout(within, updates.next()).await.expect("launcher Update timed out").unwrap().unwrap();
            let header = msg.header();
            assert_eq!(header.message_type(), zbus::message::Type::Signal);
            assert_eq!(header.path().unwrap().as_str(), "/com/canonical/Unity/LauncherEntry/rex_ox");
            assert_eq!(header.interface().unwrap().as_str(), "com.canonical.Unity.LauncherEntry");
            assert_eq!(header.member().unwrap().as_str(), "Update");
            assert!(header.destination().is_none());
            let body = msg.body();
            // The decoder normalizes structure signatures, so check the literal header field.
            let signature_field = b"\x08\x01g\0\x06sa{sv}\0";
            let raw = msg.data().bytes();
            let header_bytes = &raw[..raw.len() - body.len()];
            assert!(header_bytes.windows(signature_field.len()).any(|field| field == signature_field));
            let (uri, properties): (&str, HashMap<&str, Variant<'_>>) = body.deserialize().unwrap();
            assert_eq!(uri, "application://io.github.zzwong.RexOx.desktop");
            assert_eq!(
                properties,
                HashMap::from([("count", Variant::I64(expected)), ("count-visible", Variant::Bool(expected > 0))])
            );
        }

        let (_dir, mut daemon) = crate::test_bus::private_bus();
        timeout(Duration::from_secs(5), async {
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
            let address = address.trim().to_owned();
            let receiver = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
            let mut updates =
                zbus::MessageStream::for_match_rule("type='signal',member='Update'", &receiver, None).await.unwrap();
            let private = address.clone();
            let connect = move || {
                let address = address.clone();
                async move {
                    let connection = zbus::connection::Builder::address(address.as_str()).build().await?;
                    Bus::from_connection(connection).await
                }
            };
            let count = i64::from(i32::MAX) + 1;
            let (_set, desired) = watch::channel(count);
            let (quit, shutdown) = oneshot::channel();
            let publisher = tokio::spawn(run_with(desired, shutdown, connect, sleep));
            let mut quit = Some(quit);
            expect_update(&mut updates, count, Duration::from_secs(5)).await;

            // A dock that starts later takes the launcher name and gets the count
            // again at once, without waiting for the refresh timer.
            let dock = zbus::connection::Builder::address(private.as_str()).build().await.unwrap();
            let unity = zbus::names::WellKnownName::try_from("com.canonical.Unity").unwrap();
            let dock_bus = fdo::DBusProxy::new(&dock).await.unwrap();
            let flags = fdo::RequestNameFlags::ALLOW_REPLACEMENT
                | fdo::RequestNameFlags::REPLACE_EXISTING
                | fdo::RequestNameFlags::DO_NOT_QUEUE;
            dock_bus.request_name(unity.clone(), flags).await.unwrap();
            expect_update(&mut updates, count, Duration::from_secs(1)).await;

            // A restart releases the name and takes it again.
            dock_bus.release_name(unity.clone()).await.unwrap();
            dock_bus.request_name(unity, flags).await.unwrap();
            expect_update(&mut updates, count, Duration::from_secs(1)).await;

            quit.take().unwrap().send(()).unwrap();
            expect_update(&mut updates, 0, Duration::from_secs(1)).await;
            publisher.await.unwrap();
        })
        .await
        .expect("private-bus launcher round trip timed out");
        daemon.kill().await.unwrap();
    }

    #[tokio::test]
    async fn skips_a_duplicate_count_from_a_second_publisher_with_a_live_owner() {
        let (_dir, mut daemon) = crate::test_bus::private_bus();
        timeout(Duration::from_secs(5), async {
            async fn count_of(updates: &mut zbus::MessageStream, within: Duration) -> Option<i64> {
                let msg = timeout(within, updates.next()).await.ok()??.ok()?;
                let body = msg.body();
                let (_, properties): (&str, HashMap<&str, Variant<'_>>) = body.deserialize().ok()?;
                properties.get("count")?.downcast_ref::<i64>().ok()
            }

            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
            let address = address.trim().to_owned();
            let receiver = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
            let mut updates =
                zbus::MessageStream::for_match_rule("type='signal',member='Update'", &receiver, None).await.unwrap();
            let connect = || {
                let address = address.clone();
                async move {
                    let connection = zbus::connection::Builder::address(address.as_str()).build().await?;
                    Bus::from_connection(connection).await
                }
            };
            let first = connect().await.unwrap();
            let second = connect().await.unwrap();
            let state_dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(state_dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
            let path = state_dir.path().join("badge-state");

            first.publish_changed_at(Some(&path), 3).await.unwrap();
            assert_eq!(count_of(&mut updates, Duration::from_secs(2)).await, Some(3));
            assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);

            // A second process with the same count stays quiet while the first owns it.
            second.publish_changed_at(Some(&path), 3).await.unwrap();
            assert!(timeout(Duration::from_millis(200), updates.next()).await.is_err());

            second.publish_changed_at(Some(&path), 4).await.unwrap();
            assert_eq!(count_of(&mut updates, Duration::from_secs(2)).await, Some(4));

            // A forced publish skips the duplicate check even with a live owner.
            second.publish_forced_at(Some(&path), 4).await.unwrap();
            assert_eq!(count_of(&mut updates, Duration::from_secs(2)).await, Some(4));

            // A dead owner lets the same count publish again and replaces its entry.
            std::fs::write(&path, b"{\"count\":4,\"pid\":4294967295,\"started\":0}\n").unwrap();
            second.publish_changed_at(Some(&path), 4).await.unwrap();
            assert_eq!(count_of(&mut updates, Duration::from_secs(2)).await, Some(4));
            let published = parse_published(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(published.owner_alive(), "the dead owner's entry is replaced");
        })
        .await
        .expect("private-bus badge dedup round trip timed out");
        daemon.kill().await.unwrap();
    }

    #[tokio::test]
    async fn a_forced_refresh_records_the_count_for_the_next_change() {
        let (_dir, mut daemon) = crate::test_bus::private_bus();
        timeout(Duration::from_secs(5), async {
            async fn count_of(updates: &mut zbus::MessageStream, within: Duration) -> Option<i64> {
                let msg = timeout(within, updates.next()).await.ok()??.ok()?;
                let body = msg.body();
                let (_, properties): (&str, HashMap<&str, Variant<'_>>) = body.deserialize().ok()?;
                properties.get("count")?.downcast_ref::<i64>().ok()
            }

            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
            let address = address.trim().to_owned();
            let receiver = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
            let mut updates =
                zbus::MessageStream::for_match_rule("type='signal',member='Update'", &receiver, None).await.unwrap();
            let connect = || {
                let address = address.clone();
                async move {
                    let connection = zbus::connection::Builder::address(address.as_str()).build().await?;
                    Bus::from_connection(connection).await
                }
            };
            let first = connect().await.unwrap();
            let second = connect().await.unwrap();
            let state_dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(state_dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
            let path = state_dir.path().join("badge-state");

            first.publish_changed_at(Some(&path), 1).await.unwrap();
            assert_eq!(count_of(&mut updates, Duration::from_secs(2)).await, Some(1));
            second.publish_changed_at(Some(&path), 2).await.unwrap();
            assert_eq!(count_of(&mut updates, Duration::from_secs(2)).await, Some(2));

            // A forced refresh takes the badge back to 1 and records that count.
            first.publish_forced_at(Some(&path), 1).await.unwrap();
            assert_eq!(count_of(&mut updates, Duration::from_secs(2)).await, Some(1));
            first.publish_changed_at(Some(&path), 2).await.unwrap();
            assert_eq!(count_of(&mut updates, Duration::from_secs(2)).await, Some(2));
        })
        .await
        .expect("private-bus badge forced refresh round trip timed out");
        daemon.kill().await.unwrap();
    }

    #[test]
    fn the_badge_state_file_refuses_symlinks_and_open_modes() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, b"{}").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(open_published(&link).is_err());

        let loose = dir.path().join("loose");
        fs::write(&loose, b"").unwrap();
        std::fs::set_permissions(&loose, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        assert!(open_published(&loose).is_err());

        let good = dir.path().join("good");
        let file = open_published(&good).unwrap();
        assert_eq!(std::fs::metadata(&good).unwrap().mode() & 0o777, 0o600);
        drop(file);
    }
}
