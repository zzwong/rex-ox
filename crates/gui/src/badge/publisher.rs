//! The launcher badge is independent of the desktop notification daemon.

use std::{
    collections::HashMap,
    future::{Future, pending},
    time::Duration,
};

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
    async fn closed(&self);
    async fn launcher_started(&self);
    async fn flush(&self) -> zbus::Result<()>;
}

impl Transport for Bus {
    async fn publish(&self, count: i64) -> zbus::Result<()> {
        let uri = format!("application://{}.desktop", crate::DESKTOP_APP_ID);
        let properties = HashMap::from([("count", Variant::I64(count)), ("count-visible", Variant::Bool(count > 0))]);
        self.connection.emit_signal(None::<&str>, PATH, INTERFACE, "Update", &(uri, properties)).await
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
                        Some(*desired.borrow_and_update())
                    }
                    _ = refresh => Some(*desired.borrow_and_update()),
                    current = changed => current,
                };
                let Some(count) = next else {
                    if needs_clear || published.is_some() {
                        let _ = timeout(QUIT_TIMEOUT, async {
                            if needs_clear {
                                bus.publish(0).await?;
                            }
                            bus.flush().await
                        })
                        .await;
                    }
                    return;
                };
                // Finish the write before honoring shutdown: canceling it could leave a partial message.
                if !timeout(SEND_TIMEOUT, bus.publish(count)).await.is_ok_and(|result| result.is_ok()) {
                    break;
                }
                needs_clear = count > 0;
                published = Some(count);
            }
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
}
