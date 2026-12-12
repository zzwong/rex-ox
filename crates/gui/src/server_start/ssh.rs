//! **Start Server** for an `ssh://` host at the login user's default socket.
//!
//! One ssh run reads what the local start would check (the socket path, its
//! folder, a listener still bound to a deleted socket, the launcher file and
//! the build it reports), and the app decides locally with the same rules. A
//! second run, after confirmation, takes a lock on the socket folder, checks
//! that the path is still free and the launcher unchanged, then runs the
//! launcher once. Both commands are fixed text: the login shell may not be
//! POSIX, such as fish, so they contain only single-quote-safe text that it
//! hands to `sh` untouched, and the values the start needs travel on
//! standard input. Over SSH there's no placeholder socket. The folder lock
//! keeps two Start Server runs apart, but other Rex launchers on the host
//! don't take it.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rex_core::ssh::{self as transport, SshTarget};

use super::{Failure, Unavailable, VERSION_OUTPUT_LIMIT, private, qualified, untrusted};

/// Prints a marker line, then one `key=value` line per fact, then `version`
/// and at most 4097 bytes of the launcher's `version --json`. The runtime
/// directory follows the forward's rule (`XDG_RUNTIME_DIR`, else
/// `/run/user/UID`). The launcher runs only when it passes the same file
/// checks the app applies to the answer, and for at most 2 seconds where
/// `timeout` exists. `IFS` is empty and globbing is off, so an unquoted
/// value stays one word. Only `stat` runs in the C locale, because its file
/// type names are translated.
pub(super) const CHECK: &str = concat!(
    "sh -c 'set -f; IFS=; ",
    "e() { printf %s=%s $1 $2; echo; }; ",
    "m() { if [ -e $1 ] || [ -L $1 ]; then LC_ALL=C stat -c %F/%u/%a/%d/%i/%Y -- $1 2>/dev/null || echo unreadable; ",
    "else echo absent; fi; }; ",
    "echo rex-start-check; e os $(uname -s); u=$(id -u); e uid $u; e now $(date +%s); ",
    "d=${XDG_RUNTIME_DIR:-/run/user/$u}; e runtime $d; printf runtime_dir=; m $d; ",
    "printf folder=; m $d/rex; s=$d/rex/server.sock; printf socket=; m $s; ",
    "rc=0; grep -q -F -- $s /proc/net/unix 2>/dev/null || rc=$?; ",
    "case $rc in 0) e listener yes ;; 1) e listener no ;; *) e listener unknown ;; esac; ",
    "l=$(command -v rex) || l=; case $l in /*) ;; *) l=$HOME/.local/bin/rex ;; esac; ",
    "r=$(readlink -f -- $l 2>/dev/null) || r=$l; e launcher $r; printf launcher_file=; m $r; ",
    "k=$(loginctl show-session -p KillUserProcesses --value 2>/dev/null) || k=; ",
    "e kill_user_processes ${k:-unknown}; ",
    "v=; c=skipped; if [ -L $r ]; then :; elif [ -f $r ] && [ -x $r ]; then ",
    "o=$(LC_ALL=C stat -c %u -- $r); a=$(LC_ALL=C stat -c %a -- $r); ",
    "if [ $(( 0$a & 3090 )) -eq 0 ] && { [ $o = 0 ] || [ $o = $u ]; }; then ",
    "if command -v timeout >/dev/null; then ",
    "v=$(timeout 2 $r --autostart=false version --json </dev/null 2>/dev/null); c=$?; ",
    "else v=$($r --autostart=false version --json </dev/null 2>/dev/null); c=$?; fi; fi; fi; ",
    "e version_exit $c; echo version; printf %s $v | head -c 4097'"
);

/// Reads the launcher path, the socket path and the launcher's checked
/// `stat` line from standard input. Makes the socket folder if it is
/// missing (as the launcher would), then holds a lock on it until the
/// launcher exits, so a second Start Server on the host, from any app, finds
/// it busy even after this ssh has gone. Prints `busy`, `folder`,
/// `occupied`, `unlinked`, `listener-unknown` or `changed` and runs nothing
/// if a check fails.
/// Otherwise prints `launched=` with the host's clock, runs
/// `rex -S unix://PATH --autostart=false server start` once from the login
/// directory, without the lock or the activation and readiness variables,
/// and prints its exit status as `exit=`.
pub(super) const START: &str = concat!(
    "sh -c 'set -f; IFS=; read -r l; read -r s; read -r i; d=${s%/*}; u=$(id -u); ",
    "[ -d $d ] || mkdir -m 700 -- $d 2>/dev/null; ",
    "x=$(LC_ALL=C stat -c %F/%u -- $d 2>/dev/null) || x=; a=$(LC_ALL=C stat -c %a -- $d 2>/dev/null) || a=777; ",
    "{ [ x$x = xdirectory/$u ] && [ $(( 0$a & 18 )) -eq 0 ]; } || { echo folder; exit 0; }; ",
    "exec 9<$d || { echo folder; exit 0; }; ",
    "if command -v flock >/dev/null; then flock -n 9 || { echo busy; exit 0; }; fi; ",
    "if [ -e $s ] || [ -L $s ]; then echo occupied; exit 0; fi; ",
    "rc=0; grep -q -F -- $s /proc/net/unix 2>/dev/null || rc=$?; ",
    "case $rc in 0) echo unlinked; exit 0 ;; 1) ;; *) echo listener-unknown; exit 0 ;; esac; ",
    "f=$(LC_ALL=C stat -c %F/%u/%a/%d/%i/%Y -- $l 2>/dev/null) || f=; ",
    "[ x$f = x$i ] || { echo changed; exit 0; }; ",
    "unset LISTEN_FDS LISTEN_PID LISTEN_FDNAMES NOTIFY_SOCKET; cd || cd /; ",
    "printf launched=%s $(date +%s); echo; ",
    "$l -S unix://$s --autostart=false server start </dev/null >/dev/null 2>&1 9<&-; c=$?; ",
    "printf exit=%s $c; echo'"
);

const OUTPUT_LIMIT: usize = 16 * 1024;

const MARKER: &[u8] = b"rex-start-check\n";

const KEYS: [&str; 12] = [
    "os",
    "uid",
    "now",
    "runtime",
    "runtime_dir",
    "folder",
    "socket",
    "listener",
    "launcher",
    "launcher_file",
    "kill_user_processes",
    "version_exit",
];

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

fn private_entry(line: &str, uid: u32) -> Result<bool, Unavailable> {
    Ok(entry(line)
        .map_err(|()| Unavailable::HostAnswer)?
        .is_some_and(|dir| private(dir.kind == "directory", dir.uid, dir.mode, uid)))
}

/// The check's answer, split into its fields and the version output.
#[derive(Debug)]
struct Answer<'a> {
    fields: [&'a str; KEYS.len()],
    version: &'a [u8],
}

/// Reads the answer after the marker line, so text a login shell's startup
/// files print first is skipped.
fn parse(out: &[u8]) -> Option<Answer<'_>> {
    if out.len() > OUTPUT_LIMIT {
        return None;
    }
    let at = if out.starts_with(MARKER) {
        0
    } else {
        out.windows(MARKER.len() + 1).position(|w| w[0] == b'\n' && &w[1..] == MARKER)? + 1
    };
    let mut rest = &out[at + MARKER.len()..];
    let mut fields = [""; KEYS.len()];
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
    let [
        os,
        uid,
        _now,
        runtime,
        runtime_dir,
        folder,
        socket,
        listener,
        launcher,
        launcher_file,
        kill_user_processes,
        version_exit,
    ] = answer.fields;
    if os != "Linux" {
        return Err(Unavailable::NotLinux);
    }
    let uid: u32 = uid.parse().map_err(|_| Unavailable::HostAnswer)?;
    if !runtime.starts_with('/') || !private_entry(runtime_dir, uid)? {
        return Err(Unavailable::RuntimeDirectory);
    }
    // After a reboot the socket folder is gone; the start makes it inside
    // the private runtime folder, as the launcher would.
    if folder != "absent" && !private_entry(folder, uid)? {
        return Err(Unavailable::Directory);
    }
    if socket != "absent" {
        return Err(Unavailable::Occupied);
    }
    match listener {
        "no" => {}
        "yes" => return Err(Unavailable::UnlinkedListener),
        _ => return Err(Unavailable::ListenerUnknown),
    }
    // logind ends a login's processes when it closes, so a server this SSH
    // login started would stop at once. Lingering doesn't change that.
    if kill_user_processes == "yes" {
        return Err(Unavailable::KillsLoginProcesses);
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
    })
}

/// Checks the host `endpoint` names over SSH. The caller has already seen
/// **No server** for it.
pub(crate) async fn check(endpoint: &str) -> Result<Checked, Unavailable> {
    let target = target(endpoint).ok_or(Unavailable::NotThisComputer)?;
    let out = transport::run_fixed(&target, CHECK, b"", transport::SETUP_TIMEOUT, OUTPUT_LIMIT)
        .await
        .map_err(|err| Unavailable::HostUnreachable(err.to_string()))?;
    if let Some(err) = out.ssh_error(&target) {
        return Err(Unavailable::HostUnreachable(err.to_string()));
    }
    if out.status.is_none_or(|status| !status.success()) {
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
    #[cfg(test)]
    pub(crate) fn at(at: u64) -> Self {
        Self { at }
    }

    /// Whether a server that reports `started_at` started after the launch
    /// began.
    pub(crate) fn started(&self, started_at: SystemTime) -> bool {
        started_at >= UNIX_EPOCH + Duration::from_secs(self.at)
    }
}

/// Runs the launcher once on the host, after checking again that the socket
/// path is free and the launcher unchanged. ssh is stopped after `within`;
/// a launcher that already began then keeps running there, holding the
/// folder lock until it exits.
pub(crate) async fn launch(checked: &Checked, within: Duration) -> Result<Launched, Failure> {
    let input = format!("{}\n{}\n{}\n", checked.launcher, checked.socket, checked.file);
    let out = transport::run_fixed(&checked.target, START, input.as_bytes(), within, OUTPUT_LIMIT)
        .await
        .map_err(|err| Failure::Ssh(err.to_string()))?;
    let ssh_failure = out.status.is_some().then(|| out.ssh_error(&checked.target)).flatten();
    outcome(&out.stdout, out.status.is_none(), ssh_failure.map(|err| err.to_string()))
}

/// Reads what the start printed. Lines it doesn't know, such as a login
/// shell's greeting, are skipped.
fn outcome(stdout: &[u8], timed_out: bool, ssh_failure: Option<String>) -> Result<Launched, Failure> {
    let text = String::from_utf8_lossy(stdout);
    let mut launched = None;
    let mut exit = None;
    for line in text.lines() {
        match line {
            "occupied" => return Err(Failure::Occupied),
            "unlinked" => return Err(Failure::UnlinkedListener),
            "listener-unknown" => return Err(Failure::ListenerUnknown),
            "changed" => return Err(Failure::Changed),
            "busy" => return Err(Failure::Busy),
            "folder" => return Err(Failure::Folder),
            _ => {}
        }
        if let Some(at) = line.strip_prefix("launched=") {
            launched = at.parse::<u64>().ok();
        } else if let Some(code) = line.strip_prefix("exit=") {
            exit = code.parse::<i32>().ok();
        }
    }
    match (launched, exit) {
        (Some(at), Some(0)) => Ok(Launched { at }),
        (Some(_), Some(code)) => Err(Failure::Exit(Some(code))),
        (Some(_), None) if timed_out => Err(Failure::StillRunning),
        // Without its exit line the connection may have dropped after the
        // launch; report ssh's own failure when there is one.
        (Some(_), None) => Err(ssh_failure.map_or(Failure::Exit(None), Failure::Ssh)),
        (None, _) if timed_out => Err(Failure::TimedOut),
        (None, _) => Err(ssh_failure.map_or(Failure::NoAnswer, Failure::Ssh)),
    }
}

#[cfg(test)]
mod tests;
