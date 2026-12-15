//! Restart only this client, after its normal quit path has finished.

use std::{
    cell::RefCell,
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{OFlags, fcntl_setfl},
    io::fcntl_dupfd_cloexec,
    process::{Pid, PidfdFlags, getpid, getppid, pidfd_open},
    stdio,
    time::Timespec,
};
use serde::{Deserialize, Serialize};

use super::{
    install::{Tarball, installer_command},
    presence::{Presence, Reservation},
    runner::Ended,
    transaction::Selection,
    writer::Relaunch,
};
use crate::attachments::UndoConsent;

mod commit;
mod fallback;
mod handoff;
pub(crate) mod quiet;
use commit::Guards;
pub(super) use commit::{Commit, Decision, Pending};
mod restore;
pub(crate) use restore::{CAPABILITY, CHILD as RESTORE_CHILD, Protocol, QUIET, Target, child_targets};

pub(crate) const SUPERVISOR: &str = "--internal-update-supervisor";
pub(crate) const CHILD: &str = "--internal-update-child";
const READY: &[u8] = b"rex-update-ui-ready-v1\n";
const UNCONFIRMED: &[u8; READY.len()] = b"rex-update-ui-abort-v1\n";
const READY_LIMIT: Duration = Duration::from_secs(15);
// One allowance for startup, late frames and confirmation of an early exit.
const GUARDED_LIMIT: Duration = Duration::from_secs(25);
const TITLE: &str = "Rex Ox update";

#[derive(Clone, Default)]
pub(crate) struct Restart(Rc<RefCell<Option<Gate>>>);

struct Gate {
    reservation: Reservation,
    socket: UnixStream,
    request: Vec<u8>,
}

struct RestartContext {
    allowed: bool,
    gate: Restart,
}

impl Global for RestartContext {}

/// The install roots the restarted client opens through.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    bin: PathBuf,
    data: PathBuf,
    selected: String,
    restore: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    quiet: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pair: Option<Selection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovered: Option<String>,
}

impl Request {
    fn matches(&self, tarball: &Tarball) -> bool {
        self.bin == tarball.bin && self.data == tarball.data && tarball.selected == self.selected.as_str()
    }

    fn message(&self, snapshot: &[u8]) -> anyhow::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(self)?;
        anyhow::ensure!(bytes.len() <= 16 * 1024, "restart request too large");
        bytes.push(b'\n');
        bytes.extend_from_slice(snapshot);
        Ok(bytes)
    }

    fn read(input: impl Read) -> anyhow::Result<Option<(Self, Vec<u8>)>> {
        let mut bytes = Vec::new();
        input.take((16 * 1024 + restore::LIMIT + 2) as u64).read_to_end(&mut bytes)?;
        if bytes.is_empty() {
            return Ok(None);
        }
        let end = bytes.iter().position(|b| *b == b'\n').ok_or_else(|| anyhow::anyhow!("incomplete restart"))?;
        anyhow::ensure!(end <= 16 * 1024, "restart request too large");
        let request: Self = serde_json::from_slice(&bytes[..end])?;
        let snapshot = bytes.split_off(end + 1);
        anyhow::ensure!(
            snapshot.len() <= restore::LIMIT && request.restore != snapshot.is_empty(),
            "invalid restart payload"
        );
        Ok(Some((request, snapshot)))
    }
}

impl Restart {
    pub(crate) fn install(&self, allowed: bool, cx: &mut App) {
        cx.set_global(RestartContext { allowed, gate: self.clone() });
    }

    pub(crate) fn finish(self) {
        if let Some(mut gate) = self.0.take()
            && let Ok(file) = gate.reservation.handoff()
        {
            let _ = handoff::send(&mut gate.socket, &gate.request, &file);
        }
    }
}

/// Why **Restart Rex Ox** can't run now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Blocked {
    /// This process can't start the copy that replaces it.
    Unmanaged,
    Peer,
    Ownership,
    OtherWindows,
    Empty,
    Quick,
    Transfers,
    Forwards,
    Detached,
    Dialog,
    Input,
    UndoClose,
    UnconfirmedClose,
    LostClose,
    Attachment,
    Host,
    Limit,
    Older,
}

impl Blocked {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Unmanaged => "Rex Ox cannot repeat this launch. Close it and reopen it the same way.",
            Self::Peer => "Close the other Rex Ox process using this install, then restart.",
            Self::Ownership => "Rex Ox cannot check who is using this install. Close and reopen Rex Ox yourself.",
            Self::OtherWindows => "Close Settings, diagnostics and other extra windows before restarting.",
            Self::Empty => "Open a workspace before restarting.",
            Self::Quick => "Hide Quick Terminal before restarting.",
            Self::Forwards => "Stop local port forwards before restarting.",
            Self::Detached => "Close detached tab and pane windows before restarting.",
            Self::Dialog => "Finish editing and close dialogs in your workspaces before restarting.",
            Self::Input => "Wait for terminal input and pastes to finish.",
            Self::UndoClose => "Waiting until Undo Close expires.",
            Self::UnconfirmedClose => "Waiting for the server to confirm a close.",
            Self::LostClose => {
                "A close reply was lost. Waiting up to 10 minutes and 16 seconds for Undo Close to expire. To restart sooner, choose Install Update and Relaunch in the Command Palette."
            }
            Self::Attachment => "Wait for each workspace to connect and finish switching sessions or hosts.",
            Self::Host => "Choose a saved host or This Computer in each workspace before restarting.",
            Self::Limit => "Close some workspaces before restarting. Rex Ox can reopen up to 32 windows.",
            Self::Older => "The installed version can restart with only one workspace. Close the others first.",
            Self::Transfers => "Wait for transfers and pane or tab moves to finish.",
        }
    }

    /// The reason in a few words, to fit under the button it disables.
    pub(crate) fn brief(self) -> &'static str {
        match self {
            Self::Unmanaged => "This launch cannot be repeated",
            Self::Peer => "Close the other Rex Ox process",
            Self::Ownership => "Close and reopen Rex Ox",
            Self::OtherWindows => "Close extra windows first",
            Self::Empty => "Open a workspace first",
            Self::Quick => "Hide Quick Terminal first",
            Self::Forwards => "Stop port forwards first",
            Self::Detached => "Close detached views first",
            Self::Dialog => "Finish edits and close dialogs",
            Self::Input => "Wait for terminal input",
            Self::UndoClose => "Wait for Undo Close to expire",
            Self::UnconfirmedClose => "Waiting for a close reply",
            Self::LostClose => "A close reply was lost",
            Self::Attachment => "Wait for workspaces to connect",
            Self::Host => "Choose a saved host first",
            Self::Limit => "Close some workspaces first",
            Self::Older => "Only one workspace supported",
            Self::Transfers => "Wait for transfers and moves",
        }
    }
}

pub(crate) fn blocked(cx: &mut App) -> Option<Blocked> {
    blocked_with(Default::default(), cx)
}

pub(crate) fn blocked_with(consent: UndoConsent, cx: &mut App) -> Option<Blocked> {
    restore::capture(cx, None, consent).and_then(|snapshot| snapshot.encode()).err()
}

pub(crate) struct Plan {
    protocol: Protocol,
    pair: Option<Selection>,
}

impl Plan {
    pub(crate) fn probe(tarball: &Tarball, combined: bool) -> Option<Self> {
        let protocol = Protocol::probe(tarball)?;
        let pair = if combined && tarball.previous && protocol == Protocol::Workspaces {
            super::transaction::Journal::open(&tarball.data).ok()?.installed_pair(tarball).ok()?
        } else {
            None
        };
        Some(Self { protocol, pair })
    }
}

impl From<Protocol> for Plan {
    fn from(protocol: Protocol) -> Self {
        Self { protocol, pair: None }
    }
}

pub(crate) fn start(
    tarball: &Tarball,
    plan: impl Into<Plan>,
    reservation: Reservation,
    consent: UndoConsent,
    cx: &mut App,
) -> Result<(), &'static str> {
    let plan = plan.into();
    start_reserved(
        tarball,
        plan.protocol,
        Guards { reservation, startup: reserve_startup()? },
        plan.pair,
        Relaunch::Now(consent),
        cx,
    )
}

fn reserve_startup() -> Result<Option<OwnedFd>, &'static str> {
    pidfd_open(getpid(), PidfdFlags::empty()).map_err(|_| Blocked::Unmanaged.reason())?;
    crate::activation::Scope::for_launch(true)
        .and_then(|scope| scope.map(|scope| scope.reserve_restart()).transpose())
        .map_err(|_| "Rex Ox is already opening. Wait for it to finish before restarting.")
}

fn capture(mode: Relaunch, cx: &mut App) -> Result<restore::Snapshot, &'static str> {
    let settings = crate::settings::Settings::settings_path()
        .and_then(|path| crate::settings::Settings::load_from_path_checked(&path).ok())
        .ok_or("Could not read the saved hosts. Check your settings before restarting.")?;
    let snapshot = restore::capture(cx, Some(&settings), mode.undo()).map_err(Blocked::reason)?;
    snapshot.encode().map_err(Blocked::reason)?;
    Ok(snapshot)
}

fn start_reserved(
    tarball: &Tarball,
    protocol: Protocol,
    guards: Guards,
    pair: Option<Selection>,
    mode: Relaunch,
    cx: &mut App,
) -> Result<(), &'static str> {
    const FAILED: &str = "Couldn't restart Rex Ox. Close and reopen it to use the installed version.";
    let Guards { reservation, startup } = guards;
    let snapshot = capture(mode, cx)?;
    let quiet = matches!(mode, Relaunch::Idle(_));
    let payload = protocol.payload(&snapshot).map_err(Blocked::reason)?;
    let restart = cx.global::<RestartContext>().gate.clone();
    if restart.0.borrow().is_some() {
        return Err(FAILED);
    }
    if !reservation.covers(&tarball.data) {
        return Err(Blocked::Ownership.reason());
    }
    let request = Request {
        bin: tarball.bin.clone(),
        data: tarball.data.clone(),
        selected: tarball.selected.to_str().ok_or(FAILED)?.into(),
        restore: !payload.is_empty(),
        quiet,
        pair,
        recovered: None,
    };
    // Check again at the point of quit: the window may be showing a
    // selection that a terminal install has changed since.
    tarball.reread().filter(|t| request.matches(t)).ok_or(FAILED)?;
    let request = request.message(&payload).map_err(|_| FAILED)?;
    let (socket, peer) = UnixStream::pair().map_err(|_| FAILED)?;
    socket.set_write_timeout(Some(Duration::from_millis(250))).map_err(|_| FAILED)?;
    Command::new("/proc/self/exe")
        .args([SUPERVISOR, &std::process::id().to_string()])
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID")
        .stdin(Stdio::from(OwnedFd::from(peer)))
        .stdout(startup.map_or_else(Stdio::null, Stdio::from))
        .process_group(0)
        .spawn()
        .map_err(|_| FAILED)?;
    restart.0.replace(Some(Gate { reservation, socket, request }));
    let workspace = crate::workspace::workspace_windows(cx)[0];
    // If Quit is refused, a later unrelated quit must not consume this handoff.
    let quitting = workspace.update(cx, |ws, window, cx| {
        ws.command_in(crate::workspace::Command::Quit, window, cx);
        ws.transfer_exit_pending(cx)
    });
    if !quitting.unwrap_or(false) {
        restart.0.take();
        return Err(FAILED);
    }
    Ok(())
}

// Carry the startup flock across both execs on otherwise unused standard
// descriptors. Move it to a CLOEXEC descriptor before either process starts
// workers; unrelated children must not extend the lifetime of this lock.
fn take_startup_gate(supervisor: bool) -> io::Result<Option<OwnedFd>> {
    let fd = if supervisor { stdio::stdout() } else { stdio::stdin() };
    let gate = File::from(fcntl_dupfd_cloexec(fd, 3)?);
    if !gate.metadata()?.is_dir() {
        return Ok(None);
    }
    let null = fs::OpenOptions::new().read(true).write(true).open("/dev/null")?;
    if supervisor {
        stdio::dup2_stdout(&null)?;
    } else {
        stdio::dup2_stdin(&null)?;
    }
    Ok(Some(gate.into()))
}

pub(crate) fn child_startup_gate() -> io::Result<Option<OwnedFd>> {
    take_startup_gate(false)
}

pub(crate) fn supervise(parent: &str) -> anyhow::Result<()> {
    let startup = take_startup_gate(true)?;
    let parent = Pid::from_raw(parent.parse()?).ok_or_else(|| anyhow::anyhow!("invalid restart parent"))?;
    let old = if getppid() == Some(parent) {
        match pidfd_open(parent, PidfdFlags::empty()) {
            Ok(fd) => Some(fd),
            Err(rustix::io::Errno::SRCH) => None,
            Err(error) => return Err(error.into()),
        }
    } else {
        None
    };
    let socket = UnixStream::from(fcntl_dupfd_cloexec(stdio::stdin(), 3)?);
    let Some(handoff::Handoff { request, snapshot, reservation }) = handoff::receive(socket)? else { return Ok(()) };
    let reservation = reservation.ok_or_else(|| anyhow::anyhow!("missing restart reservation"))?;
    // An interrupted wait isn't evidence that the activation listener is gone.
    if let Some(old) = old {
        let mut fds = [PollFd::new(&old, PollFlags::IN)];
        if !matches!(poll(&mut fds, Some(&Timespec { tv_sec: 10, tv_nsec: 0 })), Ok(1))
            || !fds[0].revents().contains(PollFlags::IN)
        {
            drop((reservation, startup));
            recovery_window(Failure::StillRunning.line(), None, None, request.quiet);
            return Ok(());
        }
    }
    let mut request = request;
    if let Some(pair) = request.pair.take() {
        let failure = fallback::run(&mut request, &snapshot, startup, &reservation, &pair);
        drop(reservation);
        if let Some(message) = failure {
            // Never retry a mutation here. A terminal rollback is useful only
            // if the first attempt definitively left the same pair in place.
            let command = (message == PREVIOUS_FAILED)
                .then(|| rollback_offer(&request))
                .flatten()
                .filter(|(_, actual)| *actual == pair)
                .map(|(command, _)| command);
            recovery_window(message, command, None, request.quiet);
        }
        return Ok(());
    }
    let mut update = None;
    let result = launch(&request, &snapshot, startup, &reservation, &mut update).map(Some);
    drop(reservation);
    let Some(mut failure) = Failure::of(&result) else { return Ok(()) };
    // A broken readiness channel doesn't prove that the child stopped.
    if update.as_mut().is_some_and(|child| !matches!(child.try_wait(), Ok(Some(_)))) {
        failure = Failure::NotSeen;
    }
    let (command, previous) = (failure == Failure::NotOpened)
        .then(|| rollback_offer(&request))
        .flatten()
        .map(|(command, pair)| {
            let rollback: Rollback = Box::new(move || {
                use_previous(&request, update, |tarball| {
                    match super::coordinator::rollback_pair(tarball, Some(&pair)) {
                        Ok(restored) => Ended::Done { version: Some(restored.current.version), unchanged: false },
                        Err(ended) => ended,
                    }
                })
            });
            (command, rollback)
        })
        .unzip();
    recovery_window(failure.line(), command, previous, false);
    Ok(())
}

fn rollback_offer(request: &Request) -> Option<(String, Selection)> {
    let tarball = Tarball::at(&request.data).filter(|t| request.matches(t) && t.previous)?;
    let pair = super::transaction::Journal::open(&tarball.data).ok()?.inspect(&tarball).ok()?;
    pair.previous.as_ref()?;
    Some((installer_command(&tarball, "--rollback"), pair))
}

enum Restarted {
    Ready,
    Unconfirmed,
}

/// Why the recovery window opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    StillRunning,
    NotSeen,
    NotOpened,
}

impl Failure {
    /// `None` when a client opened. `Ok(None)` is a restart that launched
    /// nothing because the old client had not quit.
    fn of(result: &anyhow::Result<Option<Restarted>>) -> Option<Self> {
        match result {
            Ok(Some(Restarted::Ready)) => None,
            Ok(None) => Some(Self::StillRunning),
            Ok(Some(Restarted::Unconfirmed)) => Some(Self::NotSeen),
            Err(_) => Some(Self::NotOpened),
        }
    }

    fn line(self) -> &'static str {
        match self {
            Self::StillRunning => "Rex Ox took too long to quit, so the installed version didn't open.",
            Self::NotSeen => "Rex Ox couldn't confirm that all workspace windows opened.",
            Self::NotOpened => "Couldn't open the installed version of Rex Ox.",
        }
    }
}

/// Opens the release the install selects now, through its public launcher.
fn launch(
    request: &Request,
    snapshot: &[u8],
    startup: Option<OwnedFd>,
    reservation: &File,
    update: &mut Option<Child>,
) -> anyhow::Result<Restarted> {
    let tarball = Tarball::at(&request.data).filter(|tarball| request.matches(tarball));
    anyhow::ensure!(tarball.is_some(), "the install changed");
    let entry = request.bin.join("rex-gui");
    if request.restore {
        return launch_workspaces(request, snapshot, startup, reservation, update, Instant::now() + READY_LIMIT);
    }
    let child = update.insert(
        Command::new(&entry)
            .arg(CHILD)
            .stdin(startup.map_or_else(Stdio::null, Stdio::from))
            .stdout(Stdio::piped())
            .spawn()?,
    );
    await_ready(child, READY_LIMIT)
}

fn launch_workspaces(
    request: &Request,
    snapshot: &[u8],
    startup: Option<OwnedFd>,
    reservation: &File,
    update: &mut Option<Child>,
    deadline: Instant,
) -> anyhow::Result<Restarted> {
    let (mut socket, peer) = UnixStream::pair()?;
    socket.set_write_timeout(Some(READY_LIMIT))?;
    let message = request.message(snapshot)?;
    let child = update.insert(
        Command::new(request.bin.join("rex-gui"))
            .arg(RESTORE_CHILD)
            .stdin(startup.map_or_else(Stdio::null, Stdio::from))
            .stdout(Stdio::from(OwnedFd::from(peer)))
            .spawn()
            .map_err(fallback::Spawn)?,
    );
    handoff::send(&mut socket, &message, reservation)?;
    socket.shutdown(std::net::Shutdown::Write)?;
    observe(child, socket, deadline)
}

fn await_ready(child: &mut Child, limit: Duration) -> anyhow::Result<Restarted> {
    let pipe = child.stdout.take().expect("piped readiness");
    observe(child, pipe, Instant::now() + limit)
}

fn observe(child: &mut Child, mut pipe: impl Read + std::os::fd::AsFd, deadline: Instant) -> anyhow::Result<Restarted> {
    fcntl_setfl(&pipe, OFlags::NONBLOCK)?;
    let mut reply = [0; READY.len()];
    let mut used = 0;
    while Instant::now() < deadline {
        match pipe.read(&mut reply[used..]) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
            Ok(n) => used += n,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if child.try_wait()?.is_some() {
                    // Drain a final acknowledgement written between read and wait.
                    used += pipe.read(&mut reply[used..])?;
                    if used != READY.len() {
                        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                    }
                }
            }
            Err(error) => return Err(error.into()),
        }
        if reply[..used] == UNCONFIRMED[..used] {
            if used == UNCONFIRMED.len() {
                return Ok(Restarted::Unconfirmed);
            }
        } else {
            anyhow::ensure!(reply[..used] == READY[..used], "unexpected readiness reply");
            if used == READY.len() {
                return Ok(Restarted::Ready);
            }
        }
        std::thread::sleep(Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())));
    }
    // A slow client may still open. Never stop it or select another version.
    Ok(Restarted::Unconfirmed)
}

pub(crate) fn ready(expected: usize, cx: &mut App) {
    ready_on(expected, io::stdout(), cx);
}

// Losing a handle or dropping the observer is a terminal result too. EOF
// alone would let a later, unrelated quit look like a failed launch.
struct Readiness<W: Write>(std::cell::Cell<Option<W>>);

impl<W: Write> Readiness<W> {
    fn finish(&self, message: &[u8]) {
        if let Some(mut out) = self.0.take() {
            let _ = out.write_all(message).and_then(|_| out.flush());
        }
    }
}

impl<W: Write> Drop for Readiness<W> {
    fn drop(&mut self) {
        self.finish(UNCONFIRMED);
    }
}

fn ready_on(expected: usize, out: impl Write + 'static, cx: &mut App) {
    let signal = Rc::new(Readiness(std::cell::Cell::new(Some(out))));
    let quit = Rc::downgrade(&signal);
    let subscription = cx.on_app_quit(move |_| {
        // Shutdown need not run another timer turn before process exit.
        if let Some(signal) = quit.upgrade() {
            signal.finish(UNCONFIRMED);
        }
        async {}
    });
    restore::when_ready(expected, cx, move || {
        signal.finish(READY);
        drop(subscription);
    });
}

/// Switches back to the earlier release and opens its client. `Err` is the
/// line the recovery window shows instead.
type Rollback = Box<dyn FnOnce() -> Result<(), &'static str> + Send>;

const PREVIOUS_CHANGED: &str = "The installed version changed after the restart. Nothing was switched.";
const PREVIOUS_FAILED: &str = "Couldn't switch to the earlier version. Nothing was switched.";
const PREVIOUS_UNKNOWN: &str =
    "Couldn't confirm whether the earlier version is installed. Open Rex Ox from your launcher to check.";
const PREVIOUS_INSTALLED: &str = "The earlier version is installed. Open Rex Ox from your launcher.";
const PREVIOUS_UPDATE_OPEN: &str =
    "The earlier version is installed. Quit the newer Rex Ox, then open Rex Ox from your launcher.";

fn use_previous(
    request: &Request,
    mut update: Option<Child>,
    rollback: impl FnOnce(&Tarball) -> Ended,
) -> Result<(), &'static str> {
    // The window may have waited while a terminal install changed the selection.
    let tarball = Tarball::at(&request.data)
        .filter(|tarball| request.matches(tarball) && tarball.previous)
        .ok_or(PREVIOUS_CHANGED)?;
    match rollback(&tarball) {
        Ended::Done { .. } => open_previous(&request.bin, update.as_mut()),
        Ended::Refused(_) | Ended::Blocked(_) | Ended::Unstarted => Err(PREVIOUS_FAILED),
        Ended::Unknown => Err(PREVIOUS_UNKNOWN),
    }
}

/// Opens the earlier release as an ordinary launch, with no window to
/// recover to if it fails.
fn open_previous(bin: &Path, update: Option<&mut Child>) -> Result<(), &'static str> {
    // A newer client that is still starting would take this launch over.
    if update.is_some_and(|child| !matches!(child.try_wait(), Ok(Some(_)))) {
        return Err(PREVIOUS_UPDATE_OPEN);
    }
    Command::new(bin.join("rex-gui"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|_| PREVIOUS_INSTALLED)
}

fn recovery_window(message: &'static str, command: Option<String>, previous: Option<Rollback>, quiet: bool) {
    match &command {
        Some(command) => eprintln!("{message} {command}"),
        None => eprintln!("{message}"),
    }
    // SAFETY: This supervisor has not started Rust or GPUI worker threads.
    let (platform, _) = unsafe { gpui_linux::current_platform_with_pane_clipboard(false, None) };
    let platform: Rc<dyn Platform> = if quiet { Rc::new(quiet::RestorePlatform(platform, 1.into())) } else { platform };
    // Start compact, then fit the actual line wrapping, decorations and actions.
    let window_size = size(px(500.), px(254.));
    Application::with_platform(platform).with_assets(crate::icons::AppIcons).run(move |cx| {
        let open = cx.open_window_sync(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, window_size, cx))),
                app_id: Some(crate::DESKTOP_APP_ID.into()),
                icon: crate::icons::window_icon(cx.compositor_name()),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                ..gpui_kit::component::TitleBar::window_options()
            },
            |window, cx| {
                window.set_window_title(TITLE);
                cx.new(|cx| RecoveryWindow::new(message, command, previous, window, cx))
            },
        );
        if open.is_err() {
            cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
            return;
        }
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        if !quiet {
            cx.activate(true);
        }
    });
}

struct RecoveryWindow {
    focus: FocusHandle,
    fitted: Rc<std::cell::Cell<Pixels>>,
    message: &'static str,
    command: Option<String>,
    previous: Previous,
}

enum Previous {
    Unavailable,
    Offered(Rollback),
    Running { _task: Task<()> },
    Finished(&'static str),
}

impl RecoveryWindow {
    fn new(
        message: &'static str,
        command: Option<String>,
        previous: Option<Rollback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| view.read_with(cx, |view, _| view.closable()).unwrap_or(true));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            focus,
            fitted: Default::default(),
            message,
            command,
            previous: previous.map_or(Previous::Unavailable, Previous::Offered),
        }
    }

    /// Closing mid-rollback would quit before the result or the earlier client could show.
    fn closable(&self) -> bool {
        !matches!(self.previous, Previous::Running { .. })
    }

    fn use_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.previous, Previous::Unavailable);
        let Previous::Offered(rollback) = previous else {
            self.previous = previous;
            return;
        };
        let work = cx.background_executor().spawn(async move { rollback() });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |view, window, cx| match result {
                Ok(()) => window.remove_window(),
                Err(line) => {
                    view.previous = Previous::Finished(line);
                    cx.notify();
                }
            });
        });
        self.previous = Previous::Running { _task: task };
        cx.notify();
    }
}

impl Render for RecoveryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::{
            chrome::{client_frame_insets, frame_corner_radii, window_frame},
            settings_window::kit::{ButtonStyle, dialog_button},
        };

        let theme = crate::theme::Theme::kiln();
        let decorations = window.window_decorations();
        let radii = frame_corner_radii(decorations);
        let progress = match &self.previous {
            Previous::Running { .. } => Some("Changing the installed version…"),
            Previous::Finished(line) => Some(*line),
            Previous::Unavailable | Previous::Offered(_) => None,
        };
        let offered = matches!(self.previous, Previous::Offered(_));
        let previous = matches!(self.previous, Previous::Offered(_) | Previous::Running { .. }).then(|| {
            dialog_button(
                "recovery-previous",
                "Use previous version",
                ButtonStyle::Primary,
                offered,
                &theme,
                cx.listener(|view, _, window, cx| view.use_previous(window, cx)),
            )
            .map_element(|d| d.debug_selector(|| "recovery-previous".into()))
        });
        // After the rollback the command has nothing left to roll back.
        let command = self.command.as_ref().filter(|_| {
            matches!(self.previous, Previous::Unavailable | Previous::Offered(_) | Previous::Finished(PREVIOUS_FAILED))
        });
        let copy = command.map(|command| {
            let command = command.clone();
            let style = if previous.is_some() { ButtonStyle::Neutral } else { ButtonStyle::Primary };
            dialog_button(
                "copy-recovery",
                "Copy rollback command",
                style,
                true,
                &theme,
                cx.listener(move |_, _, _, cx| {
                    crate::workspace::write_explicit_clipboard(command.clone(), cx);
                }),
            )
            .map_element(|d| d.debug_selector(|| "copy-recovery".into()))
        });
        let close = |view: &mut Self, _: &ClickEvent, window: &mut Window, _: &mut Context<Self>| {
            if view.closable() {
                window.remove_window();
            }
        };
        let dismiss = (previous.is_none() && copy.is_none()).then(|| {
            dialog_button("recovery-dismiss", "Close", ButtonStyle::Neutral, true, &theme, cx.listener(close))
                .map_element(|d| d.debug_selector(|| "recovery-dismiss".into()))
        });
        let title_bar = crate::about::title_bar(Some(TITLE), "recovery-close", &theme, cx.listener(close), window, cx);
        let insets = client_frame_insets(decorations);
        let fitted = self.fitted.clone();
        let content = div()
            .on_children_prepainted(move |children, window, cx| {
                let Some(body) = children.last() else { return };
                let height = (body.bottom() + insets.bottom).ceil();
                // Only refit on a content change, not after a manual resize.
                if fitted.replace(height) != height && height != window.viewport_size().height {
                    window.defer(cx, move |window, _| window.resize(size(window.viewport_size().width, height)));
                }
            })
            .id("recovery-window")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && event.keystroke.modifiers == Modifiers::default()
                    && view.closable()
                {
                    cx.stop_propagation();
                    window.remove_window();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_br(radii.bottom_right)
            .rounded_bl(radii.bottom_left)
            .bg(crate::theme::color(theme.chrome))
            .text_color(crate::theme::color(theme.text))
            .child(title_bar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(12.))
                    .px(px(20.))
                    .pt(px(8.))
                    .pb(px(20.))
                    .child(self.message)
                    .child(if command.is_some() {
                        div().child(
                            "Your sessions keep running. Try opening Rex Ox again, or return to the earlier version.",
                        )
                    } else if self.message == Failure::NotSeen.line() {
                        div().child(
                            "Your sessions keep running. Check for open Rex Ox windows before starting another copy.",
                        )
                    } else {
                        // Nothing here can go back: the selection is settled, or its earlier version is gone.
                        div()
                            .debug_selector(|| "recovery-no-return".into())
                            .child("Your sessions keep running. Try opening Rex Ox again.")
                    })
                    .children(progress)
                    .child(div().flex().justify_end().gap(px(8.)).children(previous).children(copy).children(dismiss)),
            );
        window_frame(content, &theme, decorations, insets, window)
    }
}

#[cfg(test)]
mod tests;
