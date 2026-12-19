//! Rex servers reached over SSH, written `ssh://[USER@]HOST[:PORT][/SOCKET]`.
//!
//! The system `ssh` forwards a private local socket to the server's socket
//! on the host, and connections go through that. So `~/.ssh/config`, the
//! SSH agent and known hosts all apply as they do in a terminal, and the
//! host needs no network listener for Rex. ssh refuses a host key it doesn't
//! already know. It asks for a password or passphrase only through an app
//! that has registered to answer with [`set_askpass`]; otherwise it runs in
//! batch mode and never asks.

use std::{
    collections::HashMap,
    fmt,
    net::Ipv6Addr,
    path::PathBuf,
    process::Stdio,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use tokio::{io::AsyncReadExt, process::Command, sync::Mutex};

use crate::server::{AddressRefusal, parse_port, refuse_query_or_fragment};

/// How long ssh may take to log in and set up the forward.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTarget {
    /// What `ssh` is given: a host or `~/.ssh/config` alias, with any user.
    pub dest: String,
    // Preserve the address spelling when formatting an endpoint for saved permissions.
    pub(crate) bracketed: bool,
    pub port: Option<u16>,
    /// The server's socket on the host. Without one, the default socket
    /// of the user ssh logs in as.
    pub socket: Option<String>,
}

impl SshTarget {
    /// Reads what follows `ssh://`.
    pub fn parse(rest: &str) -> Result<Self> {
        refuse_query_or_fragment(rest)?;
        let (authority, socket) = match rest.find('/') {
            Some(at) => (&rest[..at], Some(&rest[at..]).filter(|p| *p != "/")),
            None => (rest, None),
        };
        let (host_part, user) = match authority.rsplit_once('@') {
            Some((user, host)) => (host, Some(user)),
            None => (authority, None),
        };
        let expected = || anyhow!("the server address doesn't match ssh://[user@]host[:port][/socket]");
        if user.is_some_and(|u| u.contains('%')) {
            return Err(AddressRefusal::PercentEncoding.into());
        }
        let bracketed = host_part.strip_prefix('[');
        let (host, port) = if let Some(bracketed) = bracketed {
            let (literal, suffix) = bracketed.split_once(']').ok_or_else(expected)?;
            if suffix.contains('%') {
                return Err(AddressRefusal::PercentEncoding.into());
            }
            literal.parse::<Ipv6Addr>().map_err(|_| expected())?;
            let port = match suffix {
                "" => None,
                _ => Some(suffix.strip_prefix(':').ok_or_else(expected)?),
            };
            (literal, port)
        } else {
            if host_part.contains('%') {
                return Err(AddressRefusal::PercentEncoding.into());
            }
            match host_part.rsplit_once(':') {
                Some((h, p)) if !h.contains(':') => (h, Some(p)),
                _ => (host_part, None),
            }
        };
        let port = port.map(parse_port).transpose()?;
        let bad = |c: char| c.is_whitespace() || c.is_control() || "'\"`$;&|<>\\".contains(c);
        if host.is_empty()
            || host.starts_with('-')
            || host.contains(bad)
            || user.is_some_and(|u| u.is_empty() || u.contains(bad))
        {
            return Err(expected());
        }
        if let Some(path) = socket
            && path.contains(|c: char| c.is_control() || c == '\'')
        {
            bail!("the socket path in the server address has characters ssh can't forward");
        }
        let dest = match user {
            Some(u) => format!("{u}@{host}"),
            None => host.to_owned(),
        };
        Ok(Self { dest, bracketed: bracketed.is_some(), port, socket: socket.map(str::to_owned) })
    }

    /// The host, for messages.
    pub fn host(&self) -> &str {
        self.dest.rsplit('@').next().unwrap_or(&self.dest)
    }

    /// The host as messages name it. Unrecognized spellings are hidden so
    /// the user's address text does not reach error output.
    pub fn name(&self) -> &str {
        if is_plain_host(self.host()) { self.host() } else { "the server" }
    }

    /// An error for this host. ssh's own last line is cut down to what it
    /// says about the host when the name is hidden.
    pub(crate) fn error(&self, problem: SshProblem) -> SshError {
        let problem = match problem {
            SshProblem::Other(line) if self.name() != self.host() => {
                SshProblem::Other(line.replace(&self.dest, self.name()).replace(self.host(), self.name()))
            }
            other => other,
        };
        SshError { host: self.name().to_owned(), problem }
    }

    fn base_args(&self) -> Vec<String> {
        let asks = if ASKPASS.get().is_some() {
            ["-o", "BatchMode=no", "-o", "StrictHostKeyChecking=yes"].as_slice()
        } else {
            // With no review UI, use existing trust and require a fresh check
            // even if the user's ssh config enables connection multiplexing.
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "UpdateHostKeys=no",
                "-o",
                "ControlPath=none",
            ]
            .as_slice()
        };
        let mut args: Vec<String> = asks.iter().chain(&["-o", "ConnectTimeout=10"]).map(|s| (*s).to_owned()).collect();
        if let Some(port) = self.port {
            args.push("-p".into());
            args.push(port.to_string());
        }
        args
    }

    /// The arguments for the long-running forward of `local` to `remote`.
    pub fn forward_args(&self, local: &str, remote: &str) -> Vec<String> {
        let mut args = self.base_args();
        for opt in
            ["ExitOnForwardFailure=yes", "StreamLocalBindUnlink=yes", "ServerAliveInterval=15", "ServerAliveCountMax=3"]
        {
            args.push("-o".into());
            args.push(opt.into());
        }
        args.extend(["-N".into(), "-L".into(), format!("{local}:{remote}"), "--".into(), self.dest.clone()]);
        args
    }
}

pub(crate) fn is_plain_host(host: &str) -> bool {
    host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c))
}

/// What went wrong reaching a host over SSH, worded for the user who has
/// to fix it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshProblem {
    UnknownHostKey,
    ChangedHostKey,
    RevokedHostKey,
    AuthFailed,
    Unresolved,
    Refused,
    TimedOut,
    NoSsh,
    Other(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshError {
    pub host: String,
    pub problem: SshProblem,
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let h = &self.host;
        match &self.problem {
            SshProblem::UnknownHostKey => {
                write!(f, "{h}'s host key isn't known yet. Run ssh {h} in a terminal once to check and accept it.")
            }
            SshProblem::ChangedHostKey => {
                write!(f, "{h}'s host key has changed. Check why it changed before correcting the known-hosts entry.")
            }
            SshProblem::RevokedHostKey => {
                write!(f, "{h}'s host key is revoked. Check it with ssh in a terminal.")
            }
            SshProblem::AuthFailed => {
                write!(
                    f,
                    "ssh couldn't log in to {h}. Check the user name and your key, or add the key to the SSH agent."
                )
            }
            SshProblem::Unresolved => write!(f, "ssh couldn't find the host {h}."),
            SshProblem::Refused => write!(f, "{h} refused the SSH connection."),
            SshProblem::TimedOut => write!(f, "{h} didn't answer over SSH in time."),
            SshProblem::NoSsh => f.write_str("The ssh command isn't installed."),
            SshProblem::Other(line) => write!(f, "ssh to {h} failed: {line}"),
        }
    }
}

impl std::error::Error for SshError {}

/// Reads what ssh wrote to stderr when it gave up.
pub fn classify(stderr: &str) -> SshProblem {
    let has = |s: &str| stderr.contains(s);
    if has("REVOKED HOST KEY DETECTED") {
        SshProblem::RevokedHostKey
    } else if has("REMOTE HOST IDENTIFICATION HAS CHANGED") || has("Host key for") && has("has changed") {
        SshProblem::ChangedHostKey
    } else if has("Host key verification failed.")
        && !has("in revoked keys file")
        && stderr.lines().any(|line| {
            line.strip_prefix("No ").and_then(|line| line.split_once(" host key is known for ")).is_some_and(
                |(kind, rest)| {
                    !kind.is_empty()
                        && !kind.contains(char::is_whitespace)
                        && rest.ends_with(" and you have requested strict checking.")
                },
            )
        })
    {
        SshProblem::UnknownHostKey
    } else if has("Permission denied") || has("Too many authentication failures") {
        SshProblem::AuthFailed
    } else if has("Could not resolve hostname") || has("Name or service not known") {
        SshProblem::Unresolved
    } else if has("Connection refused") {
        SshProblem::Refused
    } else if has("timed out") {
        SshProblem::TimedOut
    } else {
        let line = stderr.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with("Warning:")).unwrap_or("");
        SshProblem::Other(line.chars().take(160).collect())
    }
}

/// The ssh program, which `REX_SSH_COMMAND` can replace, such as with a
/// wrapper that passes `-F` for a test host.
fn program() -> String {
    std::env::var("REX_SSH_COMMAND").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "ssh".to_owned())
}

/// The program ssh runs to ask a question, and the socket it relays the
/// question over to the app that shows it.
struct Askpass {
    program: PathBuf,
    socket: PathBuf,
}

static ASKPASS: OnceLock<Askpass> = OnceLock::new();

/// The environment variable that tells a program ssh started as its askpass
/// where to relay the question.
pub const ASKPASS_SOCKET_ENV: &str = "REX_ASKPASS_SOCKET";
const ASKPASS_CONTEXT_ENV: &str = "REX_ASKPASS_CONTEXT";

tokio::task_local! {
    static ASKPASS_CONTEXT: String;
    static CONNECTION_PROMPTS: ConnectionPrompts;
}

/// Unlike one-shot probes, a control connection may need a new SSH forward
/// after the task that opened it has returned. Each setup has its own lifetime.
#[derive(Clone)]
pub struct ConnectionPrompts {
    prefix: String,
    active: tokio::sync::watch::Sender<Option<u64>>,
}

impl ConnectionPrompts {
    /// Questions carry `prefix:attempt`. The receiver names only the live attempt.
    pub fn new(prefix: String) -> (Self, tokio::sync::watch::Receiver<Option<u64>>) {
        let (active, receiver) = tokio::sync::watch::channel(None);
        (Self { prefix, active }, receiver)
    }

    pub async fn scope<T>(self, work: impl Future<Output = T>) -> T {
        CONNECTION_PROMPTS.scope(self, work).await
    }

    pub(crate) fn current() -> Option<Self> {
        CONNECTION_PROMPTS.try_with(Clone::clone).ok()
    }
}

struct PromptAttempt(ConnectionPrompts);

impl Drop for PromptAttempt {
    fn drop(&mut self) {
        // Killing ssh on timeout need not close a separately spawned askpass.
        self.0.active.send_replace(None);
    }
}

/// Tags questions so the UI can drop them when their originating request ends.
pub async fn with_askpass_context<T>(context: String, work: impl std::future::Future<Output = T>) -> T {
    ASKPASS_CONTEXT.scope(context, work).await
}

/// Lets ssh ask for passwords and passphrases: it runs `program` with the
/// question, which relays it over `socket` to the app (see [`ask`]).
pub fn set_askpass(program: PathBuf, socket: PathBuf) {
    let _ = ASKPASS.set(Askpass { program, socket });
}

/// The askpass side: sends ssh's `prompt` over the socket in
/// [`ASKPASS_SOCKET_ENV`] and returns the answer, or `None` when the user
/// cancelled or no app answered.
pub fn ask(prompt: &str) -> Option<String> {
    use std::io::{BufRead, BufReader, Write};
    let socket = std::env::var_os(ASKPASS_SOCKET_ENV)?;
    let mut stream = std::os::unix::net::UnixStream::connect(socket).ok()?;
    let context = std::env::var(ASKPASS_CONTEXT_ENV).ok();
    let request = serde_json::json!({"prompt": prompt, "context": context});
    writeln!(stream, "{request}").ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    let reply: serde_json::Value = serde_json::from_str(&line).ok()?;
    reply["answer"].as_str().map(str::to_owned)
}

/// The agent socket the user chose, over the inherited SSH_AUTH_SOCK.
static AGENT: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// Points ssh at the agent socket `path` for keys, or back at the agent in
/// SSH_AUTH_SOCK with `None`. An `IdentityAgent` in ssh's config still
/// wins, as it does over SSH_AUTH_SOCK in a terminal.
pub fn set_agent_socket(path: Option<PathBuf>) {
    *AGENT.write().unwrap_or_else(|e| e.into_inner()) = path;
}

fn agent_socket() -> Option<PathBuf> {
    AGENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether an SSH agent answers, and with how many keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    Keys(usize),
    /// It answers but holds no keys.
    Empty,
    /// The socket doesn't answer.
    Unreachable,
    /// No socket is chosen and SSH_AUTH_SOCK isn't set.
    NoAgent,
}

/// Asks the agent at `socket`, else the one in SSH_AUTH_SOCK, with
/// `ssh-add -l`.
pub async fn agent_status(socket: Option<&std::path::Path>) -> AgentStatus {
    let path = match socket {
        Some(p) => p.to_path_buf(),
        None => match std::env::var_os("SSH_AUTH_SOCK") {
            Some(p) if !p.is_empty() => PathBuf::from(p),
            _ => return AgentStatus::NoAgent,
        },
    };
    let out = Command::new("ssh-add")
        .arg("-l")
        .env("SSH_AUTH_SOCK", &path)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await;
    match out.map(|o| (o.status.code(), o.stdout)) {
        Ok((Some(0), stdout)) => {
            AgentStatus::Keys(String::from_utf8_lossy(&stdout).lines().filter(|l| !l.trim().is_empty()).count())
        }
        Ok((Some(1), _)) => AgentStatus::Empty,
        _ => AgentStatus::Unreachable,
    }
}

fn command(args: &[String]) -> Command {
    command_for(&program(), args)
}

fn command_for(program: &str, args: &[String]) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
    if let Some(agent) = agent_socket() {
        cmd.env("SSH_AUTH_SOCK", agent);
    }
    if let Some(a) = ASKPASS.get() {
        cmd.env("SSH_ASKPASS", &a.program).env("SSH_ASKPASS_REQUIRE", "force").env(ASKPASS_SOCKET_ENV, &a.socket);
        if ASKPASS_CONTEXT
            .try_with(|context| {
                cmd.env(ASKPASS_CONTEXT_ENV, context);
            })
            .is_err()
        {
            cmd.env_remove(ASKPASS_CONTEXT_ENV);
        }
    }
    // ssh gets SIGTERM when the thread that started it ends, however it
    // ends. The app starts forwards from its runtime's worker threads,
    // which live as long as it does, so no forward outlives the app.
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    cmd
}

fn failed(t: &SshTarget, err: std::io::Error) -> anyhow::Error {
    let problem =
        if err.kind() == std::io::ErrorKind::NotFound { SshProblem::NoSsh } else { SshProblem::Other(err.to_string()) };
    t.error(problem).into()
}

/// Prints the login user's runtime directory. Only single quotes, which
/// every common shell passes through untouched.
const REMOTE_RUNTIME_DIR: &str = r#"sh -c 'printf %s "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"'"#;

/// The server's socket on the host: the one the address names, else
/// `rex/server.sock` in the login user's runtime directory.
fn runtime_lookup_args(t: &SshTarget) -> Vec<String> {
    let mut args = t.base_args();
    // ssh hands the command to the login shell, which may not be POSIX,
    // such as fish; sh runs the part that needs POSIX syntax.
    args.extend(["--".into(), t.dest.clone(), REMOTE_RUNTIME_DIR.into()]);
    args
}

async fn remote_socket(t: &SshTarget) -> Result<String> {
    if let Some(s) = &t.socket {
        return Ok(s.clone());
    }
    let out = tokio::time::timeout(SETUP_TIMEOUT, command(&runtime_lookup_args(t)).output())
        .await
        .map_err(|_| t.error(SshProblem::TimedOut))?
        .map_err(|e| failed(t, e))?;
    if !out.status.success() {
        let problem = classify(&String::from_utf8_lossy(&out.stderr));
        return Err(t.error(problem).into());
    }
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !dir.starts_with('/') {
        bail!("{}: couldn't find the runtime directory to look for the Rex server in", t.name());
    }
    Ok(format!("{dir}/rex/server.sock"))
}

struct Tunnel {
    child: tokio::process::Child,
    local: PathBuf,
}

/// One slot per address, each with its own lock, so setting up a slow
/// host's forward doesn't hold up connections to the others.
type Slot = std::sync::Arc<Mutex<Option<Tunnel>>>;

fn tunnels() -> &'static std::sync::Mutex<HashMap<String, Slot>> {
    static TUNNELS: OnceLock<std::sync::Mutex<HashMap<String, Slot>>> = OnceLock::new();
    TUNNELS.get_or_init(Default::default)
}

fn slot(address: &str) -> Slot {
    let mut map = tunnels().lock().unwrap_or_else(|e| e.into_inner());
    map.entry(address.to_owned()).or_default().clone()
}

/// Looks up a ready app-owned forward without starting SSH or waiting for setup.
pub fn existing_local_socket(address: &str) -> Option<PathBuf> {
    let slot = tunnels().lock().unwrap_or_else(|e| e.into_inner()).get(address.trim()).cloned()?;
    let mut held = slot.try_lock().ok()?;
    let tunnel = held.as_mut()?;
    use std::os::unix::fs::FileTypeExt;
    (matches!(tunnel.child.try_wait(), Ok(None))
        && std::fs::metadata(&tunnel.local).is_ok_and(|metadata| metadata.file_type().is_socket()))
    .then(|| tunnel.local.clone())
}

/// The directory for this user's forward and askpass sockets, made if it
/// doesn't exist, with stale sockets swept.
///
/// Another user who could change the directory could reach the sockets, or
/// swap it for a link so the sweep deletes files elsewhere. So it is a real
/// directory owned by this user with mode 0700, in a parent that only this
/// user can write to. The runtime directory comes first. Without a usable
/// one, the state directory takes its place: it is per user, unlike `/tmp`.
pub fn socket_dir() -> Result<PathBuf> {
    // SAFETY: geteuid has no preconditions and can't fail.
    let uid = unsafe { libc::geteuid() };
    let env = |key| std::env::var_os(key).map(PathBuf::from).filter(|p| p.is_absolute());
    let mut refusals = Vec::new();
    for (dir, make_parent) in socket_dirs(env("XDG_RUNTIME_DIR"), uid, env("XDG_STATE_HOME"), env("HOME")) {
        match prepare_socket_dir(&dir, make_parent, uid) {
            Ok(()) => return Ok(dir),
            Err(e) => refusals.push(format!("{}: {e:#}", dir.display())),
        }
    }
    bail!("couldn't find a private directory for SSH sockets ({})", refusals.join("; "))
}

/// Where the socket directory may go, in order of preference, and whether
/// its parent may be created.
fn socket_dirs(
    runtime: Option<PathBuf>,
    uid: u32,
    state: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Vec<(PathBuf, bool)> {
    let state = state.or_else(|| Some(home?.join(".local/state")));
    let mut dirs: Vec<(PathBuf, bool)> = runtime.map(|dir| (dir.join("rex-gui-ssh"), false)).into_iter().collect();
    let run_user = (PathBuf::from(format!("/run/user/{uid}/rex-gui-ssh")), false);
    if !dirs.contains(&run_user) {
        dirs.push(run_user);
    }
    dirs.extend(state.map(|dir| (dir.join("rex-ox/ssh"), true)));
    dirs
}

/// `sockaddr_un` holds 108 bytes on Linux, including the closing NUL.
const SOCKET_PATH_MAX: usize = 107;
/// The longest name [`local_path`] gives a socket.
const LONGEST_SOCKET_NAME: &str = "4294967295-ffffffffffffffff.sock";

/// Makes `dir` if needed, checks that only `uid` can change it or what it
/// holds, and sweeps it. Nothing here follows a link at `dir` or its parent.
fn prepare_socket_dir(dir: &std::path::Path, make_parent: bool, uid: u32) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    if dir.as_os_str().len() + 1 + LONGEST_SOCKET_NAME.len() > SOCKET_PATH_MAX {
        bail!("the path is too long for a socket in it");
    }
    let parent = dir.parent().context("no parent directory")?;
    if make_parent {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    }
    let meta = std::fs::symlink_metadata(parent)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
        bail!("{} is not a directory that only this user can change", parent.display());
    }
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
        bail!("not a directory owned by this user with mode 0700");
    }
    sweep(dir);
    Ok(())
}

fn local_path() -> Result<PathBuf> {
    let dir = socket_dir()?;
    // A replacement must not reuse a socket name while another task is
    // closing the old forward, or look identical to passive consumers.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    Ok(dir.join(format!("{}-{id:016x}.sock", std::process::id())))
}

/// Compare two forwards created by this process without locking their slots.
pub fn older_forward(candidate: &std::path::Path, previous: &std::path::Path) -> bool {
    let generation = |path: &std::path::Path| {
        let (pid, id) = path.file_stem()?.to_str()?.split_once('-')?;
        if pid.parse::<u32>().ok()? != std::process::id() {
            return None;
        }
        u64::from_str_radix(id, 16).ok()
    };
    matches!((generation(candidate), generation(previous)), (Some(a), Some(b)) if a < b)
}

/// Removes sockets left by processes that have ended: ssh doesn't remove
/// its end of a forward when it exits. Each name starts with the pid of
/// the process that made it.
fn sweep(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let pid = name.to_str().and_then(|n| n.split('-').next()).and_then(|p| p.parse::<u32>().ok());
        if pid.is_some_and(|p| !std::path::Path::new(&format!("/proc/{p}")).exists()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The local socket that reaches the server at `address`, starting the
/// forward if it isn't running. Connections share one forward per address.
pub async fn local_socket(address: &str, t: &SshTarget) -> Result<PathBuf> {
    let slot = slot(address);
    let mut held = slot.lock().await;
    if let Some(tun) = held.as_mut() {
        if matches!(tun.child.try_wait(), Ok(None)) && tun.local.exists() {
            return Ok(tun.local.clone());
        }
        let _ = std::fs::remove_file(&tun.local);
        *held = None;
    }
    let forward = start_forward(t);
    let tunnel = if let Some(route) = ConnectionPrompts::current() {
        // The address lock serializes setup, including automatic reconnects.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let context = format!("{}:{id}", route.prefix);
        route.active.send_replace(Some(id));
        let _attempt = PromptAttempt(route);
        with_askpass_context(context, forward).await?
    } else {
        forward.await?
    };
    let local = tunnel.local.clone();
    *held = Some(tunnel);
    Ok(local)
}

async fn start_forward(t: &SshTarget) -> Result<Tunnel> {
    let remote = remote_socket(t).await?;
    let local = local_path()?;
    let _ = std::fs::remove_file(&local);
    let args = t.forward_args(&local.to_string_lossy(), &remote);
    let mut child = command(&args).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| failed(t, e))?;
    let started = Instant::now();
    loop {
        if local.exists() {
            break;
        }
        if let Some(_status) = child.try_wait()? {
            let mut err = String::new();
            if let Some(mut s) = child.stderr.take() {
                let _ = s.read_to_string(&mut err).await;
            }
            return Err(t.error(classify(&err)).into());
        }
        if started.elapsed() > SETUP_TIMEOUT {
            return Err(t.error(SshProblem::TimedOut).into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // ssh keeps writing to stderr, such as when a channel can't open; a
    // pipe nobody reads would fill and stall it.
    if let Some(mut err) = child.stderr.take() {
        tokio::spawn(async move {
            let mut sink = tokio::io::sink();
            let _ = tokio::io::copy(&mut err, &mut sink).await;
        });
    }
    Ok(Tunnel { child, local })
}

/// Ends every forward but those for the addresses in `keep`, such as the
/// ones a window still shows after another switches hosts.
pub async fn close_others(keep: &[String]) {
    let gone: Vec<Slot> = {
        let mut map = tunnels().lock().unwrap_or_else(|e| e.into_inner());
        let addresses: Vec<String> = map.keys().filter(|a| !keep.contains(a)).cloned().collect();
        addresses.iter().filter_map(|a| map.remove(a)).collect()
    };
    for slot in gone {
        if let Some(mut tun) = slot.lock().await.take() {
            let _ = tun.child.kill().await;
            let _ = std::fs::remove_file(&tun.local);
        }
    }
}

/// A host key `ssh-keyscan` read, to show before trusting it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedKey {
    /// The `known_hosts` line, written as is on trust.
    pub line: String,
    /// Such as `SHA256:…`, as ssh shows it.
    pub fingerprint: String,
    /// Such as `ED25519`.
    pub kind: String,
}

/// The keys a host offers and where ssh would look for them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKeys {
    pub keys: Vec<ScannedKey>,
    pub known_hosts: PathBuf,
    resolved: Resolved,
}

/// What `ssh -G` resolves for the host: where to scan and where ssh reads
/// known keys from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Resolved {
    hostname: String,
    port: u16,
    known_hosts: PathBuf,
    known_hosts2: Option<PathBuf>,
    hash: bool,
}

fn parse_resolved(text: &str, (known_hosts, known_hosts2): (PathBuf, Option<PathBuf>)) -> Option<Resolved> {
    for key in [
        "hostkeyalias",
        "proxycommand",
        "proxyjump",
        "knownhostscommand",
        "checkhostip",
        "hostname",
        "port",
        "hashknownhosts",
    ] {
        if text
            .split('\n')
            .filter_map(|line| line.split_once(' '))
            .filter(|(name, _)| name.eq_ignore_ascii_case(key))
            .take(2)
            .count()
            > 1
        {
            return None;
        }
    }
    let field = |key: &str| {
        text.split('\n').find_map(|l| l.split_once(' ').filter(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v))
    };
    // keyscan connects directly and emits names for the actual endpoint. Don't
    // substitute those for a proxy route or a different known-hosts identity.
    if ["hostkeyalias", "proxycommand", "proxyjump", "knownhostscommand"]
        .iter()
        .any(|key| field(key).is_some_and(|v| !v.is_empty() && v != "none"))
        || field("checkhostip") == Some("yes")
    {
        return None;
    }
    Some(Resolved {
        hostname: field("hostname")?.to_owned(),
        port: field("port")?.parse().ok()?,
        known_hosts,
        known_hosts2,
        hash: field("hashknownhosts") == Some("yes"),
    })
}

fn review_known_hosts(files: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    use std::path::Path;

    if files.contains(['%', '$']) || files.chars().any(char::is_control) {
        return None;
    }
    let single = |file: &str| {
        let path = Path::new(file);
        (path.is_absolute() && path != Path::new("/dev/null") && !file.contains(char::is_whitespace))
            .then(|| path.to_owned())
    };
    if let Some((first, second)) = files.split_once(' ') {
        // Only consider the standard pair, and confirm its boundaries in the
        // strict probe: ssh -G flattens quoted paths into the same string.
        let first = single(first)?;
        let second = single(second)?;
        let dir = first.parent()?;
        (first.ends_with(".ssh/known_hosts") && second == dir.join("known_hosts2")).then_some((first, Some(second)))
    } else {
        Some((single(files)?, None))
    }
}

fn review_args(t: &SshTarget) -> Vec<String> {
    let mut args = vec!["-N".to_owned(), "-T".to_owned(), "-S".to_owned(), "none".to_owned()];
    for opt in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "UpdateHostKeys=no",
        "ControlMaster=no",
        "ControlPersist=no",
        "ConnectTimeout=10",
        "PreferredAuthentications=none",
        "PubkeyAuthentication=no",
        "PasswordAuthentication=no",
        "KbdInteractiveAuthentication=no",
        "HostbasedAuthentication=no",
        "GSSAPIAuthentication=no",
        "IgnoreUnknown=GSSAPIKeyExchange",
        "GSSAPIKeyExchange=no",
        "IdentityAgent=none",
        "ClearAllForwardings=yes",
        "Tunnel=no",
        "PermitLocalCommand=no",
        "ForkAfterAuthentication=no",
        "NoHostAuthenticationForLocalhost=no",
        "FingerprintHash=sha256",
        "LogLevel=DEBUG3",
    ] {
        args.extend(["-o".to_owned(), opt.to_owned()]);
    }
    if let Some(port) = t.port {
        args.extend(["-p".to_owned(), port.to_string()]);
    }
    args.extend(["--".to_owned(), t.dest.clone()]);
    args
}

async fn review_ssh(t: &SshTarget, args: &[String]) -> Result<std::process::Output> {
    tokio::time::timeout(SETUP_TIMEOUT, command(args).env("LC_ALL", "C").env("SSH_ASKPASS_REQUIRE", "never").output())
        .await
        .map_err(|_| t.error(SshProblem::TimedOut))?
        .map_err(|e| failed(t, e))
}

fn checked_review_config(dump: &str, without_file: &str) -> Option<Resolved> {
    // Check record boundaries against a dump with a fixed value. Expanding an
    // environment variable into a filename can insert a newline into ssh -G.
    let record = |text: &str| text.split('\n').filter(|line| line.starts_with("userknownhostsfile ")).take(2).count();
    if record(dump) != 1 || record(without_file) != 1 {
        return None;
    }
    let (before, after) = without_file.split_once("\nuserknownhostsfile none\n")?;
    let field = dump.strip_prefix(before)?.strip_suffix(after)?;
    let value = field.strip_prefix("\nuserknownhostsfile ")?.strip_suffix('\n')?;
    parse_resolved(dump, review_known_hosts(value)?)
}

async fn resolve_config(t: &SshTarget, args: &[String]) -> Result<Resolved> {
    // OpenSSH derives UpdateHostKeys from UserKnownHostsFile by default.
    // Pin it in both dumps so only the filename record can differ.
    let dump_args = |overrides: &[&str]| {
        ["-G", "-o", "UpdateHostKeys=no", "-o", "LogLevel=DEBUG3"]
            .into_iter()
            .chain(overrides.iter().copied())
            .map(str::to_owned)
            .chain(args.iter().cloned())
            .collect::<Vec<_>>()
    };
    let args = dump_args(&[]);
    let reference = dump_args(&["-o", "UserKnownHostsFile=none"]);
    let (out, without_file) = tokio::try_join!(review_ssh(t, &args), review_ssh(t, &reference))?;
    if out.status.success()
        && without_file.status.success()
        && let Ok(config) = std::str::from_utf8(&out.stdout)
        && let Ok(reference) = std::str::from_utf8(&without_file.stdout)
        && let Some(resolved) = checked_review_config(config, reference)
        && confirms_known_hosts_pair(&String::from_utf8_lossy(&out.stderr), &resolved)
    {
        return Ok(resolved);
    }
    bail!("Couldn't use this SSH configuration to review {}. Check the key with ssh in a terminal.", t.name());
}

async fn resolve_review(t: &SshTarget) -> Result<Resolved> {
    resolve_review_with(t, resolve_config).await
}

async fn resolve_review_with(
    t: &SshTarget,
    resolve: impl AsyncFn(&SshTarget, &[String]) -> Result<Resolved>,
) -> Result<Resolved> {
    let probe = review_args(t);
    // The forwarding socket names don't affect ssh -G. Match the real session
    // types and command, including the lookup when no remote socket was given.
    let forward = t.forward_args("/local.sock", t.socket.as_deref().unwrap_or("/remote.sock"));
    let (probe, forward) = tokio::try_join!(resolve(t, &probe), resolve(t, &forward))?;
    let lookup = if t.socket.is_none() { Some(resolve(t, &runtime_lookup_args(t)).await?) } else { None };
    if probe != forward || lookup.is_some_and(|lookup| lookup != forward) {
        bail!("SSH uses different configurations to reach {}. Check the key with ssh in a terminal.", t.name());
    }
    Ok(probe)
}

fn confirms_known_hosts_pair(stderr: &str, resolved: &Resolved) -> bool {
    let Some(second) = &resolved.known_hosts2 else { return true };
    let paths = stderr.lines().filter_map(|line| {
        line.strip_prefix("debug3: expanded UserKnownHostsFile '")?
            .strip_suffix('\'')?
            .rsplit_once("' -> '")
            .map(|(_, path)| std::path::Path::new(path))
    });
    paths.eq([resolved.known_hosts.as_path(), second.as_path()])
}

fn unknown_host_key(code: Option<i32>, stderr: &str) -> Option<(&str, &str)> {
    if code != Some(255)
        || classify(stderr) != SshProblem::UnknownHostKey
        || stderr.lines().any(|line| {
            line.starts_with("debug1: load_hostkeys: fopen ") && !line.ends_with(": No such file or directory")
        })
    {
        return None;
    }
    let mut offered = stderr.lines().filter_map(|line| line.strip_prefix("debug1: Server host key: "));
    let (algorithm, fingerprint) = offered.next()?.split_once(' ')?;
    (offered.next().is_none() && fingerprint.starts_with("SHA256:")).then_some((algorithm, fingerprint))
}

fn strict_probe_args(t: &SshTarget) -> Vec<String> {
    // CheckHostIP can append an IP entry even with strict checking. A
    // proxy or helper can invoke its own ssh with different options.
    let mut args: Vec<String> = ["CheckHostIP=no", "ProxyCommand=none", "ProxyJump=none", "KnownHostsCommand=none"]
        .into_iter()
        .flat_map(|opt| ["-o".to_owned(), opt.to_owned()])
        .collect();
    args.extend(review_args(t));
    args
}

async fn require_unknown_host_key(t: &SshTarget, keys: &[ScannedKey], resolved: &Resolved) -> Result<usize> {
    let out = review_ssh(t, &strict_probe_args(t)).await?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if let Some((algorithm, fingerprint)) = unknown_host_key(out.status.code(), &stderr)
        && confirms_known_hosts_pair(&stderr, resolved)
    {
        return keys
            .iter()
            .position(|key| key.fingerprint == fingerprint && key.line.split_whitespace().nth(1) == Some(algorithm))
            .ok_or_else(|| {
                anyhow!("{} didn't offer the same host key to ssh and ssh-keyscan. Check it in a terminal.", t.name())
            });
    }
    let problem = classify(&stderr);
    if matches!(
        problem,
        SshProblem::ChangedHostKey
            | SshProblem::RevokedHostKey
            | SshProblem::Unresolved
            | SshProblem::Refused
            | SshProblem::TimedOut
    ) {
        return Err(t.error(problem).into());
    }
    bail!("Couldn't confirm that {} has an unknown host key. Check it with ssh in a terminal.", t.name());
}

/// Reads `ssh-keygen -l` output: `256 SHA256:abc… host (ED25519)`.
fn parse_fingerprint(text: &str) -> Option<(String, String)> {
    let line = text.lines().next()?;
    let fp = line.split_whitespace().nth(1)?.to_owned();
    let kind = line.rsplit_once('(')?.1.trim_end_matches(')').to_owned();
    Some((fp, kind))
}

/// Reads the key from keyscan but only shows it if strict ssh rejected that
/// same key as unknown. Other keys offered by keyscan weren't checked.
pub async fn scan_host_keys(t: &SshTarget) -> Result<HostKeys> {
    let r = resolve_review(t).await?;
    let mut scan = Command::new("ssh-keyscan");
    if r.hash {
        scan.arg("-H");
    }
    scan.args(["-T", "5", "-p", &r.port.to_string(), "--", &r.hostname]).stdin(Stdio::null()).kill_on_drop(true);
    let out = scan.output().await.context("running ssh-keyscan")?;
    let lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect();
    let mut keys = Vec::new();
    for line in lines {
        let mut keygen = Command::new("ssh-keygen");
        keygen.args(["-l", "-E", "sha256", "-f", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
        let mut child = keygen.spawn().context("running ssh-keygen")?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            stdin.write_all(format!("{line}\n").as_bytes()).await?;
        }
        let out = child.wait_with_output().await?;
        if let Some((fingerprint, kind)) = parse_fingerprint(&String::from_utf8_lossy(&out.stdout)) {
            keys.push(ScannedKey { line, fingerprint, kind });
        }
    }
    if keys.is_empty() {
        bail!("{} didn't offer any host keys to check", t.name());
    }
    let checked = require_unknown_host_key(t, &keys, &r).await?;
    Ok(HostKeys { keys: vec![keys.swap_remove(checked)], known_hosts: r.known_hosts.clone(), resolved: r })
}

/// The displayed key, confirmed still unknown after the user clicked Trust.
pub struct CheckedHostKeys {
    key: ScannedKey,
    known_hosts: PathBuf,
}

pub async fn recheck_host_keys(t: &SshTarget, mut keys: HostKeys) -> Result<CheckedHostKeys> {
    if resolve_review(t).await? != keys.resolved {
        bail!("The SSH configuration for {} changed. Review the key again.", t.name());
    }
    let checked = require_unknown_host_key(t, &keys.keys, &keys.resolved).await?;
    Ok(CheckedHostKeys { key: keys.keys.swap_remove(checked), known_hosts: keys.resolved.known_hosts })
}

/// Adds only the key shown. The caller must still check that the form hasn't
/// changed or been cancelled while the recheck was running.
pub fn trust(checked: CheckedHostKeys) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    if let Some(dir) = checked.known_hosts.parent()
        && !dir.exists()
    {
        std::fs::create_dir_all(dir)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&checked.known_hosts)
        .with_context(|| format!("opening {}", checked.known_hosts.display()))?;
    writeln!(f, "{}", checked.key.line)?;
    Ok(())
}

/// No Rex server answered through a working forward: most often there's no
/// server at that socket. It is the context of the connection error, so a
/// client can tell this case apart with `downcast_ref`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoServer {
    host: String,
    socket: Option<String>,
}

impl NoServer {
    /// Whether the address named no socket, so the server was looked for at
    /// the login user's default socket.
    pub fn at_default_socket(&self) -> bool {
        self.socket.is_none()
    }

    /// The host as messages name it.
    pub fn host(&self) -> &str {
        &self.host
    }
}

/// What a client that can start a server on the host suggests instead of a
/// terminal, such as a settings page. Unset, the message names only the
/// `rex server start` command.
static NO_SERVER_HINT: OnceLock<&'static str> = OnceLock::new();

/// Sets the first suggestion in [`NoServer`]'s message for an address
/// without a socket, such as "Start it from Settings > Server".
pub fn set_no_server_hint(hint: &'static str) {
    let _ = NO_SERVER_HINT.set(hint);
}

impl fmt::Display for NoServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host = &self.host;
        match (&self.socket, NO_SERVER_HINT.get()) {
            (Some(at), _) => {
                write!(f, "No Rex server answered at {at} on {host}. Start one there with rex server start.")
            }
            (None, Some(hint)) => write!(
                f,
                "No Rex server answered at its default socket on {host}. {hint}, or run rex server start there."
            ),
            (None, None) => write!(
                f,
                "No Rex server answered at its default socket on {host}. Start one there with rex server start."
            ),
        }
    }
}

/// Explains a connection through a working forward that the server never
/// answered.
pub fn no_server(t: &SshTarget, err: anyhow::Error) -> anyhow::Error {
    err.context(NoServer { host: t.name().to_owned(), socket: t.socket.clone() })
}

/// What a fixed command left behind.
#[derive(Debug)]
pub struct FixedOutput {
    /// Standard output, up to the limit given to [`run_fixed`].
    pub stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// `None` when ssh was stopped at the time limit.
    pub status: Option<std::process::ExitStatus>,
}

impl FixedOutput {
    /// ssh's own failure, read from its exit status 255 or the time limit.
    /// ssh also exits 255 when the remote command does or dies from a signal,
    /// so a command whose status matters should print it instead.
    pub fn ssh_error(&self, t: &SshTarget) -> Option<SshError> {
        match self.status {
            None => Some(t.error(SshProblem::TimedOut)),
            Some(status) if status.code() == Some(255) => {
                Some(t.error(classify(&String::from_utf8_lossy(&self.stderr))))
            }
            Some(_) => None,
        }
    }
}

/// Options for a fixed command's login that the user's ssh config must not
/// change: no forwards to collide with or leave behind, no terminal, no
/// agent or display for the command to inherit, and no configured remote
/// command, which ssh refuses beside a command-line one. The login may
/// reuse a running connection master but never becomes one, so its options
/// don't outlive it in the user's other sessions.
const FIXED_OPTIONS: [&str; 12] = [
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "RequestTTY=no",
    "-o",
    "ForwardAgent=no",
    "-o",
    "ForwardX11=no",
    "-o",
    "RemoteCommand=none",
    "-o",
    "ControlMaster=no",
];

/// Runs `command` on the host in a new ssh login with the forward's options
/// and known hosts, with `input` on its standard input. It may ask for a
/// password or passphrase as the forward does. The command is fixed text:
/// values travel on standard input, never in the command line, which the
/// login shell parses. Output is read as it arrives, up to `limit` bytes of
/// each stream, so what the command printed before ssh was stopped at
/// `within` is kept. An error here means ssh didn't run; see
/// [`FixedOutput::ssh_error`] for ssh's own failures.
pub async fn run_fixed(
    t: &SshTarget,
    command: &'static str,
    input: &[u8],
    within: Duration,
    limit: usize,
) -> Result<FixedOutput> {
    run_fixed_with(&program(), t, command, input, within, limit).await
}

async fn read_capped(stream: Option<impl tokio::io::AsyncRead + Unpin>, buf: &mut Vec<u8>, limit: usize) {
    let Some(mut stream) = stream else { return };
    let mut chunk = [0u8; 4096];
    // Keep draining past the limit so the command never blocks on a full pipe.
    while let Ok(n) = stream.read(&mut chunk).await
        && n > 0
    {
        let room = limit.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..n.min(room)]);
    }
}

async fn run_fixed_with(
    program: &str,
    t: &SshTarget,
    command: &'static str,
    input: &[u8],
    within: Duration,
    limit: usize,
) -> Result<FixedOutput> {
    use tokio::io::AsyncWriteExt;
    let mut args: Vec<String> = FIXED_OPTIONS.iter().map(|s| (*s).to_owned()).collect();
    args.extend(t.base_args());
    args.extend(["--".into(), t.dest.clone(), command.into()]);
    let mut child = command_for(program, &args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(t, e))?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let write = async {
        if let Some(mut stdin) = stdin {
            // The command may exit without reading; that is its answer.
            let _ = stdin.write_all(input).await;
        }
    };
    let run = async {
        tokio::join!(write, read_capped(stdout, &mut out, limit), read_capped(stderr, &mut err, limit));
        child.wait().await
    };
    let result = tokio::time::timeout(within, run).await;
    let status = match result {
        Ok(status) => Some(status.map_err(|e| failed(t, e))?),
        Err(_) => {
            let _ = child.start_kill();
            None
        }
    };
    Ok(FixedOutput { stdout: out, stderr: err, status })
}

#[cfg(test)]
mod tests;
