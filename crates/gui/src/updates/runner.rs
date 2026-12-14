//! Run only the bundled installer. Machine replies travel separately from
//! diagnostics, so neither a client version line nor stderr can grant a switch.

use super::{guard::Directory, install::Tarball};
use rustix::{
    fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create},
    io::{FdFlags, fcntl_setfd},
    net::{AddressFamily, SocketFlags, SocketType, socketpair},
};
use std::{
    fs::{self, File},
    io::{self, Seek, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileExt, PermissionsExt},
            net::UnixDatagram,
            process::CommandExt,
        },
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const BUNDLED: &[u8] = include_bytes!("../../../../scripts/install.sh");
const LIMIT: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Update,
    Rollback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    Downloading,
    Received(u64),
    Prepared,
    Installing,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    Done {
        version: Option<String>,
        unchanged: bool,
    },
    Refused(Option<String>),
    /// A restart veto is not an installer incompatibility. Don't suggest bypassing it.
    Blocked(String),
    Unstarted,
    Unknown,
}

pub(super) struct Invocation<'a> {
    pub tarball: &'a Tarball,
    pub flags: &'a [&'a str],
    pub directory: Option<&'a File>,
    pub locks: &'a [&'a Directory],
}

// Hold the settings lock through the permission packet, never through
// extraction, the UI vote or the rest of the installer run.
pub(super) type Vote = (String, Option<File>);

impl Invocation<'_> {
    pub fn run(&self, reply: impl FnMut(&str) -> io::Result<Vote>) -> Result<String, Ended> {
        self.execute(BUNDLED, LIMIT, reply, None, None)
    }

    pub fn download(
        &self,
        progress: &mut dyn FnMut(Phase),
        allowed: Option<&dyn Fn() -> bool>,
    ) -> Result<String, Ended> {
        self.execute(BUNDLED, LIMIT, no_vote, Some(progress), allowed)
    }

    fn execute(
        &self,
        script: &[u8],
        limit: Duration,
        mut reply: impl FnMut(&str) -> io::Result<Vote>,
        mut progress: Option<&mut dyn FnMut(Phase)>,
        allowed: Option<&dyn Fn() -> bool>,
    ) -> Result<String, Ended> {
        // Observe only this prepare's scratch, never other installers' files.
        // Its size is a progress hint, not part of the verification protocol.
        let scratch = progress
            .as_ref()
            .map(|_| tempfile::Builder::new().permissions(fs::Permissions::from_mode(0o700)).tempdir())
            .transpose()
            .map_err(|_| Ended::Unstarted)?;
        let (mut child, channel, output) = self.start(script, scratch.as_ref()).map_err(|_| Ended::Unstarted)?;
        let mut sampled = Instant::now();
        let mut checked = sampled;
        let mut received = 0;
        let deadline = Instant::now() + limit;
        let mut packet = None;
        loop {
            let status = child.try_wait().map_err(|_| Ended::Unknown)?;
            if status.is_none()
                && checked.elapsed() >= Duration::from_millis(500)
                && let Some(allowed) = allowed
            {
                checked = Instant::now();
                if !allowed() {
                    // Only a background prepare has a cancellation gate. Its private
                    // group includes the active transfer; the leader is still unreaped.
                    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
                        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::TERM);
                    }
                    let _ = child.wait();
                    return Err(Ended::Refused(None));
                }
            }
            if Instant::now() >= deadline {
                // The child retains the locks. Never send a late vote, kill a
                // committed switch or infer its result from a missed deadline.
                let _ = std::thread::Builder::new().spawn(move || {
                    let _scratch = scratch;
                    child.wait()
                });
                return Err(Ended::Unknown);
            }
            if let (Some(dir), Some(report)) = (&scratch, &mut progress)
                && sampled.elapsed() >= Duration::from_millis(250)
            {
                sampled = Instant::now();
                if let Some(bytes) = archive_size(dir)
                    && bytes > received
                {
                    received = bytes;
                    report(Phase::Received(bytes));
                }
            }
            let mut buf = [0; 512];
            if let Ok(n @ 1..) = channel.recv(&mut buf) {
                let line = std::str::from_utf8(&buf[..n]).ok().and_then(|s| s.strip_suffix('\n'));
                if line == Some("request-v1")
                    && packet.is_none()
                    && let Some(allowed) = allowed
                {
                    let _ = channel.send(if allowed() { b"y" } else { b"n" });
                    continue;
                }
                let response = line
                    .filter(|s| packet.is_none() && n < buf.len() && !s.contains('\n'))
                    .ok_or(io::ErrorKind::InvalidData.into())
                    .and_then(&mut reply);
                match response {
                    Ok((answer, _permission)) => {
                        packet = line.map(str::to_owned);
                        if !answer.is_empty() {
                            let _ = channel.send(answer.as_bytes());
                        }
                    }
                    Err(_) => {
                        // EOF vetoes an unjournaled or malformed proposal.
                        let _ = channel.shutdown(std::net::Shutdown::Both);
                        let _ = child.wait();
                        return Err(Ended::Unknown);
                    }
                }
            }
            if let Some(status) = status {
                return match status.code() {
                    Some(0) => Ok(packet.unwrap_or_default()),
                    Some(_) => Err(Ended::Refused(reason(&output))),
                    None => Err(Ended::Unknown),
                };
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn start(
        &self,
        script: &[u8],
        scratch: Option<&tempfile::TempDir>,
    ) -> io::Result<(std::process::Child, UnixDatagram, File)> {
        let mut code = File::from(memfd_create("rex-ox-install.sh", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?);
        code.write_all(script)?;
        code.rewind()?;
        fcntl_add_seals(&code, SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)?;
        let (parent, child) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        let channel = UnixDatagram::from(parent);
        channel.set_nonblocking(true)?;
        // Keep inherited descriptors above the installer's reserved 3..9.
        let mut inherited = vec![rustix::io::fcntl_dupfd_cloexec(&code, 10)?];
        for lock in self.locks {
            inherited.push(rustix::io::fcntl_dupfd_cloexec(&lock.0, 10)?);
        }
        let output = tempfile::tempfile()?;
        let mut command = Command::new("/bin/sh");
        if let Some(dir) = scratch {
            command.env("TMPDIR", dir.path());
        }
        command
            .args(["-c", "exec 3<&0 4>&1 0</dev/null 1>&2; exec /bin/sh \"$@\"", "installer"])
            .arg(format!("/proc/self/fd/{}", inherited[0].as_raw_fd()))
            .args(self.flags)
            .env("REX_OX_BIN", &self.tarball.bin)
            .env("XDG_DATA_HOME", &self.tarball.data)
            .current_dir("/")
            .stdin(match self.directory {
                Some(dir) => Stdio::from(dir.try_clone()?),
                None => Stdio::null(),
            })
            .stdout(Stdio::from(child))
            .stderr(output.try_clone()?)
            .process_group(0);
        // SAFETY: fcntl is async-signal-safe. No parent descriptor changes.
        unsafe {
            command.pre_exec(move || {
                for file in &inherited {
                    fcntl_setfd(file, FdFlags::empty())?;
                }
                Ok(())
            })
        };
        Ok((command.spawn()?, channel, output))
    }
}

fn archive_size(dir: &tempfile::TempDir) -> Option<u64> {
    let scratch = fs::read_dir(dir.path()).ok()?.next()?.ok()?;
    if !scratch.file_type().ok()?.is_dir() {
        return None;
    }
    fs::read_dir(scratch.path()).ok()?.take(8).flatten().find_map(|entry| {
        let meta = entry.metadata().ok()?;
        (meta.is_file() && entry.file_name().as_encoded_bytes().ends_with(b".tar.gz")).then_some(meta.len())
    })
}

pub(super) fn no_vote(_: &str) -> io::Result<Vote> {
    Ok((String::new(), None))
}

fn reason(output: &File) -> Option<String> {
    let mut bytes = vec![0; 64 * 1024];
    let n = output.read_at(&mut bytes, 0).ok()?;
    let text = String::from_utf8_lossy(&bytes[..n]);
    let line = text.lines().rev().find_map(|line| line.strip_prefix("install: "))?;
    let line: String = line.chars().filter(|c| !c.is_control()).take(300).collect();
    (!line.is_empty()).then_some(line)
}

#[cfg(test)]
mod tests;
