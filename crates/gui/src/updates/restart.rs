//! Restart only this client, after its normal quit path has finished.

use std::{
    cell::RefCell,
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{FlockOperation, OFlags, fcntl_setfl, flock},
    io::fcntl_dupfd_cloexec,
    process::{Pid, PidfdFlags, getpid, getppid, pidfd_open},
    stdio,
    time::Timespec,
};
use serde::{Deserialize, Serialize};

use super::{
    apply,
    install::{self, FileId, Identity, Status},
};

pub(crate) const SUPERVISOR: &str = "--internal-update-supervisor";
pub(crate) const CHILD: &str = "--internal-update-child";
const READY: &[u8] = b"rex-update-ui-ready-v1\n";
// The verifier looks for this marker in the authenticated image without running it.
const PROTOCOL: &[u8] = b"\0rex-ox-update-restart-lock-v1\0rex-update-ui-ready-v1\n";
const READY_LIMIT: Duration = Duration::from_secs(15);

#[derive(Clone, Default)]
pub(crate) struct Restart(Rc<RefCell<Option<Gate>>>);

struct Gate {
    socket: UnixStream,
    request: Vec<u8>,
}

struct RestartContext {
    allowed: bool,
    gate: Restart,
}

impl Global for RestartContext {}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request<I> {
    expected: I,
    image: FileId,
    rollback: Option<(String, bool)>,
    /// The selected version is an update the user has not kept yet. A restart
    /// after going back to the earlier version has nothing left to confirm.
    unconfirmed: bool,
}

impl<'a> Request<&'a Identity> {
    fn new(status: &Status, expected: &'a Identity, image: FileId) -> Self {
        Self { expected, image, rollback: rollback_command(status), unconfirmed: status.unconfirmed() }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Target {
    Ready { image: FileId },
    Manual,
}

pub(crate) enum Eligibility {
    Ready(Prepared),
    Manual,
    Changed,
}

pub(crate) struct Prepared(FileId);

pub(crate) fn preflight(status: &Status) -> Eligibility {
    let Some(expected) = status.identity().filter(|_| status.needs_restart()) else { return Eligibility::Changed };
    match install::restart_target(expected) {
        Ok(Target::Ready { image }) => Eligibility::Ready(Prepared(image)),
        Ok(Target::Manual) => Eligibility::Manual,
        Err(_) => Eligibility::Changed,
    }
}

impl Restart {
    pub(crate) fn install(&self, allowed: bool, cx: &mut App) {
        cx.set_global(RestartContext { allowed, gate: self.clone() });
    }

    pub(crate) fn finish(self) {
        if let Some(mut gate) = self.0.take() {
            let _ = gate.socket.write_all(&gate.request);
        }
    }
}

pub(crate) fn blocked(cx: &App) -> Option<&'static str> {
    if !cx.try_global::<RestartContext>().is_some_and(|context| context.allowed) {
        return Some("Close Rex Ox and open it the way you started it to use the installed version.");
    }
    let workspaces = crate::workspace::workspace_windows(cx);
    if workspaces.len() != 1 || cx.windows().len() > 2 {
        return Some("Close your other Rex Ox windows before restarting, or reopen the app yourself later.");
    }
    if workspaces[0].read(cx).is_ok_and(|ws| ws.restart_blocked_by_transfer(cx)) {
        return Some("Wait for transfers to finish before restarting Rex Ox.");
    }
    None
}

pub(crate) fn start(status: &Status, Prepared(image): Prepared, cx: &mut App) -> Result<(), &'static str> {
    if let Some(reason) = blocked(cx) {
        return Err(reason);
    }
    const FAILED: &str = "Couldn't restart Rex Ox. Close and reopen it to use the installed version.";
    let expected = status.identity().filter(|_| status.needs_restart()).ok_or(FAILED)?;
    let restart = cx.global::<RestartContext>().gate.clone();
    if restart.0.borrow().is_some() {
        return Err(FAILED);
    }
    let request = serde_json::to_vec(&Request::new(status, expected, image)).map_err(|_| FAILED)?;
    if request.len() > 16 * 1024 {
        return Err(FAILED);
    }
    // Check again at the point of quit: the helper's reply may have waited
    // in the event queue while a CLI recovery changed the selection.
    let _verified = verified_entry(expected, image).map_err(|_| FAILED)?;
    let startup = crate::activation::Scope::for_launch(true)
        .and_then(|scope| scope.map(|scope| scope.reserve_restart()).transpose())
        .map_err(|_| "Rex Ox is already opening. Wait for it to finish before restarting.")?;
    // Refuse before quitting if this kernel cannot monitor the old process.
    pidfd_open(getpid(), PidfdFlags::empty()).map_err(|_| FAILED)?;
    let (socket, peer) = UnixStream::pair().map_err(|_| FAILED)?;
    socket.set_write_timeout(Some(Duration::from_millis(250))).map_err(|_| FAILED)?;
    Command::new("/proc/self/exe")
        .args([SUPERVISOR, &std::process::id().to_string()])
        .stdin(Stdio::from(OwnedFd::from(peer)))
        .stdout(startup.map_or_else(Stdio::null, Stdio::from))
        .process_group(0)
        .spawn()
        .map_err(|_| FAILED)?;
    restart.0.replace(Some(Gate { socket, request }));
    let workspace = crate::workspace::workspace_windows(cx)[0];
    if workspace.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Quit, window, cx)).is_err() {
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
    let mut bytes = Vec::new();
    io::stdin().take(16 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Ok(());
    }
    anyhow::ensure!(bytes.len() <= 16 * 1024, "restart request too large");
    let Request { expected, image, rollback, unconfirmed } = serde_json::from_slice::<Request<Identity>>(&bytes)?;
    let mut update = None;
    let result = (|| {
        // A live activation listener must not turn this restart into a handoff.
        if let Some(old) = old {
            let mut fds = [PollFd::new(&old, PollFlags::IN)];
            if poll(&mut fds, Some(&Timespec { tv_sec: 10, tv_nsec: 0 }))? == 0 {
                // Nothing is launched beside a client that is still running.
                return Ok(None);
            }
        }
        launch(&expected, image, startup, &mut update).map(Some)
    })();
    let Some(failure) = Failure::of(&result) else { return Ok(()) };
    let message = failure.line(unconfirmed);
    // The command line exists only when the helper offered a rollback.
    let previous = rollback.as_ref().map(|_| -> Rollback { Box::new(move || use_previous(&expected, update)) });
    recovery_window(message, rollback, previous);
    Ok(())
}

enum Restarted {
    Ready,
    OpenedSelection,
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
            Ok(Some(Restarted::Ready | Restarted::OpenedSelection)) => None,
            Ok(None) => Some(Self::StillRunning),
            Ok(Some(Restarted::Unconfirmed)) => Some(Self::NotSeen),
            Err(_) => Some(Self::NotOpened),
        }
    }

    /// `unconfirmed` adds what the failure means for an update the user has
    /// not kept. The restart never confirms one, whatever happened.
    fn line(self, unconfirmed: bool) -> &'static str {
        match (self, unconfirmed) {
            (Self::StillRunning, true) => {
                "Rex Ox took too long to quit, so the installed version didn't open. The update is not confirmed."
            }
            (Self::StillRunning, false) => "Rex Ox took too long to quit, so the installed version didn't open.",
            (Self::NotSeen, true) => "Couldn't tell if the new Rex Ox window opened. The update is not confirmed.",
            // A version the user kept or went back to is not new to them.
            (Self::NotSeen, false) => "Couldn't tell if the Rex Ox window opened.",
            (Self::NotOpened, true) => "Couldn't open the installed version of Rex Ox. The update is not confirmed.",
            (Self::NotOpened, false) => "Couldn't open the installed version of Rex Ox.",
        }
    }
}

fn open_roots(expected: &Identity) -> anyhow::Result<Vec<File>> {
    let mut roots = expected.root_ids();
    roots.sort_by_key(|root| root.0);
    roots
        .into_iter()
        .map(|(path, id)| -> anyhow::Result<File> {
            let root = File::from(rustix::fs::open(
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )?);
            anyhow::ensure!(FileId::of(&root.metadata()?) == id, "install root changed");
            Ok(root)
        })
        .collect()
}

fn lock_roots(roots: &[File]) -> rustix::io::Result<()> {
    roots.iter().try_for_each(|root| flock(root, FlockOperation::NonBlockingLockShared))
}

fn open_image(entry: &Path, image: FileId) -> anyhow::Result<File> {
    let file = File::open(entry)?;
    anyhow::ensure!(FileId::of(&file.metadata()?) == image, "installed image changed");
    Ok(file)
}

fn verified_entry(expected: &Identity, image: FileId) -> anyhow::Result<(File, Vec<File>)> {
    let roots = open_roots(expected)?;
    lock_roots(&roots)?;
    let bin = Path::new(&expected.bin);
    anyhow::ensure!(expected.matches_selector(&bin.join(".rex-ox-releases-v1/current")), "selection changed");
    Ok((open_image(&bin.join("rex-gui"), image)?, roots))
}

fn launch(
    expected: &Identity,
    image: FileId,
    startup: Option<OwnedFd>,
    update: &mut Option<Child>,
) -> anyhow::Result<Restarted> {
    let target = install::restart_target(expected);
    let roots = open_roots(expected)?;
    let locked = lock_roots(&roots);
    let bin = Path::new(&expected.bin);
    let entry = bin.join("rex-gui");
    let selector = bin.join(".rex-ox-releases-v1/current");
    if !expected.matches_selector(&selector) {
        fs::read_link(&selector)?;
        // Another installer switched the selection after we committed to quitting.
        // Let the public launcher follow the atomic selector like a normal launch,
        // even if the writer still holds its lock. The selected GUI may predate
        // the restart protocol. Keep the startup lock until exec, not in the child.
        Command::new(entry).stdin(Stdio::null()).stdout(Stdio::null()).spawn()?;
        drop(startup);
        return Ok(Restarted::OpenedSelection);
    }
    locked?;
    anyhow::ensure!(
        matches!(target?, Target::Ready { image: verified } if verified == image),
        "restart target changed"
    );
    let file = open_image(&entry, image)?;
    // Execute exactly the ELF we opened through the public path, even if the
    // selection changes after exec. The visible invocation keeps that path.
    let child = update.insert(
        Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .arg0(entry)
            .arg(CHILD)
            .stdin(startup.map_or_else(Stdio::null, Stdio::from))
            .stdout(Stdio::piped())
            .spawn()?,
    );
    drop(roots);
    await_ready(child, image, READY_LIMIT)
}

fn await_ready(child: &mut Child, image: FileId, limit: Duration) -> anyhow::Result<Restarted> {
    let mut pipe = child.stdout.take().expect("piped readiness");
    fcntl_setfl(&pipe, OFlags::NONBLOCK)?;
    let deadline = Instant::now() + limit;
    let mut reply = [0; READY.len()];
    let mut used = 0;
    while Instant::now() < deadline {
        match pipe.read(&mut reply[used..]) {
            Ok(0) => anyhow::bail!("child closed without opening a window"),
            Ok(n) => used += n,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
            Err(error) => return Err(error.into()),
        }
        if used == READY.len() {
            let exe = fs::metadata(format!("/proc/{}/exe", child.id()))?;
            anyhow::ensure!(reply == READY && FileId::of(&exe) == image, "unexpected readiness reply");
            return Ok(Restarted::Ready);
        }
        anyhow::ensure!(child.try_wait()?.is_none(), "child exited before opening a window");
        std::thread::sleep(Duration::from_millis(25));
    }
    // A slow client may still open. Never stop it or select another version.
    Ok(Restarted::Unconfirmed)
}

pub(crate) fn ready(window: &mut Window) {
    window.on_next_frame(|window, _| {
        window.on_next_frame(|_, _| {
            let mut stdout = io::stdout().lock();
            let protocol = std::hint::black_box(PROTOCOL);
            let _ = stdout.write_all(&protocol[protocol.len() - READY.len()..]).and_then(|_| stdout.flush());
        });
        window.refresh();
    });
}

/// The rollback command for the recovery window, and whether it names
/// `install-release.sh` rather than the store's own recovery script.
fn rollback_command(status: &Status) -> Option<(String, bool)> {
    let command = status.commands().find(|line| line.ends_with(" --rollback"))?;
    Some((command, status.commands_need_installer()))
}

/// Where to run a rollback command that names `install-release.sh`.
const INSTALLER_FOLDER: &str = "The copied command runs install-release.sh. \
     Run it in the folder that holds install-release.sh for the version you updated to. \
     If you don't have that file, download it for that version first.";

/// Selects the earlier release again and opens its client. `Err` is the
/// line the recovery window shows instead.
type Rollback = Box<dyn FnOnce() -> Result<(), &'static str> + Send>;

const PREVIOUS_UNCHECKED: &str = "Couldn't check this copy of Rex Ox. Nothing was switched.";
const PREVIOUS_CHANGED: &str = "The installed version changed after the restart. Nothing was switched.";
const PREVIOUS_FAILED: &str = "Couldn't switch to the earlier version. Nothing was switched.";
const PREVIOUS_UNKNOWN: &str =
    "Couldn't confirm whether the earlier version is installed. Open Rex Ox from your launcher to check.";
const PREVIOUS_INSTALLED: &str = "The earlier version is installed. Open Rex Ox from your launcher.";
const PREVIOUS_UPDATE_OPEN: &str =
    "The earlier version is installed. Quit the newer Rex Ox, then open Rex Ox from your launcher.";

fn use_previous(expected: &Identity, mut update: Option<Child>) -> Result<(), &'static str> {
    let status = install::inspect().ok_or(PREVIOUS_UNCHECKED)?;
    // Roll back only the selection that failed to open, and only while the helper offers it.
    if status.identity() != Some(expected) || !status.can_roll_back() {
        return Err(PREVIOUS_CHANGED);
    }
    let mut reply = None;
    // select returns only after the helper exits, so its writer locks are
    // gone before the selected image is verified below.
    apply::select(Arc::new(status), apply::Select::Previous, |result| {
        let mut published = None;
        let acknowledged = result.publish(|result| published = Some(result));
        reply = published.filter(|_| acknowledged);
    });
    let selected = match reply {
        Some(apply::Result { status: Some(status), .. }) => status,
        Some(result) if result.changed => return Err(PREVIOUS_CHANGED),
        Some(result) if !result.refresh_required => return Err(PREVIOUS_FAILED),
        _ => return Err(PREVIOUS_UNKNOWN),
    };
    // Roll back even while the newer client may still be starting: it keeps
    // running its own release, and only the launch below would be taken over.
    open_previous(selected.identity().ok_or(PREVIOUS_INSTALLED)?, update.as_mut())
}

/// Whether the window's line reports a rollback that already happened.
fn rolled_back(line: &str) -> bool {
    matches!(line, PREVIOUS_INSTALLED | PREVIOUS_UPDATE_OPEN)
}

fn open_previous(selected: &Identity, update: Option<&mut Child>) -> Result<(), &'static str> {
    // A newer client that is still starting would take this launch over.
    if update.is_some_and(|child| matches!(child.try_wait(), Ok(None))) {
        return Err(PREVIOUS_UPDATE_OPEN);
    }
    open_selected(selected).map_err(|_| PREVIOUS_INSTALLED)
}

/// Open the selected release as a normal launch, after the helper has
/// verified its image as it does before a restart.
fn open_selected(selected: &Identity) -> anyhow::Result<()> {
    let Target::Ready { image } = install::restart_target(selected)? else {
        anyhow::bail!("the selected release cannot be verified for a restart");
    };
    anyhow::ensure!(image == selected.running, "the selected release is not this client");
    let (file, roots) = verified_entry(selected, image)?;
    Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .arg0(Path::new(&selected.bin).join("rex-gui"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    drop(roots);
    Ok(())
}

fn recovery_window(message: &'static str, command: Option<(String, bool)>, previous: Option<Rollback>) {
    match &command {
        Some((command, true)) => eprintln!("{message} {command}\n{INSTALLER_FOLDER}"),
        Some((command, false)) => eprintln!("{message} {command}"),
        None => eprintln!("{message} Open Rex Ox from your launcher."),
    }
    // SAFETY: This supervisor has not started Rust or GPUI worker threads.
    let (platform, _) = unsafe { gpui_linux::current_platform_with_pane_clipboard(false, None) };
    // The height leaves room for a two-line result line, which appears after a click.
    let height = if command.as_ref().is_some_and(|(_, installer)| *installer) { 390. } else { 270. };
    Application::with_platform(platform).run(move |cx| {
        let open = cx.open_window_sync(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(460.), px(height)), cx))),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Rex Ox update");
                cx.new(|cx| RecoveryWindow::new(message, command, previous, window, cx))
            },
        );
        if open.is_err() {
            cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
            return;
        }
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

struct RecoveryWindow {
    message: &'static str,
    command: Option<(String, bool)>,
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
        command: Option<(String, bool)>,
        previous: Option<Rollback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Closing mid-rollback would quit before the result or the earlier client could show.
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            view.read_with(cx, |view, _| !matches!(view.previous, Previous::Running { .. })).unwrap_or(true)
        });
        Self { message, command, previous: previous.map_or(Previous::Unavailable, Previous::Offered) }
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::settings_window::kit::{ButtonStyle, dialog_button};

        let theme = crate::theme::Theme::kiln();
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
        let command =
            self.command.as_ref().filter(|_| !matches!(self.previous, Previous::Finished(line) if rolled_back(line)));
        let copy = command.map(|(command, _)| {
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
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(20.))
            .bg(crate::theme::color(theme.chrome))
            .text_color(crate::theme::color(theme.text))
            .child(self.message)
            .child(if self.command.is_some() {
                div().child("Your sessions keep running. Try opening Rex Ox again, or return to the earlier version.")
            } else {
                // Nothing here can go back: the selection is settled, or its earlier version is gone.
                div()
                    .debug_selector(|| "recovery-no-return".into())
                    .child("Your sessions keep running. Try opening Rex Ox again.")
            })
            .children(progress)
            .child(div().flex().gap(px(8.)).children(previous).children(copy))
            .children(command.filter(|(_, installer)| *installer).map(|_| INSTALLER_FOLDER))
    }
}

#[cfg(test)]
mod tests;
