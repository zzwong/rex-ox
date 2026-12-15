//! Each wait is tied to this process, its installation and the exact
//! download. No installer or startup lock is held while waiting for windows.

use super::{
    Candidate, RunningCopy, background, coordinator,
    install::Tarball,
    notice,
    presence::Presence,
    restart::{self, Blocked, Decision, Pending},
    runner::Ended,
    transaction::{Journal, Selection},
    writer,
};
use crate::workspace::Workspace;
use gpui_kit::*;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(500);
const STALE: &str = "The update check is no longer current. Check again before choosing Relaunch when Idle.";
const CHANGED: &str = "The installed version changed. Reopen About Rex Ox to check.";
const UNSUPPORTED: &str =
    "Rex Ox can't reopen windows quietly on this desktop. Use Install Update and Relaunch instead.";

#[derive(Default)]
struct Idle {
    mapped: HashSet<WindowId>,
    input: HashMap<WindowId, (u64, u64)>,
    clock: Clock,
    generation: u64,
    job: Option<Job>,
    failure: Option<&'static str>,
}
impl Global for Idle {}

struct Job {
    version: String,
    consent: Consent,
    copy: Arc<RunningCopy>,
    stage: Stage,
    reason: WaitReason,
    _watch: Task<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitReason {
    Restart(Blocked),
    Message(&'static str),
}

impl WaitReason {
    fn message(self) -> &'static str {
        match self {
            Self::Restart(blocked) => blocked.reason(),
            Self::Message(message) => message,
        }
    }

    fn waiting_for_close(self) -> bool {
        matches!(self, Self::Restart(Blocked::LostClose | Blocked::UnconfirmedClose))
    }
}

enum Stage {
    Preparing,
    Ready(Candidate),
    Applying(Candidate),
    Installed(Selection),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ticket {
    generation: u64,
    consent: Consent,
    epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Consent {
    Once { dismissed: bool },
    Automatic,
}

impl Consent {
    fn fresh(self, version: &str) -> bool {
        fresh(version, matches!(self, Self::Once { dismissed: true }))
    }
}

impl Ticket {
    pub(super) fn automatic(self) -> bool {
        self.consent == Consent::Automatic
    }

    pub(super) fn permission(self, copy: &Tarball, offered: &str) -> std::io::Result<Option<std::fs::File>> {
        use crate::settings::{Settings, lock_sibling};
        use std::io::ErrorKind;
        let lock = if self.automatic() {
            let path = Settings::settings_path().ok_or(ErrorKind::NotFound)?;
            let lock = lock_sibling(&path, "Settings are being saved.")?;
            if !background::installs_enabled(copy) {
                return Err(ErrorKind::PermissionDenied.into());
            }
            Some(lock)
        } else {
            None
        };
        if !self.consent.fresh(offered) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(lock)
    }
}

// Only the nonblocking packet send holds this lock. A reveal can revoke a
// vote while the writer waits for settings or rechecks the release listing.
#[derive(Clone, Default)]
pub(super) struct Vote(Arc<Mutex<bool>>);

impl Vote {
    pub(super) fn send(&self, send: impl FnOnce()) -> bool {
        let Ok(revoked) = self.0.lock() else { return false };
        if *revoked {
            return false;
        }
        send();
        true
    }
}

pub(super) fn watch_vote(cx: &mut App) -> Vote {
    let vote = Vote::default();
    cx.global_mut::<Idle>().clock.vote = Some(vote.clone());
    vote
}

#[derive(Default)]
struct Clock {
    vote: Option<Vote>,
    since: Option<Instant>,
    last: Option<Instant>,
    suspended: Option<Duration>,
    epoch: u64,
}

impl Clock {
    fn reset(&mut self) {
        if let Some(vote) = self.vote.take() {
            *vote.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        }
        self.since = None;
        self.epoch += 1;
    }

    fn check_sleep(&mut self, suspended: Duration) {
        // A login bus isn't always available. Linux stops the monotonic
        // clock during sleep, while the boot clock continues to run.
        if self.suspended.replace(suspended).is_some_and(|before| before.abs_diff(suspended) > Duration::from_millis(1))
        {
            self.reset();
        }
    }

    fn sample(&mut self, now: Instant, clear: bool) -> bool {
        // A stalled UI cannot vouch for the intervening window state.
        if !clear || self.last.is_some_and(|last| now < last || now - last > POLL * 4) {
            self.reset();
        }
        self.last = Some(now);
        clear && now.duration_since(*self.since.get_or_insert(now)) >= WAIT
    }
}

pub(crate) fn install(cx: &mut App) {
    cx.set_global(Idle::default());
    cx.on_system_sleep(interrupt).detach();
    cx.on_system_wake(interrupt).detach();
    cx.on_window_closed(|cx, id| {
        let idle = cx.global_mut::<Idle>();
        idle.mapped.remove(&id);
        idle.input.remove(&id);
        interrupt(cx);
    })
    .detach();
    cx.on_app_quit(|cx| {
        cancel(cx);
        async {}
    })
    .detach();
}

pub(crate) fn interrupt(cx: &mut App) {
    if cx.has_global::<Idle>() {
        cx.global_mut::<Idle>().clock.reset();
    }
}

pub(crate) fn workspace_changed(ws: &Workspace, window: &Window, cx: &mut App) {
    // A dialog or other short-lived blocker can come and go between polls.
    // Ordinary redraws and output must not restart the wait.
    if cx.try_global::<Idle>().is_some_and(|idle| idle.clock.since.is_some())
        && ws.restart_host(window, Default::default(), cx).is_err()
    {
        interrupt(cx);
    }
}

pub(crate) fn visibility(window: &Window, visible: bool, cx: &mut App) {
    #[cfg(feature = "terminal-bench")]
    crate::terminal_bench::workspace_visibility(window.window_handle().window_id(), visible);
    if !cx.has_global::<Idle>() {
        return;
    }
    if visible {
        cx.global_mut::<Idle>().mapped.insert(window.window_handle().window_id());
    }
    interrupt(cx);
}

fn job(cx: &App) -> Option<&Job> {
    cx.try_global::<Idle>()?.job.as_ref()
}

pub(crate) fn preparing(cx: &App) -> bool {
    job(cx).is_some_and(|j| matches!(j.stage, Stage::Preparing))
}

pub(crate) fn ready(cx: &App) -> Option<Candidate> {
    match &job(cx)?.stage {
        Stage::Ready(candidate) => Some(candidate.clone()),
        _ => None,
    }
}

pub(crate) fn version(cx: &App) -> Option<&str> {
    Some(&job(cx)?.version)
}

pub(crate) fn failure(cx: &App) -> Option<&'static str> {
    cx.try_global::<Idle>()?.failure
}

pub(crate) fn clear_failure(cx: &mut App) {
    if failure(cx).is_some() {
        cx.global_mut::<Idle>().failure = None;
        cx.refresh_windows();
    }
}

pub(super) fn waiting_for_close(cx: &App) -> bool {
    job(cx).is_some_and(|job| job.reason.waiting_for_close())
}

pub(crate) fn status(cx: &App) -> Option<(u64, String)> {
    let job = job(cx)?;
    let version = &job.version;
    let reason = job.reason.message();
    let line = match job.stage {
        Stage::Preparing => format!("Preparing version {version} for Relaunch when Idle…"),
        Stage::Ready(_) if job.reason.waiting_for_close() => format!(
            "Version {version} is downloaded. {reason} Choose Install Update and Relaunch in the Command Palette to continue."
        ),
        Stage::Ready(_) => {
            format!("Version {version} will install after ten seconds with all windows hidden. {reason}")
        }
        Stage::Applying(_) => format!("Installing version {version}. Cancel stops the relaunch."),
        Stage::Installed(_) if job.reason.waiting_for_close() => format!(
            "Version {version} is installed. {reason} Choose Install Update and Relaunch in the Command Palette, then choose Restart now."
        ),
        Stage::Installed(_) => {
            format!("Version {version} is installed. Rex Ox will reopen when all windows are hidden. {reason}")
        }
    };
    Some((cx.global::<Idle>().generation, line))
}

pub(super) fn cancel_automatic(cx: &mut App) {
    if job(cx).is_some_and(|j| j.consent == Consent::Automatic) {
        cancel(cx);
    }
}

pub(crate) fn skip(cx: &mut App) {
    if let Some(version) = job(cx).filter(|j| j.consent == Consent::Automatic).map(|j| j.version.clone()) {
        notice::skip(&version, cx);
    }
    cancel(cx);
}

pub(crate) fn cancel(cx: &mut App) {
    if cx.has_global::<Idle>() {
        let idle = cx.global_mut::<Idle>();
        idle.failure = None;
        if idle.job.take().is_some() {
            idle.clock.reset();
            cx.refresh_windows();
        }
    }
}

fn fail(message: &'static str, cx: &mut App) {
    cancel(cx);
    cx.default_global::<Idle>().failure = Some(message);
    writer::tell_a_workspace(message.into(), true, cx);
    cx.refresh_windows();
}

fn hidden(backend: &str, mapped: bool, visible: bool, active: bool) -> bool {
    !active
        && !visible
        && match backend {
            "X11" => mapped,
            // The Wayland backend starts visible. Only suspension changes that.
            "Wayland" => true,
            _ => false,
        }
}

#[cfg(test)]
pub(crate) fn blocker(backend: &str, cx: &mut App) -> Option<&'static str> {
    wait_reason(backend, cx).map(WaitReason::message)
}

fn wait_reason(backend: &str, cx: &mut App) -> Option<WaitReason> {
    if let Some(reason) = restart::blocked(cx) {
        return Some(WaitReason::Restart(reason));
    }
    if crate::about::is_open(cx) {
        return Some(WaitReason::Message("Close About Rex Ox to start the wait."));
    }
    for handle in cx.windows() {
        let Some(ws) = handle.downcast::<Workspace>().and_then(|w| w.read(cx).ok()) else {
            return Some(WaitReason::Restart(Blocked::OtherWindows));
        };
        // A fast input round trip may neither wake the view nor leave a
        // lane outstanding at the next vote.
        let progress = ws.input_progress();
        let idle = cx.global_mut::<Idle>();
        if idle.input.insert(handle.window_id(), progress).is_some_and(|last| last != progress) {
            idle.clock.reset();
        }
        let mapped = idle.mapped.contains(&handle.window_id());
        if !handle
            .update(cx, |_, window, _| hidden(backend, mapped, window.is_visible(), window.is_window_active()))
            .unwrap_or(false)
        {
            return Some(WaitReason::Message("Your desktop hasn't reported that all windows are hidden."));
        }
    }
    None
}

fn sample(peer: Option<Blocked>, cx: &mut App) -> Option<Ticket> {
    let reason = peer.map(WaitReason::Restart).or_else(|| wait_reason(cx.compositor_name(), cx));
    let now = cx.background_executor().now();
    let idle = cx.global_mut::<Idle>();
    let job = idle.job.as_mut()?;
    use rustix::time::{ClockId, clock_gettime};
    let time = |id| {
        let now = clock_gettime(id);
        Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
    };
    idle.clock.check_sleep(time(ClockId::Boottime).saturating_sub(time(ClockId::Monotonic)));
    let ready = idle.clock.sample(now, reason.is_none());
    let ticket = Ticket { generation: idle.generation, epoch: idle.clock.epoch, consent: job.consent };
    let line = reason.unwrap_or(WaitReason::Message("Your sessions keep running."));
    if job.reason != line {
        job.reason = line;
        cx.refresh_windows();
    }
    ready.then_some(ticket)
}

pub(super) fn authorize(ticket: Ticket, cx: &mut App) -> bool {
    job(cx).is_some_and(|job| match job.stage {
        Stage::Applying(_) => true,
        Stage::Installed(_) => !ticket.automatic() || job.copy.tarball().is_some_and(background::installs_enabled),
        _ => false,
    }) && restart::quiet::qualified(cx)
        && sample(None, cx) == Some(ticket)
}

// A dismissal by a peer after this choice still vetoes it. A marker
// already present at consent hides the notice, not the explicit action.
pub(super) fn fresh(version: &str, dismissed_at_request: bool) -> bool {
    background::observation(version).is_some() && (dismissed_at_request || !notice::dismissed(version))
}

fn prepare(
    copy: &RunningCopy,
    version: &str,
    pinned: Option<&Candidate>,
    dismissed_at_request: bool,
) -> Result<Stage, &'static str> {
    if RunningCopy::detect() != *copy {
        return Err(CHANGED);
    }
    let tarball = copy.tarball().ok_or(CHANGED)?;
    if copy.needs_restart() {
        let pair = Journal::open(&tarball.data)
            .and_then(|j| j.installed_pair(tarball))
            .ok()
            .flatten()
            .filter(|pair| pair.version == version && restart::Protocol::supports_quiet(&tarball.bin.join("rex-gui")))
            .ok_or("Use Restart Rex Ox to open this installed version.")?;
        return Ok(Stage::Installed(pair));
    }
    if !fresh(version, dismissed_at_request) {
        return Err(STALE);
    }
    coordinator::pin(tarball, version, pinned)
        .map(Stage::Ready)
        .map_err(|_| "Couldn't verify the download. Check for updates again.")
}

// Unlike a one-shot request, never prepare or promote a missing download.
// It must remain eligible for eviction when downloads are switched off.
pub(super) fn automatic(copy: &Tarball, candidate: &Candidate, cx: &mut App) {
    if let Some(current) = job(cx) {
        if current.consent != Consent::Automatic
            || !matches!(&current.stage, Stage::Ready(old) if !old.same_download(candidate))
        {
            return;
        }
        cancel(cx);
    }
    if writer::writer(cx).read(cx).running().is_some() || notice::dismissed(&candidate.version) {
        return;
    }
    if !restart::quiet::qualified(cx) {
        cx.default_global::<Idle>().failure = Some(UNSUPPORTED);
        cx.refresh_windows();
        return;
    }
    let presence = cx.try_global::<Presence>().cloned().unwrap_or_default();
    let idle = cx.default_global::<Idle>();
    idle.clock.reset();
    idle.failure = None;
    idle.generation += 1;
    let generation = idle.generation;
    let watch = cx.spawn(async move |cx| monitor(generation, presence, cx).await);
    cx.global_mut::<Idle>().job = Some(Job {
        version: candidate.version.clone(),
        consent: Consent::Automatic,
        copy: Arc::new(RunningCopy::SelectedTarball(copy.clone())),
        stage: Stage::Ready(candidate.clone()),
        reason: WaitReason::Message("Your sessions keep running."),
        _watch: watch,
    });
    cx.refresh_windows();
}

pub(crate) fn request(copy: Arc<RunningCopy>, version: String, pinned: Option<Candidate>, cx: &mut App) {
    if job(cx).is_some() || !copy.can_relaunch() || writer::writer(cx).read(cx).running().is_some() {
        return;
    }
    if !restart::quiet::qualified(cx) {
        cx.default_global::<Idle>().failure = Some(UNSUPPORTED);
        cx.refresh_windows();
        return;
    }
    let idle = cx.default_global::<Idle>();
    idle.failure = None;
    idle.generation += 1;
    let generation = idle.generation;
    let target = copy.clone();
    let offered = version.clone();
    let dismissed_at_request = notice::dismissed(&version);
    let presence = cx.try_global::<Presence>().cloned().unwrap_or_default();
    let watch = cx.spawn(async move |cx| {
        // Join a transfer started by the notice before taking its cache lock.
        while cx.update(|cx| notice::downloading(cx).is_some()) {
            cx.background_executor().timer(POLL).await;
        }
        if !cx.update(|cx| current(generation, cx)) {
            return;
        }
        let prepared = cx
            .background_executor()
            .spawn(async move { prepare(&target, &offered, pinned.as_ref(), dismissed_at_request) })
            .await;
        cx.update(|cx| {
            if !current(generation, cx) {
                return;
            }
            match prepared {
                Ok(stage) => {
                    cx.global_mut::<Idle>().job.as_mut().unwrap().stage = stage;
                    interrupt(cx);
                    cx.refresh_windows();
                }
                Err(message) => fail(message, cx),
            }
        });
        monitor(generation, presence, cx).await;
    });
    cx.global_mut::<Idle>().job = Some(Job {
        version,
        consent: Consent::Once { dismissed: dismissed_at_request },
        copy,
        stage: Stage::Preparing,
        reason: WaitReason::Message(""),
        _watch: watch,
    });
    cx.refresh_windows();
}

async fn monitor(generation: u64, presence: Presence, cx: &mut AsyncApp) {
    loop {
        cx.background_executor().timer(POLL).await;
        let Some((copy, version, applying, consent)) = cx.update(|cx| {
            let job = job(cx)?;
            Some((job.copy.clone(), job.version.clone(), matches!(job.stage, Stage::Applying(_)), job.consent))
        }) else {
            return;
        };
        let owner = presence.clone();
        let check = cx
            .background_executor()
            .spawn(async move {
                if consent == Consent::Automatic && !copy.tarball().is_some_and(background::installs_enabled) {
                    return None;
                }
                Some(if !copy.needs_restart() && !consent.fresh(&version) {
                    Err(STALE)
                } else if applying {
                    Ok(None)
                } else if RunningCopy::detect() != *copy {
                    Err(CHANGED)
                } else {
                    Ok(owner.blocker())
                })
            })
            .await;
        let restart = cx.update(|cx| {
            // A switch can finish while the old selection's probe is in flight.
            if applying != job(cx).is_some_and(|j| matches!(j.stage, Stage::Applying(_))) {
                return None;
            }
            // A separate Settings window can revoke permission before the
            // next settings reload. Opting out isn't an installer failure.
            let Some(check) = check else {
                if current(generation, cx) {
                    cancel(cx);
                }
                return None;
            };
            advance(generation, check, cx)
        });
        if let Some((ticket, copy, pair)) = restart {
            let owner = presence.clone();
            let tarball = copy.tarball().unwrap().clone();
            let probe = cx.background_executor().spawn(async move { Pending::reserve_quiet(&tarball, pair, &owner) });
            let reservation = monitor_probe(probe, cx, |cx| {
                sample(None, cx);
            })
            .await;
            cx.update(|cx| {
                if !current(generation, cx) || !authorize(ticket, cx) {
                    return;
                }
                match reservation {
                    Err(reason) if reason == Blocked::Peer.reason() => interrupt(cx),
                    Err(reason) => fail(reason, cx),
                    Ok(pending) => {
                        if let Err(reason) = pending.restart(&copy, writer::Relaunch::Idle(ticket), cx) {
                            fail(reason, cx);
                        }
                    }
                }
            });
        }
    }
}

// Keep sampling the UI while a single reservation checks the pair. The
// reservation owns peer exclusion; a second presence probe would see our
// own exclusive lease. Only the original, uninterrupted ticket may quit.
async fn monitor_probe<T: Unpin + 'static>(mut probe: Task<T>, cx: &mut AsyncApp, mut tick: impl FnMut(&mut App)) -> T {
    use futures::future::{Either, select};
    loop {
        match select(probe, cx.background_executor().timer(POLL)).await {
            Either::Left((result, _)) => return result,
            Either::Right((_, pending)) => {
                probe = pending;
                cx.update(&mut tick);
            }
        }
    }
}

fn advance(
    generation: u64,
    check: Result<Option<Blocked>, &'static str>,
    cx: &mut App,
) -> Option<(Ticket, Arc<RunningCopy>, Selection)> {
    if !current(generation, cx) {
        return None;
    }
    let peer = match check {
        Ok(peer) => peer,
        Err(message) => {
            fail(message, cx);
            return None;
        }
    };
    let ticket = sample(peer, cx)?;
    if !restart::quiet::qualified(cx) {
        fail(UNSUPPORTED, cx);
        return None;
    }
    let job = cx.global_mut::<Idle>().job.as_mut()?;
    let copy = job.copy.clone();
    match &job.stage {
        Stage::Ready(candidate) => {
            let candidate = candidate.clone();
            job.stage = Stage::Applying(candidate.clone());
            let result = writer::writer(cx).update(cx, |writer, cx| {
                writer.install(
                    copy,
                    candidate.version.clone(),
                    Some(candidate),
                    Some(writer::Relaunch::Idle(ticket)),
                    cx,
                )
            });
            if let Err(message) = result {
                fail(message, cx);
            }
            None
        }
        Stage::Installed(pair) => Some((ticket, copy, pair.clone())),
        _ => None,
    }
}

fn current(generation: u64, cx: &App) -> bool {
    cx.try_global::<Idle>().is_some_and(|idle| idle.generation == generation && idle.job.is_some())
}

// Only a positive pre-commit veto can return to Ready. After a switch the
// candidate is gone; retain the exact pair but release both reservations.
pub(super) fn finish(
    ticket: Ticket,
    ended: &Ended,
    copy: &RunningCopy,
    outcome: Option<Decision>,
    cx: &mut App,
) -> Result<bool, &'static str> {
    if !current(ticket.generation, cx) {
        return Ok(false);
    }
    let job = cx.global_mut::<Idle>().job.as_mut().unwrap();
    match (ended, outcome) {
        (Ended::Blocked(_), Some(Decision::Deferred)) if *job.copy == *copy => {
            if let Stage::Applying(candidate) = &job.stage {
                job.stage = Stage::Ready(candidate.clone());
                interrupt(cx);
                return Ok(true);
            }
        }
        (Ended::Done { unchanged: false, .. }, Some(Decision::Switched(pending))) if copy.needs_restart() => {
            job.stage = Stage::Installed(pending.pair.clone());
            job.copy = Arc::new(copy.clone());
            if !pending.clear() {
                interrupt(cx);
            } else if authorize(ticket, cx) {
                cancel(cx);
                pending.restart(copy, writer::Relaunch::Idle(ticket), cx)?;
            }
            return Ok(true);
        }
        _ => (),
    }
    cancel(cx);
    Ok(false)
}

#[cfg(test)]
pub(crate) mod tests;
