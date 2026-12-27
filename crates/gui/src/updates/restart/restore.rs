//! A restart carries destinations, never commands, connection strings or a copy of Rex state.

use super::*;
use crate::{
    settings::{Settings, remote_control::HostIdentity},
    workspace::{self, Workspace, window_state},
};
use sha2::{Digest, Sha256};

pub(crate) const CAPABILITY: &str = "workspace-restore-v1";
pub(crate) const QUIET: &str = "quiet-restore-v1";
pub(crate) const CHILD: &str = "--internal-update-workspaces-v1";
pub(super) const LIMIT: usize = 64 * 1024;
const WINDOW_LIMIT: usize = 32;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    host: [u8; 32],
    pub(crate) session: String,
    pub(crate) geometry: window_state::Record,
    // Only the receiving launch can opt out of foreground SSH prompts.
    #[serde(skip)]
    pub(crate) quiet: bool,
}

// The same saved row can acquire a different address, or be removed and re-added.
// Compare the identity pinned on attachment, including its generation, on both sides.
fn fingerprint(host: &HostIdentity) -> [u8; 32] {
    let fields = match host {
        HostIdentity::Local(endpoint) => (endpoint, None),
        HostIdentity::Saved { endpoint, id, home, generation } => (endpoint, Some((id, home, generation))),
    };
    Sha256::digest(serde_json::to_vec(&fields).expect("string fields")).into()
}

impl Target {
    pub(crate) fn new(host: &HostIdentity, session: &str, geometry: window_state::Record) -> Self {
        Self { host: fingerprint(host), session: session.to_owned(), geometry, quiet: false }
    }

    pub(crate) fn matches(&self, host: Option<&HostIdentity>) -> bool {
        host.is_some_and(|host| fingerprint(host) == self.host)
    }

    pub(crate) fn resolve(&self, settings: &Settings, local: &str) -> Option<String> {
        std::iter::once(None).chain(settings.remote_hosts.iter().map(Some)).find_map(|slot| {
            let host = settings.remote_control_host(local, slot)?;
            self.matches(Some(&host)).then(|| slot.map_or(local, |h| &h.address).to_owned())
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    version: u8,
    windows: Vec<Target>,
}

impl Snapshot {
    fn valid(&self) -> bool {
        self.version == 1
            && (1..=WINDOW_LIMIT).contains(&self.windows.len())
            && self.windows.iter().all(|target| {
                !target.session.trim().is_empty()
                    && !target.session.chars().any(char::is_control)
                    && target.geometry.valid()
            })
    }

    pub(super) fn encode(&self) -> Result<Vec<u8>, Blocked> {
        let bytes = serde_json::to_vec(self).map_err(|_| Blocked::Limit)?;
        if !self.valid() || bytes.len() > LIMIT {
            return Err(Blocked::Limit);
        }
        Ok(bytes)
    }

    fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(bytes.len() <= LIMIT, "oversized workspace list");
        let snapshot: Self = serde_json::from_slice(bytes)?;
        anyhow::ensure!(snapshot.valid(), "invalid workspace list");
        Ok(snapshot)
    }

    pub(super) fn count(&self) -> usize {
        self.windows.len()
    }
}

pub(super) fn capture(cx: &mut App, current: Option<&Settings>, consent: UndoConsent) -> Result<Snapshot, Blocked> {
    if !cx.try_global::<RestartContext>().is_some_and(|context| context.allowed) {
        return Err(Blocked::Unmanaged);
    }
    if crate::quick_terminal::blocks_restart(cx) {
        return Err(Blocked::Quick);
    }
    if workspace::move_pending(cx) {
        return Err(Blocked::Transfers);
    }
    let mut handles = workspace::workspace_windows(cx);
    if handles.is_empty() {
        return Err(Blocked::Empty);
    }
    if handles.len() > WINDOW_LIMIT {
        return Err(Blocked::Limit);
    }
    handles.sort_by_key(|handle| window_state::activation_order(handle.window_id(), cx));
    let mut windows = Vec::new();
    for handle in handles {
        let target = handle
            .update(cx, |ws, window, cx| {
                let host = ws.restart_host(window, consent, cx)?;
                if let Some(settings) = current
                    && (settings.remote_control_source(&ws.local_server, ws.endpoint()).as_ref() != Some(host)
                        || settings.is_host_paused(ws.endpoint()))
                {
                    return Err(Blocked::Host);
                }
                Ok(Target::new(host, ws.shown_id(), window_state::Record::capture(ws, window, cx)))
            })
            .map_err(|_| Blocked::OtherWindows)??;
        windows.push(target);
    }
    if cx
        .windows()
        .iter()
        .any(|w| w.downcast::<Workspace>().is_none() && w.downcast::<crate::about::AboutWindow>().is_none())
    {
        return Err(Blocked::OtherWindows);
    }
    Ok(Snapshot { version: 1, windows })
}

pub(crate) struct Restore {
    pub windows: Vec<Target>,
    pub reservation: Option<File>,
    pub recovered: Option<String>,
    pub quiet: bool,
}

pub(crate) fn child_targets() -> anyhow::Result<Restore> {
    // Only this explicit launch has a duplex readiness socket. Cold launches never look for a file.
    let socket = UnixStream::from(fcntl_dupfd_cloexec(stdio::stdout(), 3)?);
    socket.set_read_timeout(Some(READY_LIMIT))?;
    let handoff::Handoff { request, snapshot, reservation } =
        handoff::receive(socket)?.ok_or_else(|| anyhow::anyhow!("missing restart request"))?;
    let copy = crate::updates::RunningCopy::detect();
    anyhow::ensure!(
        copy.tarball().is_some_and(|t| request.matches(t) && t.release == t.selected),
        "restart selection changed"
    );
    let mut windows = Snapshot::decode(&snapshot)?.windows;
    for target in &mut windows {
        target.quiet = request.quiet;
    }
    Ok(Restore { windows, reservation, recovered: request.recovered, quiet: request.quiet })
}

pub(crate) fn when_ready(expected: usize, cx: &mut App, ready: impl FnOnce() + 'static) {
    // The watcher owns the reservation, not the acknowledgement. Dropping
    // its callback on timeout, disconnect or window loss also ends exclusivity.
    let reservation = cx.try_global::<Presence>().and_then(Presence::startup_reservation);
    watch_windows(
        expected,
        cx,
        |window, cx| window_state::mapped(window, cx) || quiet::iconic(window),
        move || {
            drop(reservation);
            ready();
        },
    );
}

// A covered window can stop receiving frame callbacks altogether. Revisit all
// handles on the UI executor, including those which painted before a sibling.
fn watch_windows(
    expected: usize,
    cx: &mut App,
    mapped: impl Fn(&Window, &App) -> bool + 'static,
    ready: impl FnOnce() + 'static,
) {
    use std::cell::Cell;
    // The supervisor closes the socket earlier for an ordinary restart.
    let limit = if rustix::net::getpeername(stdio::stdout()).is_ok() { GUARDED_LIMIT } else { READY_LIMIT };
    let deadline = cx.background_executor().now() + limit;
    let handles = workspace::workspace_windows(cx);
    if expected == 0 || handles.len() != expected {
        return;
    }
    let mut pending = Vec::new();
    for handle in handles {
        let painted = Rc::new(Cell::new(false));
        let flag = painted.clone();
        let seen = Rc::new(Cell::new(false));
        let visibility = seen.clone();
        let Ok(subscription) = handle.update(cx, |_, window, _| {
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| flag.set(true));
                window.refresh();
            });
            window.refresh();
            // Map and unmap can both arrive between two polls.
            visibility.set(window.is_visible());
            window.observe_window_visibility(move |state, _, _| {
                if state.is_visible() {
                    visibility.set(true);
                }
            })
        }) else {
            return;
        };
        pending.push((handle, painted, seen, subscription));
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(40)).await;
            // The supervisor may have stopped waiting before this process opened a window.
            let out = stdio::stdout();
            if cx.background_executor().now() >= deadline
                || !matches!(poll(&mut [PollFd::new(&out, PollFlags::empty())], Some(&Timespec::default())), Ok(0))
            {
                return;
            }
            let mut done = true;
            for (handle, painted, seen, _) in &pending {
                let Ok(responsive) = handle.update(cx, |_, window, cx| {
                    if painted.get() {
                        return true;
                    }
                    if window.is_visible() {
                        return false;
                    }
                    if !seen.get() {
                        seen.set(mapped(window, cx));
                    }
                    seen.get()
                }) else {
                    return;
                };
                done &= responsive;
            }
            if done {
                ready();
                return;
            }
        }
    })
    .detach();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Legacy,
    Workspaces,
}

impl Protocol {
    fn parse(report: &str) -> Option<Self> {
        let line = report.strip_suffix('\n').unwrap_or(report);
        if line.contains(['\n', '\r']) {
            return None;
        }
        let mut words = line.split_ascii_whitespace();
        if words.next()? != "rex-gui" || !words.next()?.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        Some(if words.any(|word| word == CAPABILITY) { Self::Workspaces } else { Self::Legacy })
    }

    pub(crate) fn probe(tarball: &Tarball) -> Option<Self> {
        let selected = tarball.reread().filter(|t| t.selected == tarball.selected)?;
        Self::probe_path(&selected.bin.join("rex-gui"))
    }

    pub(super) fn probe_path(path: &Path) -> Option<Self> {
        Self::parse(&Self::report(path)?)
    }

    pub(in crate::updates) fn supports_quiet(path: &Path) -> bool {
        Self::report(path).is_some_and(|report| {
            Self::parse(&report) == Some(Self::Workspaces)
                && report.split_ascii_whitespace().any(|token| token == QUIET)
        })
    }

    fn report(path: &Path) -> Option<String> {
        let mut child = Command::new(path)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait().ok()? {
                if !status.success() {
                    return None;
                }
                let mut report = String::new();
                let pipe = child.stdout.take()?;
                fcntl_setfl(&pipe, OFlags::NONBLOCK).ok()?;
                pipe.take(4097).read_to_string(&mut report).ok()?;
                return (report.len() <= 4096).then_some(report);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    pub(super) fn payload(self, snapshot: &Snapshot) -> Result<Vec<u8>, Blocked> {
        match self {
            Self::Workspaces => snapshot.encode(),
            Self::Legacy if snapshot.count() == 1 => Ok(Vec::new()),
            Self::Legacy => Err(Blocked::Older),
        }
    }
}
