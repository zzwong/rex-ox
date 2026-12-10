use std::{
    fs::{File, OpenOptions},
    future::poll_fn,
    io::{self, IoSlice, IsTerminal, Read, Write, stdin, stdout},
    mem::MaybeUninit,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    sync::{Arc, Mutex},
    task::Poll,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use tokio::signal::unix::{Signal, SignalKind, signal};

use crate::input::StartupInput;

use super::{answered, color_query, kitty_keyboard, parse_theme};

const SYNC_QUERY: &str = "\x1b[?2026$p";
/// How long to wait for the host terminal to answer. Over SSH the replies
/// take a round trip.
const QUERY_TIMEOUT: Duration = Duration::from_secs(1);
// A multiplexer can answer device attributes itself and relay colors later.
const COLOR_REPLY_GRACE: Duration = Duration::from_millis(100);
const MAX_STARTUP_BYTES: usize = 64 * 1024;

// Each completed write has its own inverse, including each mouse protocol.
const MODES: &[(&[u8], &[u8])] = &[
    (b"\x1b[?1049h", b"\x1b[0m\x1b[?1049l\x1b[0 q\x1b[?25h"),
    (b"\x1b[?2004h", b"\x1b[?2004l"),
    (b"\x1b[?1000h", b"\x1b[?1000l"),
    (b"\x1b[?1002h", b"\x1b[?1002l"),
    (b"\x1b[?1003h", b"\x1b[?1003l"),
    (b"\x1b[?1015h", b"\x1b[?1015l"),
    (b"\x1b[?1006h", b"\x1b[?1006l"),
    // Focus and color scheme reports tell us when to ask for colors again.
    (b"\x1b[?1004h", b"\x1b[?1004l"),
    (b"\x1b[?2031h", b"\x1b[?2031l"),
    // Disambiguation, event types, alternate keys, all keys as escapes, and associated text.
    (b"\x1b[>31u", b"\x1b[<u"),
];

const RESTORE_TIMEOUT: Duration = Duration::from_millis(250);

pub struct HostTerminal {
    state: Arc<Mutex<Terminal>>,
}

pub struct HostCapabilities {
    pub theme: Option<Value>,
    pub background_pending_until: Option<Instant>,
    pub synchronized: bool,
    pub key_events: bool,
    pub rich_output: bool,
    pub typeahead: StartupInput,
}

impl HostTerminal {
    pub fn new() -> Result<Self> {
        ensure!(stdin().is_terminal(), "stdin is not a terminal");
        ensure!(stdout().is_terminal(), "stdout is not a terminal");
        // Separate file descriptions keep I/O nonblocking without affecting
        // the shell's inherited descriptors or taking the stdout lock.
        let flags = libc::O_NONBLOCK | libc::O_NOCTTY;
        let input = OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open("/proc/self/fd/0")
            .context("opening the host terminal for input")?;
        let output = OpenOptions::new()
            .write(true)
            .custom_flags(flags)
            .open("/proc/self/fd/1")
            .context("opening the host terminal for restoration")?;
        let rich_output = std::env::var("TERM").is_ok_and(|term| term == "xterm-ghostty")
            && std::env::var_os("TMUX").is_none()
            && std::env::var_os("STY").is_none();
        let terminal = Arc::new(Mutex::new(Terminal {
            input,
            output,
            original: None,
            installed: 0,
            synchronized: false,
            rich_output,
        }));
        let weak = Arc::downgrade(&terminal);
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Some(terminal) = weak.upgrade()
                && let Ok(mut terminal) = terminal.try_lock()
            {
                let _ = terminal.restore(Duration::ZERO);
            }
            previous(info);
        }));
        Ok(Self { state: terminal })
    }

    pub fn input(&self) -> io::Result<File> {
        self.state.lock().unwrap().input.try_clone()
    }

    pub fn activate(&self) -> Result<HostCapabilities> {
        let mut terminal = self.state.lock().unwrap();
        ensure!(terminal.foreground()?, "the host terminal is in the background");
        terminal.raw().context("setting the host terminal to raw mode")?;
        let (replies, typeahead, background_pending_until) = terminal.query().context("querying the host terminal")?;
        let key_events = kitty_keyboard(&replies);
        terminal.install(key_events, |mut out, bytes| out.write_all(bytes)).context("setting host terminal modes")?;
        terminal.synchronized = supports_synchronized_output(&replies);
        Ok(HostCapabilities {
            theme: parse_theme(&replies),
            background_pending_until,
            synchronized: terminal.synchronized,
            key_events,
            rich_output: terminal.rich_output,
            typeahead,
        })
    }

    pub async fn suspend(&self, continued: &mut Signal) -> Result<HostCapabilities> {
        self.restore()?;
        // SIGSTOP works for orphaned process groups as well as interactive shells.
        // A shell can continue us in the background without giving us its TTY.
        loop {
            // SAFETY: raise sends SIGSTOP only to this process.
            if unsafe { libc::raise(libc::SIGSTOP) } != 0 {
                return Err(io::Error::last_os_error().into());
            }
            continued.recv().await;
            if self.state.lock().unwrap().foreground()? {
                return self.activate();
            }
        }
    }

    pub fn restore(&self) -> Result<()> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restore(RESTORE_TIMEOUT)
            .context("restoring the host terminal")
    }
}

impl Drop for HostTerminal {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

struct Terminal {
    input: File,
    output: File,
    original: Option<libc::termios>,
    installed: usize,
    synchronized: bool,
    rich_output: bool,
}

impl Terminal {
    fn foreground(&self) -> io::Result<bool> {
        // SAFETY: the input descriptor stays open while this guard is alive.
        let group = unsafe { libc::tcgetpgrp(self.input.as_raw_fd()) };
        if group < 0 {
            let error = io::Error::last_os_error();
            // A PTY can be usable without being our controlling terminal.
            return if error.raw_os_error() == Some(libc::ENOTTY) { Ok(true) } else { Err(error) };
        }
        // SAFETY: getpgrp has no preconditions.
        Ok(group == unsafe { libc::getpgrp() })
    }

    fn raw(&mut self) -> io::Result<()> {
        let original = attributes(&self.input)?;
        let mut raw = original;
        // SAFETY: raw is an initialized termios and uniquely borrowed.
        unsafe { libc::cfmakeraw(&mut raw) };
        set_attributes(&self.input, &raw)?;
        self.original = Some(original);
        Ok(())
    }

    fn install(&mut self, enhanced: bool, mut write: impl FnMut(&File, &[u8]) -> io::Result<()>) -> io::Result<()> {
        for &(enable, _) in &MODES[..MODES.len() - usize::from(!enhanced)] {
            write(&self.output, enable)?;
            self.installed += 1;
        }
        Ok(())
    }

    fn restore(&mut self, timeout: Duration) -> io::Result<()> {
        let Some(original) = self.original.take() else { return Ok(()) };
        let installed = std::mem::take(&mut self.installed);
        let mut resets = [IoSlice::new(b""); MODES.len() + 3];
        // Cancel an escape cut short by a failed write.
        resets[0] = IoSlice::new(b"\x18");
        let mut prefix = 1;
        if std::mem::take(&mut self.synchronized) {
            resets[prefix] = IoSlice::new(crate::frame::SYNC_END);
            prefix += 1;
        }
        if self.rich_output {
            resets[prefix] = IoSlice::new(crate::frame::OSC8_CLOSE);
            prefix += 1;
        }
        for (out, &(_, disable)) in resets[prefix..].iter_mut().zip(MODES[..installed].iter().rev()) {
            *out = IoSlice::new(disable);
        }

        let output = self.write_resets(&mut resets[..prefix + installed], timeout);
        set_attributes(&self.input, &original)?;
        output
    }

    fn write_resets(&self, mut resets: &mut [IoSlice<'_>], timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            match (&self.output).write_vectored(resets) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    IoSlice::advance_slices(&mut resets, n);
                    if resets.is_empty() {
                        return Ok(());
                    }
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => {}
                Err(e) => return Err(e),
            }
            // A panic gets one nonblocking write, even if the output queue is full.
            if !ready(&self.output, libc::POLLOUT, deadline)? {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
    }

    fn query(&self) -> io::Result<(Vec<u8>, StartupInput, Option<Instant>)> {
        self.query_within(QUERY_TIMEOUT, COLOR_REPLY_GRACE)
    }

    /// `timeout` bounds the whole query. `grace` is how long a color reply
    /// may trail the device attributes.
    fn query_within(&self, timeout: Duration, grace: Duration) -> io::Result<(Vec<u8>, StartupInput, Option<Instant>)> {
        let query = format!("\x1b[?u{SYNC_QUERY}{}", color_query());
        (&self.output).write_all(query.as_bytes())?;

        // The input reader is stopped. Keep anything but complete query replies
        // for that reader, including a key or paste split across the handoff.
        let query_deadline = Instant::now() + timeout;
        let mut deadline = query_deadline;
        let mut attributes = false;
        let mut background = false;
        let mut replies = Vec::new();
        let mut input = StartupInput::new(deadline);
        let mut remaining = MAX_STARTUP_BYTES;
        loop {
            let mut buf = [0; 1024];
            let limit = buf.len().min(remaining);
            if limit == 0 || !ready(&self.input, libc::POLLIN, deadline)? {
                break;
            }
            let n = match (&self.input).read(&mut buf[..limit]) {
                Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => continue,
                result => result?,
            };
            if n == 0 {
                break;
            }
            remaining -= n;
            let at = Instant::now();
            input.push(&buf[..n], at, |frame| {
                let is_da = frame.starts_with(b"\x1b[?") && answered(frame);
                if is_da && !attributes {
                    attributes = true;
                    deadline = deadline.min(at + grace);
                }
                let reply = is_da || startup_reply(frame);
                if reply {
                    background |= frame.starts_with(b"\x1b]11;");
                    replies.extend_from_slice(frame);
                }
                reply
            });
            if attributes && background {
                break;
            }
        }
        Ok((replies, input, (!background).then_some(query_deadline)))
    }
}

fn startup_reply(frame: &[u8]) -> bool {
    match frame {
        [0x1b, b'[', b'?', ..] => {
            kitty_keyboard(frame)
                || matches!(frame, [0x1b, b'[', b'?', b'2', b'0', b'2', b'6', b';', b'0'..=b'4', b'$', b'y'])
        }
        [0x1b, b']', ..] => parse_theme(frame).is_some(),
        _ => false,
    }
}

fn supports_synchronized_output(replies: &[u8]) -> bool {
    // Only take ownership of an explicitly supported, currently reset mode.
    let reset = b"\x1b[?2026;2$y";
    replies.windows(reset.len()).any(|reply| reply == reset)
}

fn ready(file: &File, events: libc::c_short, deadline: Instant) -> io::Result<bool> {
    let mut poll = libc::pollfd { fd: file.as_raw_fd(), events, revents: 0 };
    loop {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as libc::c_int;
        if left == 0 {
            return Ok(false);
        }
        // SAFETY: poll describes one live descriptor.
        match unsafe { libc::poll(&mut poll, 1, left) } {
            n if n >= 0 => return Ok(n != 0),
            _ => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
}

fn attributes(file: &File) -> io::Result<libc::termios> {
    let mut mode = MaybeUninit::uninit();
    // SAFETY: tcgetattr initializes mode on success.
    if unsafe { libc::tcgetattr(file.as_raw_fd(), mode.as_mut_ptr()) } == 0 {
        Ok(unsafe { mode.assume_init() })
    } else {
        Err(io::Error::last_os_error())
    }
}

fn set_attributes(file: &File, attributes: &libc::termios) -> io::Result<()> {
    // SAFETY: the descriptor is live and attributes is initialized.
    if unsafe { libc::tcsetattr(file.as_raw_fd(), libc::TCSANOW, attributes) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub struct Termination(Vec<(libc::c_int, Signal)>);

impl Termination {
    pub fn listen() -> io::Result<Self> {
        [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM]
            .into_iter()
            .map(|number| Ok((number, signal(SignalKind::from_raw(number))?)))
            .collect::<io::Result<_>>()
            .map(Self)
    }

    pub async fn recv(&mut self) -> libc::c_int {
        poll_fn(|cx| {
            for (number, listener) in &mut self.0 {
                if listener.poll_recv(cx).is_ready() {
                    return Poll::Ready(*number);
                }
            }
            Poll::Pending
        })
        .await
    }

    pub fn exit(number: libc::c_int) -> ! {
        // SAFETY: the signal came from listen. Restore its default disposition
        // so the parent sees a signal exit after the terminal has been restored.
        unsafe {
            libc::signal(number, libc::SIG_DFL);
            libc::raise(number);
        }
        std::process::exit(128 + number);
    }
}

#[cfg(test)]
mod tests {
    use std::{os::fd::FromRawFd, ptr};

    use super::*;

    fn pty() -> (File, File) {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty writes the two owned descriptors. Its optional arguments are null.
        unsafe {
            assert_eq!(libc::openpty(&mut master, &mut slave, ptr::null_mut(), ptr::null(), ptr::null()), 0);
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        }
    }

    fn termios(
        file: &File,
    ) -> (libc::tcflag_t, libc::tcflag_t, libc::tcflag_t, libc::tcflag_t, [libc::cc_t; libc::NCCS]) {
        let mode = attributes(file).unwrap();
        (mode.c_iflag, mode.c_oflag, mode.c_cflag, mode.c_lflag, mode.c_cc)
    }

    #[test]
    fn failed_mode_write_unwinds_only_completed_modes_on_the_pty() {
        let (mut master, slave) = pty();
        let before = termios(&master);
        let output = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(format!("/proc/self/fd/{}", slave.as_raw_fd()))
            .unwrap();
        let guard = HostTerminal {
            state: Arc::new(Mutex::new(Terminal {
                input: slave,
                output,
                original: None,
                installed: 0,
                synchronized: false,
                rich_output: false,
            })),
        };
        let error = {
            let mut terminal = guard.state.lock().unwrap();
            terminal.raw().unwrap();
            assert_ne!(before, termios(&master));
            terminal.install(true, |mut out, bytes| {
                if bytes == b"\x1b[?1002h" {
                    out.write_all(b"\x1b[?100")?;
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                out.write_all(bytes)
            })
        };
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        drop(guard);
        assert_eq!(before, termios(&master));

        let mut wire = Vec::new();
        // The slave is closed, so on Linux reading the drained master ends with EIO.
        assert_eq!(master.read_to_end(&mut wire).unwrap_err().raw_os_error(), Some(libc::EIO));
        assert_eq!(
            wire,
            b"\x1b[?1049h\x1b[?2004h\x1b[?1000h\x1b[?100\x18\x1b[?1000l\x1b[?2004l\x1b[0m\x1b[?1049l\x1b[0 q\x1b[?25h"
        );
    }

    fn pipe() -> (File, File) {
        let mut fds = [-1; 2];
        // SAFETY: pipe2 writes two owned descriptors into fds.
        unsafe {
            assert_eq!(libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC), 0);
            (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1]))
        }
    }

    fn unread(file: &File) -> libc::c_int {
        let mut count = 0;
        // SAFETY: FIONREAD writes one c_int for a live descriptor.
        assert_eq!(unsafe { libc::ioctl(file.as_raw_fd(), libc::FIONREAD, &mut count) }, 0);
        count
    }

    #[test]
    fn startup_keeps_a_background_reply_after_device_attributes() {
        // Pipes, unlike a pty, show written bytes to FIONREAD at once, so the
        // host can tell when the query has read the device attributes.
        let (input, mut to_input) = pipe();
        let (mut from_output, output) = pipe();
        let pending = input.try_clone().unwrap();
        let terminal =
            Terminal { input, output, original: None, installed: 0, synchronized: false, rich_output: false };
        let paste = b"\x1b[200~\x1b[?0u\x1b]11;rgb:f/f/f\x07\x1b[201~";
        let invalid = b"\x1b]11;not-a-color\x07";
        let host = std::thread::spawn(move || {
            let mut query = vec![0; format!("\x1b[?u{SYNC_QUERY}{}", color_query()).len()];
            from_output.read_exact(&mut query).unwrap();
            assert!(query.ends_with(b"\x1b[c"));
            to_input.write_all(paste).unwrap();
            to_input.write_all(b"\x1b[?1;2c").unwrap();
            to_input.write_all(invalid).unwrap();
            // Send the background only once the query has read everything
            // before it, so it arrives inside the grace window.
            while unread(&pending) > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            to_input.write_all(b"\x1b]11;rgb:2525/2929/3232\x1b\\").unwrap();
            to_input
        });
        // Bounds far past any scheduling delay, so only the early return on
        // the background reply can end the query in time.
        let grace = Duration::from_secs(60);
        let start = Instant::now();
        let (replies, typeahead, background_pending_until) = terminal.query_within(2 * grace, grace).unwrap();
        let wait = start.elapsed();
        assert!(background_pending_until.is_none());
        assert!(wait < grace, "waited {wait:?}, the whole grace window, for the late background");
        use crate::input::{Input, InputTarget};
        use crossterm::event::Event;

        let (_, events) = typeahead.into_reader(0, InputTarget::default());
        assert_eq!(
            events.into_iter().map(|event| event.input).collect::<Vec<_>>(),
            [Input::Event(Event::Paste("\x1b[?0u\x1b]11;rgb:f/f/f\x07".into())), Input::Osc("11;not-a-color".into())]
        );
        let _input = host.join().unwrap();
        assert!(!kitty_keyboard(&replies));
        assert_eq!(parse_theme(&replies).unwrap()["background"], "252932");
    }

    #[test]
    fn sync_requires_an_exact_reply_reporting_a_resettable_inactive_mode() {
        assert!(supports_synchronized_output(b"\x1b[?2026;2$y\x1b[?62;22c"));
        for reply in [
            b"\x1b[?62;22c".as_slice(),
            b"\x1b[?2026;0$y",
            b"\x1b[?2026;1$y",
            b"\x1b[?2026;3$y",
            b"\x1b[?2026;4$y",
            b"\x1b[?2026;20$y",
            b"\x1b[?2026;2$",
        ] {
            assert!(!supports_synchronized_output(reply));
        }
    }
}
