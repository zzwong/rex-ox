//! **Start Server** for an `ssh://` host at the login user's default socket.
//!
//! One ssh run reads what the local start would check (the socket path, its
//! folder, the launcher file and the build it reports), and the app decides
//! locally with the same rules. A second run, after confirmation, checks
//! that the path is still free and the launcher unchanged, then runs the
//! launcher once. Both commands are fixed text: the login shell may not be
//! POSIX, such as fish, so they contain only single-quote-safe text that it
//! hands to `sh` untouched, and the values the start needs travel on
//! standard input. Over SSH there's no placeholder socket, so a launcher on
//! the host that starts in the same moment can still win; the confirmation
//! then reports the server it finds.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rex_core::ssh::{self as transport, SshError, SshProblem, SshTarget};

use super::{Failure, Unavailable, VERSION_OUTPUT_LIMIT, private, qualified, untrusted};

/// Prints one `key=value` line per fact, then `version` and at most 4097
/// bytes of the launcher's `version --json`. The runtime directory follows
/// the forward's rule (`XDG_RUNTIME_DIR`, else `/run/user/UID`). The
/// launcher runs only when it passes the same file checks the app applies to
/// the answer. `IFS` is empty and globbing is off, so an unquoted value
/// stays one word.
pub(super) const CHECK: &str = concat!(
    "sh -c 'set -f; IFS=; LC_ALL=C; export LC_ALL; ",
    "e() { printf %s=%s $1 $2; echo; }; ",
    "m() { if [ -e $1 ] || [ -L $1 ]; then stat -c %F/%u/%a/%d/%i/%Y -- $1 2>/dev/null || echo unreadable; ",
    "else echo absent; fi; }; ",
    "e os $(uname -s); u=$(id -u); e uid $u; e now $(date +%s); ",
    "d=${XDG_RUNTIME_DIR:-/run/user/$u}; e runtime $d; ",
    "printf folder=; m $d/rex; printf socket=; m $d/rex/server.sock; ",
    "l=$(command -v rex) || l=; case $l in /*) ;; *) l=$HOME/.local/bin/rex ;; esac; ",
    "r=$(readlink -f -- $l 2>/dev/null) || r=$l; e launcher $r; printf launcher_file=; m $r; ",
    "g=$(loginctl show-user $u -p Linger --value 2>/dev/null) || g=; e linger ${g:-unknown}; ",
    "v=; c=skipped; if [ -L $r ]; then :; elif [ -f $r ] && [ -x $r ]; then ",
    "o=$(stat -c %u -- $r); a=$(stat -c %a -- $r); ",
    "if [ $(( 0$a & 3090 )) -eq 0 ] && { [ $o = 0 ] || [ $o = $u ]; }; then ",
    "v=$($r --autostart=false version --json </dev/null 2>/dev/null); c=$?; fi; fi; ",
    "e version_exit $c; echo version; printf %s $v | head -c 4097'"
);

/// Reads the launcher path, the socket path and the launcher's checked
/// `stat` line from standard input. Prints `occupied` or `changed` and
/// runs nothing if the path is taken or the file differs. Otherwise prints
/// `launched=` with the host's clock, then runs
/// `rex -S unix://PATH --autostart=false server start` once from the login
/// directory without the activation and readiness variables.
pub(super) const START: &str = concat!(
    "sh -c 'set -f; IFS=; LC_ALL=C; export LC_ALL; read -r l; read -r s; read -r i; ",
    "if [ -e $s ] || [ -L $s ]; then echo occupied; exit 0; fi; ",
    "f=$(stat -c %F/%u/%a/%d/%i/%Y -- $l 2>/dev/null) || f=; ",
    "[ x$f = x$i ] || { echo changed; exit 0; }; ",
    "unset LISTEN_FDS LISTEN_PID LISTEN_FDNAMES NOTIFY_SOCKET; cd || cd /; ",
    "printf launched=%s $(date +%s); echo; ",
    "exec $l -S unix://$s --autostart=false server start </dev/null >/dev/null 2>&1'"
);

const ANSWER_LIMIT: usize = 16 * 1024;

const KEYS: [&str; 10] =
    ["os", "uid", "now", "runtime", "folder", "socket", "launcher", "launcher_file", "linger", "version_exit"];

/// The SSH target, when `endpoint` is an `ssh://` address that names no
/// socket.
pub(crate) fn target(endpoint: &str) -> Option<SshTarget> {
    let rest = endpoint.trim().strip_prefix("ssh://")?;
    SshTarget::parse(rest).ok().filter(|t| t.socket.is_none())
}

/// A host that passed every check, and what the start needs from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Checked {
    target: SshTarget,
    /// The host as messages name it.
    pub host: String,
    pub socket: String,
    pub launcher: String,
    /// The launcher's `stat` line, compared again just before it runs.
    file: String,
    pub build: String,
    /// The host's logind reported `Linger=no` for the login user.
    pub linger_off: bool,
}

impl Checked {
    /// Whether `endpoint` still names the host this check ran on.
    pub(crate) fn is_for(&self, endpoint: &str) -> bool {
        target(endpoint).is_some_and(|t| t == self.target)
    }
}

/// A file the check found: its type, owner and permission bits.
#[derive(Debug, PartialEq, Eq)]
struct Entry<'a> {
    kind: &'a str,
    uid: u32,
    mode: u32,
}

/// `Ok(None)` when nothing is at the path, `Err` when the line can't be
/// read.
fn entry(line: &str) -> Result<Option<Entry<'_>>, ()> {
    if line == "absent" {
        return Ok(None);
    }
    let parts: Vec<&str> = line.split('/').collect();
    let [kind, uid, mode, dev, ino, mtime] = parts[..] else { return Err(()) };
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if kind.is_empty() || ![dev, ino, mtime].into_iter().all(number) {
        return Err(());
    }
    Ok(Some(Entry { kind, uid: uid.parse().map_err(|_| ())?, mode: u32::from_str_radix(mode, 8).map_err(|_| ())? }))
}

/// The check's answer, split into its fields and the version output.
#[derive(Debug)]
struct Answer<'a> {
    fields: [&'a str; KEYS.len()],
    version: &'a [u8],
}

fn parse(out: &[u8]) -> Option<Answer<'_>> {
    if out.len() > ANSWER_LIMIT {
        return None;
    }
    let mut fields = [""; KEYS.len()];
    let mut rest = out;
    for (field, key) in fields.iter_mut().zip(KEYS) {
        let end = rest.iter().position(|&b| b == b'\n')?;
        let line = std::str::from_utf8(&rest[..end]).ok()?;
        *field = line.strip_prefix(key)?.strip_prefix('=')?;
        if field.chars().any(char::is_control) {
            return None;
        }
        rest = &rest[end + 1..];
    }
    Some(Answer { fields, version: rest.strip_prefix(b"version\n")? })
}

/// Applies the local start's rules to the answer.
fn decide(target: &SshTarget, out: &[u8]) -> Result<Checked, Unavailable> {
    let answer = parse(out).ok_or(Unavailable::HostAnswer)?;
    let [os, uid, _now, runtime, folder, socket, launcher, launcher_file, linger, version_exit] = answer.fields;
    if os != "Linux" {
        return Err(Unavailable::NotLinux);
    }
    let uid: u32 = uid.parse().map_err(|_| Unavailable::HostAnswer)?;
    if !runtime.starts_with('/') {
        return Err(Unavailable::Directory);
    }
    match entry(folder).map_err(|()| Unavailable::HostAnswer)? {
        Some(dir) if private(dir.kind == "directory", dir.uid, dir.mode, uid) => {}
        _ => return Err(Unavailable::Directory),
    }
    if socket != "absent" {
        return Err(Unavailable::Occupied);
    }
    if !launcher.starts_with('/') {
        return Err(Unavailable::NoLauncher);
    }
    let file = entry(launcher_file).map_err(|()| Unavailable::HostAnswer)?.ok_or(Unavailable::NoLauncher)?;
    let is_file = matches!(file.kind, "regular file" | "regular empty file");
    if let Some(why) = untrusted(is_file, file.uid, file.mode, uid) {
        return Err(Unavailable::UntrustedLauncher(why));
    }
    if version_exit != "0" || answer.version.len() as u64 > VERSION_OUTPUT_LIMIT {
        return Err(Unavailable::UnknownBuild);
    }
    let reply: serde_json::Value = serde_json::from_slice(answer.version).map_err(|_| Unavailable::UnknownBuild)?;
    let (Some(build), Some(revision), Some(platform)) =
        (reply["rex_version"].as_str(), reply["api_revision"].as_u64(), reply["platform"].as_str())
    else {
        return Err(Unavailable::UnknownBuild);
    };
    if !platform.starts_with("linux_") {
        return Err(Unavailable::NotLinux);
    }
    if !qualified(build, revision) {
        return Err(Unavailable::Unqualified(build.to_owned()));
    }
    Ok(Checked {
        target: target.clone(),
        host: target.name().to_owned(),
        socket: format!("{runtime}/rex/server.sock"),
        launcher: launcher.to_owned(),
        file: launcher_file.to_owned(),
        build: build.to_owned(),
        linger_off: linger == "no",
    })
}

/// Checks the host `endpoint` names over SSH. The caller has already seen
/// **No server** for it.
pub(crate) async fn check(endpoint: &str) -> Result<Checked, Unavailable> {
    let target = target(endpoint).ok_or(Unavailable::NotThisComputer)?;
    let out = transport::run_fixed(&target, CHECK, b"", transport::SETUP_TIMEOUT)
        .await
        .map_err(|err| Unavailable::HostUnreachable(err.to_string()))?;
    if !out.status.success() {
        return Err(Unavailable::HostAnswer);
    }
    decide(&target, &out.stdout)
}

/// A launcher that exited successfully on the host. A server it started
/// began no earlier than `at`, in the host's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Launched {
    at: u64,
}

impl Launched {
    /// Whether a server that reports `started_at` started after the launch
    /// began.
    pub(crate) fn started(&self, started_at: SystemTime) -> bool {
        started_at >= UNIX_EPOCH + Duration::from_secs(self.at)
    }
}

/// Runs the launcher once on the host, after checking again that the socket
/// path is free and the launcher unchanged. ssh is stopped after `within`;
/// a launcher that already began then keeps running there.
pub(crate) async fn launch(checked: &Checked, within: Duration) -> Result<Launched, Failure> {
    let input = format!("{}\n{}\n{}\n", checked.launcher, checked.socket, checked.file);
    let out = transport::run_fixed(&checked.target, START, input.as_bytes(), within).await.map_err(|err| match err
        .downcast_ref::<SshError>(
    ) {
        Some(SshError { problem: SshProblem::TimedOut, .. }) => Failure::TimedOut,
        _ => Failure::Ssh(err.to_string()),
    })?;
    outcome(&out.stdout, out.status.code())
}

fn outcome(stdout: &[u8], code: Option<i32>) -> Result<Launched, Failure> {
    let first = std::str::from_utf8(stdout).ok().and_then(|text| text.lines().next());
    match first {
        Some("occupied") => Err(Failure::Occupied),
        Some("changed") => Err(Failure::Changed),
        Some(line) => {
            let at = line.strip_prefix("launched=").and_then(|at| at.parse().ok()).ok_or(Failure::Spawn)?;
            match code {
                Some(0) => Ok(Launched { at }),
                code => Err(Failure::Exit(code)),
            }
        }
        None => Err(Failure::Spawn),
    }
}

#[cfg(test)]
mod tests;
