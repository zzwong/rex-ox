// Modified by the rex-ox project; see patches/README.md.

use std::rc::Weak;

#[cfg(feature = "wayland")]
use std::{
    cell::Cell,
    io::{ErrorKind, Read as _},
    os::fd::AsRawFd as _,
    rc::Rc,
    time::{Duration, Instant},
};

#[cfg(feature = "wayland")]
use filedescriptor::FileDescriptor;
use gpui::ImageFormat;

use super::LinuxPlatform;

/// A pane-specific reader for the platform's current clipboard (not PRIMARY).
#[derive(Clone)]
pub struct PaneClipboardReader(pub(super) Weak<LinuxPlatform>);

impl PaneClipboardReader {
    /// Binds the current offer, excluding images when `allow_image` is false.
    /// `limit` bounds both the received bytes and the normalized result.
    pub fn begin(&self, limit: usize, allow_image: bool) -> PaneClipboardOffer {
        self.0.upgrade().map_or(PaneClipboardOffer::Empty, |platform| platform.begin_pane_clipboard(limit, allow_image))
    }
}

/// The selected pane paste representation. A failed transfer has no fallback.
pub enum PaneClipboardOffer {
    Empty,
    Pending(PaneClipboardPending),
    UnsupportedImage,
    /// Text returned as UTF-8 by the read worker.
    Text(PaneClipboardSource),
    Image(ImageFormat, PaneClipboardSource),
    Error(PaneClipboardError),
}

/// Negotiation returns to the display thread before transferring the chosen data.
/// This lets the caller reserve ordered input for text without ordering image uploads.
pub struct PaneClipboardPending {
    probe: PaneClipboardProbe,
    resolve: PaneClipboardResolve,
}

pub type PaneClipboardProbe = Box<dyn FnOnce() -> Result<PaneClipboardCandidate, PaneClipboardError> + Send>;
pub type PaneClipboardResolve = Box<dyn FnOnce(PaneClipboardCandidate) -> PaneClipboardOffer>;

pub struct PaneClipboardCandidate(#[cfg(feature = "x11")] pub(super) super::x11::pane_clipboard::Choice);

impl PaneClipboardPending {
    #[cfg(feature = "x11")]
    pub(super) fn new(probe: PaneClipboardProbe, resolve: PaneClipboardResolve) -> Self {
        Self { probe, resolve }
    }

    pub fn split(self) -> (PaneClipboardProbe, PaneClipboardResolve) {
        (self.probe, self.resolve)
    }
}

/// Clipboard failures, without any clipboard content in the error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneClipboardError {
    TooLarge,
    Changed,
    Read,
}

/// A selected representation. Dropping it without starting it requests no bytes.
pub struct PaneClipboardSource {
    start: Box<dyn FnOnce() -> Result<PaneClipboardRead, PaneClipboardError>>,
    validation: PaneClipboardValidation,
}

impl PaneClipboardSource {
    /// Starts the selected transfer on the display thread. Validate again before using the result.
    pub fn start(self) -> Result<(PaneClipboardRead, PaneClipboardValidation), PaneClipboardError> {
        self.validation.validate()?;
        Ok(((self.start)()?, self.validation))
    }

    #[cfg(feature = "wayland")]
    pub(super) fn new(
        generation: &Rc<Cell<u64>>,
        start: impl FnOnce() -> Result<PaneClipboardRead, PaneClipboardError> + 'static,
    ) -> Self {
        Self {
            start: Box::new(start),
            validation: PaneClipboardValidation(Validation::Wayland {
                generation: Rc::downgrade(generation),
                expected: generation.get(),
            }),
        }
    }

    #[cfg(feature = "x11")]
    pub(super) fn x11(
        validate: impl Fn() -> Result<(), PaneClipboardError> + 'static,
        start: impl FnOnce() -> Result<PaneClipboardRead, PaneClipboardError> + 'static,
    ) -> Self {
        Self { start: Box::new(start), validation: PaneClipboardValidation(Validation::X11(Box::new(validate))) }
    }
}

/// The `Send` half of a pane clipboard transfer. Run it on a background worker.
pub struct PaneClipboardRead(Box<dyn FnOnce() -> Result<Vec<u8>, PaneClipboardError> + Send>);

impl PaneClipboardRead {
    #[cfg(feature = "wayland")]
    pub(super) fn owned(bytes: Vec<u8>, text: bool) -> Self {
        Self(Box::new(move || normalize_wayland_text(bytes, text)))
    }

    #[cfg(feature = "wayland")]
    pub(super) fn pipe(fd: FileDescriptor, limit: usize, deadline: Instant, text: bool) -> Self {
        Self(Box::new(move || normalize_wayland_text(read_pipe(fd, limit, deadline)?, text)))
    }

    #[cfg(feature = "x11")]
    pub(super) fn worker(read: impl FnOnce() -> Result<Vec<u8>, PaneClipboardError> + Send + 'static) -> Self {
        Self(Box::new(read))
    }

    /// Drains the selected representation. Use the validation token before delivering the bytes.
    pub fn read(self) -> Result<Vec<u8>, PaneClipboardError> {
        (self.0)()
    }
}

#[cfg(feature = "wayland")]
fn normalize_wayland_text(bytes: Vec<u8>, text: bool) -> Result<Vec<u8>, PaneClipboardError> {
    if !text {
        return Ok(bytes);
    }
    let text = String::from_utf8(bytes).map_err(|_| PaneClipboardError::Read)?;
    Ok(if text.contains("\r\n") { text.replace("\r\n", "\n").into_bytes() } else { text.into_bytes() })
}

/// The foreground half of a pane clipboard transfer.
pub struct PaneClipboardValidation(Validation);

enum Validation {
    #[cfg(feature = "wayland")]
    Wayland { generation: Weak<Cell<u64>>, expected: u64 },
    #[cfg(feature = "x11")]
    X11(Box<dyn Fn() -> Result<(), PaneClipboardError>>),
}

impl PaneClipboardValidation {
    /// Rejects the result when the selection is no longer current.
    pub fn validate(&self) -> Result<(), PaneClipboardError> {
        match &self.0 {
            #[cfg(feature = "wayland")]
            Validation::Wayland { generation, expected } => match generation.upgrade() {
                Some(generation) if generation.get() == *expected => Ok(()),
                _ => Err(PaneClipboardError::Changed),
            },
            #[cfg(feature = "x11")]
            Validation::X11(validate) => validate(),
            #[cfg(not(any(feature = "wayland", feature = "x11")))]
            _ => unreachable!(),
        }
    }
}

#[cfg(feature = "wayland")]
fn read_pipe(mut fd: FileDescriptor, limit: usize, deadline: Instant) -> Result<Vec<u8>, PaneClipboardError> {
    read_bounded(limit, |chunk| {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        let mut poll_fds = [filedescriptor::pollfd { fd: fd.as_raw_fd(), events: filedescriptor::POLLIN, revents: 0 }];
        // HUP also makes the pipe readable: there may be bytes left before EOF.
        match filedescriptor::poll(&mut poll_fds, Some(remaining.max(Duration::from_millis(1)))) {
            Ok(0) => return Err(ErrorKind::WouldBlock.into()),
            Ok(_) => {}
            Err(filedescriptor::Error::Poll(err)) if err.kind() == ErrorKind::Interrupted => return Err(err),
            Err(_) => return Err(ErrorKind::Other.into()),
        }
        if Instant::now() >= deadline {
            return Err(ErrorKind::TimedOut.into());
        }
        fd.read(chunk)
    })
}

#[cfg(feature = "wayland")]
fn read_bounded(
    limit: usize,
    mut read: impl FnMut(&mut [u8]) -> std::io::Result<usize>,
) -> Result<Vec<u8>, PaneClipboardError> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        // At the limit, read one more byte to distinguish exact length plus EOF from overflow.
        let budget = limit - bytes.len();
        let n = chunk.len().min(budget.saturating_add(1));
        match read(&mut chunk[..n]) {
            Ok(0) => return Ok(bytes),
            Ok(len) if len > budget => return Err(PaneClipboardError::TooLarge),
            Ok(len) => bytes.extend_from_slice(&chunk[..len]),
            Err(err) if matches!(err.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {}
            Err(_) => return Err(PaneClipboardError::Read),
        }
    }
}

#[cfg(all(test, feature = "wayland"))]
#[path = "pane_clipboard_properties.rs"]
mod properties;

#[cfg(all(test, feature = "wayland"))]
mod tests {
    use super::*;
    use filedescriptor::Pipe;
    use std::{io::Write as _, thread};

    fn read_with_writer(
        limit: usize,
        write: impl FnOnce(FileDescriptor) + Send + 'static,
    ) -> Result<Vec<u8>, PaneClipboardError> {
        let mut pipe = Pipe::new().unwrap();
        pipe.read.set_non_blocking(true).unwrap();
        let writer = thread::spawn(move || write(pipe.write));
        let bytes = read_pipe(pipe.read, limit, Instant::now() + Duration::from_secs(5));
        writer.join().unwrap();
        bytes
    }

    #[test]
    fn pane_pipe_joins_short_reads() {
        let bytes = read_with_writer(8, |mut fd| {
            fd.write_all(b"abc").unwrap();
            thread::sleep(Duration::from_millis(15));
            fd.write_all(b"defgh").unwrap();
        });
        assert_eq!(bytes.unwrap(), b"abcdefgh");
    }

    #[test]
    fn pane_pipe_checks_limit_minus_one_exact_and_plus_one() {
        const LIMIT: usize = 16 * 1024 * 1024;
        for len in [LIMIT - 1, LIMIT, LIMIT + 1] {
            let result = read_with_writer(LIMIT, move |mut fd| {
                let block = [42; 8192];
                for start in (0..len).step_by(block.len()) {
                    fd.write_all(&block[..(len - start).min(block.len())]).unwrap();
                }
            });
            if len <= LIMIT {
                let bytes = result.unwrap();
                assert_eq!(bytes.len(), len);
                assert!(bytes.iter().all(|&byte| byte == 42));
            } else {
                assert_eq!(result, Err(PaneClipboardError::TooLarge));
            }
        }
    }

    #[test]
    fn pane_pipe_empty_closed_writer_is_eof_but_unreadable_fd_is_an_error() {
        assert_eq!(read_with_writer(0, drop).unwrap(), b"");
        let mut pipe = Pipe::new().unwrap();
        drop(pipe.read);
        pipe.write.set_non_blocking(true).unwrap();
        assert_eq!(read_pipe(pipe.write, 0, Instant::now() + Duration::from_secs(1)), Err(PaneClipboardError::Read));
    }

    #[test]
    fn pane_pipe_waits_for_eof_even_at_exact_limit() {
        let mut pipe = Pipe::new().unwrap();
        pipe.read.set_non_blocking(true).unwrap();
        pipe.write.write_all(b"abcd").unwrap();
        let deadline = Instant::now() + Duration::from_millis(50);
        assert_eq!(read_pipe(pipe.read, 4, deadline), Err(PaneClipboardError::Read));
        assert!(Instant::now() >= deadline);
        drop(pipe.write);
    }

    #[test]
    fn pane_pipe_trickling_does_not_extend_deadline() {
        let mut pipe = Pipe::new().unwrap();
        pipe.read.set_non_blocking(true).unwrap();
        let writer = thread::spawn(move || {
            let mut fd = pipe.write;
            for _ in 0..40 {
                if fd.write_all(b"x").is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(15));
            }
        });
        let deadline = Instant::now() + Duration::from_millis(100);
        let result = read_pipe(pipe.read, 64, deadline);
        writer.join().unwrap();
        assert_eq!(result, Err(PaneClipboardError::Read));
    }

    #[test]
    fn pane_pipe_uses_deadline_from_begin_even_if_worker_starts_late() {
        let mut pipe = Pipe::new().unwrap();
        pipe.read.set_non_blocking(true).unwrap();
        pipe.write.write_all(b"data").unwrap();
        drop(pipe.write);
        let read = PaneClipboardRead::pipe(pipe.read, 4, Instant::now(), false);
        assert_eq!(read.read(), Err(PaneClipboardError::Read));
    }

    #[test]
    fn pane_validation_does_not_keep_display_alive() {
        let generation = Rc::new(Cell::new(0));
        let (_, validation) =
            PaneClipboardSource::new(&generation, || Ok(PaneClipboardRead::owned(vec![], false))).start().unwrap();
        drop(generation);
        assert_eq!(validation.validate(), Err(PaneClipboardError::Changed));
    }
}
