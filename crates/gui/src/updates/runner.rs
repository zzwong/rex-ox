//! Runs the one-line installer on the tarball install this client came from.
//!
//! The script owns the locks, hashes, version comparison, rollback record and
//! the switch. This side passes it the install's roots, shows coarse progress
//! from the lines it prints, and reports how it ended.

use std::{
    fs::File,
    io::{self, Seek, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::FileExt, process::CommandExt},
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use rustix::{
    fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create},
    io::{FdFlags, fcntl_setfd},
};

use super::install::{Tarball, version};

/// The installer this build shipped with. It was checked with the release
/// that carried it, so Rex Ox runs no script it downloads.
const BUNDLED: &[u8] = include_bytes!("../../../../scripts/install.sh");
/// How the installer starts its line when `cosign` is not on the `PATH`.
const UNSIGNED: &str = "Signature not checked:";
/// Each of the script's downloads stops after 15 minutes. Past this limit the
/// result is unknown, and the script is left to finish on its own.
const LIMIT: Duration = Duration::from_secs(60 * 60);
const MAX_OUTPUT: u64 = 64 * 1024;
const MAX_REASON: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Update,
    Rollback,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    /// The installer is looking up and downloading the release it names.
    Downloading(Option<String>),
    /// The installer is checking the new copy and switching to it.
    Installing(Option<String>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// The installer finished. `version` is what the selected clients
    /// report; `unchanged` means that version was already installed;
    /// `unsigned` means the installer skipped the Sigstore check because
    /// `cosign` was not on the `PATH`.
    Done { version: Option<String>, unchanged: bool, unsigned: bool },
    /// The installer stopped, with its own reason when it gave one. It
    /// switches only as its last step.
    Refused(Option<String>),
    /// The installer could not be started. Nothing ran.
    Unstarted,
    /// No usable answer: the script was killed or did not exit in time.
    Unknown,
}

/// Runs the built-in installer on a background thread until it exits.
pub(crate) fn run(request: Request, tarball: &Tarball, report: impl FnMut(Phase)) -> Ended {
    let flags: &[&str] = match request {
        Request::Update => &["--tarball", "--update"],
        Request::Rollback => &["--rollback"],
    };
    run_script(BUNDLED, flags, tarball, report)
}

fn run_script(script: &[u8], flags: &[&str], tarball: &Tarball, mut report: impl FnMut(Phase)) -> Ended {
    let Ok((mut child, output)) = start(script, flags, tarball) else { return Ended::Unstarted };
    let deadline = Instant::now() + LIMIT;
    let mut text = Vec::new();
    let mut phase = Phase::Downloading(None);
    loop {
        let Ok(status) = child.try_wait() else { return Ended::Unknown };
        drain(&output, &mut text);
        if let Some(next) = progress(&text).filter(|next| *next > phase) {
            phase = next.clone();
            report(next);
        }
        if let Some(status) = status {
            let text = String::from_utf8_lossy(&text);
            return match status.code() {
                Some(0) => Ended::Done {
                    version: reported_version(&text),
                    unchanged: text.lines().any(|line| line.ends_with(" is already up to date.")),
                    unsigned: text.lines().any(|line| line.starts_with(UNSIGNED)),
                },
                Some(_) => Ended::Refused(reason(&text)),
                None => Ended::Unknown,
            };
        }
        if Instant::now() >= deadline {
            return Ended::Unknown;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn start(script: &[u8], flags: &[&str], tarball: &Tarball) -> io::Result<(std::process::Child, File)> {
    let mut code = File::from(memfd_create("rex-ox-install.sh", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?);
    code.write_all(script)?;
    code.rewind()?;
    fcntl_add_seals(&code, SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)?;
    // An unlinked file, not a pipe: the script must not die writing to a
    // reader that went away when Rex Ox quit during the switch.
    let output = tempfile::tempfile()?;
    let mut command = Command::new("/bin/sh");
    command
        .arg(format!("/proc/self/fd/{}", code.as_raw_fd()))
        .args(flags)
        .env("REX_OX_BIN", &tarball.bin)
        .env("XDG_DATA_HOME", &tarball.data)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output.try_clone()?)
        .process_group(0);
    // SAFETY: fcntl is async-signal-safe. The script stays open only in this child.
    unsafe {
        command.pre_exec(move || {
            fcntl_setfd(&code, FdFlags::empty())?;
            Ok(())
        })
    };
    Ok((command.spawn()?, output))
}

fn drain(output: &File, text: &mut Vec<u8>) {
    let mut buffer = [0; 4096];
    while (text.len() as u64) < MAX_OUTPUT {
        match output.read_at(&mut buffer, text.len() as u64) {
            Ok(0) | Err(_) => return,
            Ok(count) => text.extend_from_slice(&buffer[..count.min((MAX_OUTPUT as usize) - text.len())]),
        }
    }
}

/// The furthest step the script's complete lines name.
fn progress(text: &[u8]) -> Option<Phase> {
    let text = String::from_utf8_lossy(text);
    let complete = &text[..text.rfind('\n').map_or(0, |end| end + 1)];
    complete.lines().rev().find_map(|line| {
        if let Some(rest) = line.strip_prefix("Checking Rex Ox ")
            && rest.ends_with(" before switching the tarball install.")
        {
            return Some(Phase::Installing(rest.split(' ').next().and_then(checked)));
        }
        let tag = line.strip_prefix("Downloading ")?.rsplit(' ').next()?.strip_suffix('.')?;
        Some(Phase::Downloading(tag.strip_prefix('v').and_then(checked)))
    })
}

fn checked(value: &str) -> Option<String> {
    version(value).map(|_| value.to_owned())
}

/// `versions` in the script prints each client's `--version` line last.
fn reported_version(text: &str) -> Option<String> {
    text.lines().rev().find_map(|line| checked(line.strip_prefix("rex-gui ")?.split(' ').next()?))
}

/// The script's last `install:` line, as plain text.
fn reason(text: &str) -> Option<String> {
    let line = text.lines().rev().find_map(|line| line.strip_prefix("install: "))?;
    let line: String = line.chars().filter(|c| !c.is_control()).take(MAX_REASON).collect();
    (!line.is_empty()).then_some(line)
}

#[cfg(test)]
mod tests;
