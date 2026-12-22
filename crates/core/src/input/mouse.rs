use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use tokio::sync::{Notify, oneshot};

use super::{Item, LaneId, TerminalInput, budget, encoded_len};

/// A physical press on a particular pane and control connection. Only a
/// successful write acknowledgment can authorize its release.
pub struct MouseHold {
    input: TerminalInput,
    session: String,
    block: String,
    connection: u64,
    press: Arc<Press>,
}

/// A release that may still be waiting for its press or for a connection.
/// The caller must revalidate pane identity and mouse mode before recovering it.
pub struct MouseRelease {
    hold: MouseHold,
    report: Arc<ReleaseReport>,
}

/// A report not yet submitted to its original pane's lane. Dropping a deferred
/// press cannot authorize its matching release.
pub struct MouseWrite {
    input: TerminalInput,
    lane: LaneId,
    session: String,
    report: Option<MouseReport>,
}

pub(super) struct ReleaseReport {
    press: Arc<Press>,
    bytes: Vec<u8>,
    consumed: AtomicBool,
}

pub(super) enum MouseReport {
    Press { bytes: Vec<u8>, press: Arc<Press> },
    Motion { bytes: Vec<u8>, press: Arc<Press> },
    Release(Arc<ReleaseReport>),
}

#[derive(Default)]
pub(super) struct Press {
    pub(super) ack: OnceLock<bool>,
    settled: Notify,
    cancelled: AtomicBool,
}

impl Press {
    pub(super) fn settle(&self, delivered: bool) {
        let _ = self.ack.set(delivered);
        self.settled.notify_one();
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(super) fn confirmed(&self) -> bool {
        !self.cancelled() && self.ack.get() == Some(&true)
    }
}

impl TerminalInput {
    /// Enqueues one intact mouse press on the pane's ordinary input lane.
    pub fn mouse_press(&self, connection: u64, session: &str, block: &str, bytes: Vec<u8>) -> Option<MouseHold> {
        let (hold, write) = self.prepare_mouse_press(connection, session, block, bytes)?;
        write.submit().then_some(hold)
    }

    /// Lets the caller order the press behind input that has not reached a lane yet.
    pub fn prepare_mouse_press(
        &self,
        connection: u64,
        session: &str,
        block: &str,
        bytes: Vec<u8>,
    ) -> Option<(MouseHold, MouseWrite)> {
        if !self.shared.fits_mouse_report(connection, session, block, &bytes) {
            return None;
        }
        let press = Arc::new(Press::default());
        let report = MouseReport::Press { bytes, press: press.clone() };
        let hold =
            MouseHold { input: self.clone(), session: session.to_owned(), block: block.to_owned(), connection, press };
        let write = hold.write(report);
        Some((hold, write))
    }
}

impl MouseHold {
    /// Waits for the press to be written and says whether Rex took it. One caller may wait.
    /// A lane dropped with its connection never settles, so tie the wait to the gesture.
    pub fn delivered(&self) -> impl Future<Output = bool> + Send + use<> {
        let press = self.press.clone();
        async move {
            while press.ack.get().is_none() {
                press.settled.notified().await;
            }
            press.confirmed()
        }
    }

    pub fn connection(&self) -> u64 {
        self.connection
    }

    /// Prevents queued reports from reaching a pane whose stream was replaced.
    pub fn cancel(&self) {
        self.press.cancelled.store(true, Ordering::Release);
    }

    /// Drag motion follows its press and is discarded if the press was refused.
    pub fn motion(&self, bytes: Vec<u8>) {
        if self.input.shared.fits_mouse_report(self.connection, &self.session, &self.block, &bytes) {
            self.write(MouseReport::Motion { bytes, press: self.press.clone() }).submit();
        }
    }

    /// The matching mouse-up. If offline, retain only this release, never the press.
    pub fn release(self, bytes: Vec<u8>) -> MouseRelease {
        let (release, write) = self.prepare_release(bytes);
        if let Some(write) = write {
            write.submit();
        }
        release
    }

    pub fn prepare_release(self, bytes: Vec<u8>) -> (MouseRelease, Option<MouseWrite>) {
        let report = Arc::new(ReleaseReport { press: self.press.clone(), bytes, consumed: AtomicBool::new(false) });
        let write = (!self.press.cancelled()
            && self.press.ack.get() != Some(&false)
            && self.input.shared.fits_mouse_report(self.connection, &self.session, &self.block, &report.bytes))
        .then(|| self.write(MouseReport::Release(report.clone())));
        (MouseRelease { hold: self, report }, write)
    }

    fn write(&self, report: MouseReport) -> MouseWrite {
        MouseWrite {
            input: self.input.clone(),
            lane: LaneId::block(self.connection, &self.block),
            session: self.session.clone(),
            report: Some(report),
        }
    }
}

impl MouseRelease {
    pub fn pending(&self) -> bool {
        !self.report.consumed.load(Ordering::Acquire) && self.hold.press.ack.get() != Some(&false)
    }

    /// Discards a queued release when the caller can no longer validate its target.
    pub fn cancel(&self) {
        self.report.cancel();
    }

    /// Invalidates the whole gesture when its pane or encoder is replaced.
    pub fn cancel_gesture(&self) {
        self.hold.cancel();
        self.cancel();
    }

    /// Sends a revalidated release only if it can go out immediately. Any input
    /// ahead of it could change the pane's mouse mode before the write starts.
    pub fn recover(&mut self, connection: u64) {
        Self::recover_batch(connection, &[self]);
    }

    /// Recover consecutive releases for one pane in one idle-lane submission.
    /// The caller must revalidate the target and encoder of each release.
    pub fn recover_batch(connection: u64, releases: &[&Self]) {
        let Some(first) = releases.first() else { return };
        let MouseHold { input, session, block, .. } = &first.hold;
        let shared = &input.shared;
        if !shared.is_live(connection) {
            return;
        }
        let eligible = |release: &&Self| {
            let hold = &release.hold;
            hold.connection != connection
                && Arc::ptr_eq(shared, &hold.input.shared)
                && hold.session == *session
                && hold.block == *block
                && release.pending()
        };
        let items = releases
            .iter()
            .copied()
            .filter(eligible)
            .filter_map(|release| {
                if release.hold.press.confirmed()
                    && shared.fits_mouse_report(connection, session, block, &release.report.bytes)
                {
                    Some(Item::Mouse(MouseReport::Release(release.report.clone())))
                } else {
                    if shared.is_live(connection) {
                        release.cancel();
                    }
                    None
                }
            })
            .collect();
        if shared.submit_items(LaneId::block(connection, block), session, items, true) {
            return;
        }
        if shared.is_live(connection) {
            for release in releases.iter().copied().filter(eligible) {
                release.cancel();
            }
        }
    }
}

impl MouseWrite {
    pub fn byte_len(&self) -> usize {
        self.report.as_ref().unwrap().bytes().len()
    }

    pub fn submit(self) -> bool {
        self.submit_with_fence(None)
    }

    /// A failure in earlier input on a live connection is not a disconnect.
    pub fn discard_after_failure(&self) {
        if self.input.shared.is_live(self.lane.connection)
            && let Some(MouseReport::Release(release)) = &self.report
        {
            release.cancel();
        }
    }

    /// Hold the caller's ordered queue until Rex answers the report.
    pub async fn send(self) -> bool {
        let (done, receipt) = oneshot::channel();
        self.submit_with_fence(Some(done)) && receipt.await.is_ok()
    }

    fn submit_with_fence(mut self, fence: Option<oneshot::Sender<()>>) -> bool {
        let shared = &self.input.shared;
        if !shared.is_live(self.lane.connection) {
            return false;
        }
        let report = self.report.take().unwrap();
        let ack = match &report {
            MouseReport::Press { press, .. } => Some(press.clone()),
            _ => None,
        };
        let mut items = vec![Item::Mouse(report)];
        items.extend(fence.map(Item::Fence));
        let accepted = shared.submit_to(self.lane.clone(), &self.session, items);
        if !accepted && let Some(press) = ack {
            press.settle(false);
        }
        accepted
    }
}

impl Drop for MouseWrite {
    fn drop(&mut self) {
        if let Some(MouseReport::Press { press, .. }) = &self.report {
            press.settle(false);
        }
    }
}

impl super::Shared {
    fn fits_mouse_report(&self, connection: u64, session: &str, block: &str, bytes: &[u8]) -> bool {
        !bytes.is_empty()
            && self.ctl.connection() == connection
            && budget(&self.ctl, session, block).is_some_and(|n| encoded_len(&String::from_utf8_lossy(bytes)) <= n)
    }
}

impl MouseReport {
    pub(super) fn bytes(&self) -> &[u8] {
        match self {
            Self::Press { bytes, .. } | Self::Motion { bytes, .. } => bytes,
            Self::Release(report) => &report.bytes,
        }
    }

    pub(super) fn waiting(&self) -> bool {
        match self {
            Self::Motion { press, .. } => !press.cancelled() && press.ack.get().is_none(),
            Self::Release(report) => {
                !report.press.cancelled()
                    && report.press.ack.get().is_none()
                    && !report.consumed.load(Ordering::Acquire)
            }
            Self::Press { .. } => false,
        }
    }
}

impl ReleaseReport {
    pub(super) fn cancel(&self) {
        self.consumed.store(true, Ordering::Release);
    }

    // Once handed off to control, a missing answer doesn't tell us whether
    // this release arrived. Don't retry it, even if the socket then drops.
    pub(super) fn take(&self) -> bool {
        self.press.confirmed() && !self.consumed.swap(true, Ordering::AcqRel)
    }
}
