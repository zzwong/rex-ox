//! Add Host discovery reads local Tailscale status. It never contacts a peer.

use std::{
    ffi::OsStr,
    fmt,
    io::{self, Read},
    net::IpAddr,
    os::fd::AsFd,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use serde_json::Value;

const CLI_TIMEOUT: Duration = Duration::from_secs(3);
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
const IDLE_WAIT: Duration = Duration::from_millis(2);

#[derive(Clone, Debug)]
pub(crate) enum TailnetList {
    Loading,
    Ready(Vec<TailnetPeer>),
    Unavailable(TailnetUnavailable),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TailnetUnavailable {
    MissingCli,
    SignedOut,
    NotRunning,
    Unreadable,
    NoPeers,
    TimedOut,
    OutputTooLarge,
}

impl TailnetUnavailable {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::MissingCli => "Tailscale CLI not found.",
            Self::SignedOut => "Sign in to Tailscale to see your tailnet machines.",
            Self::NotRunning => "Tailscale isn't running or couldn't be reached.",
            Self::Unreadable => "Couldn't read Tailscale status.",
            Self::NoPeers => "No other machines are on this tailnet.",
            Self::TimedOut => "Tailscale status timed out.",
            Self::OutputTooLarge => "Tailscale status output was too large.",
        }
    }
}

#[derive(Clone)]
pub(crate) struct TailnetPeer {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) online: bool,
    dns_name: Option<String>,
    ips: Vec<IpAddr>,
}

impl fmt::Debug for TailnetPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TailnetPeer").field("online", &self.online).finish_non_exhaustive()
    }
}

impl TailnetPeer {
    pub(crate) fn address(&self) -> Option<String> {
        self.dns_name
            .clone()
            .or_else(|| self.ips.iter().find(|ip| ip.is_ipv4()).map(ToString::to_string))
            .or_else(|| self.ips.iter().find(|ip| ip.is_ipv6()).map(|ip| format!("[{ip}]")))
    }

    pub(crate) fn matches_host(&self, address: &str) -> bool {
        let Some(host) = rex_core::server::host_part(address) else { return false };
        self.dns_name.as_ref().is_some_and(|dns| dns.eq_ignore_ascii_case(without_trailing_dot(&host)))
            || host.parse::<IpAddr>().is_ok_and(|ip| self.ips.contains(&ip))
    }
}

/// The add surface owns the request. Leaving it stops queued or running CLI work.
#[derive(Default)]
pub(crate) struct TailnetRequest(Arc<AtomicBool>);

impl Drop for TailnetRequest {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_LIST: std::cell::RefCell<Option<TailnetList>> = const { std::cell::RefCell::new(None) };
}

impl TailnetRequest {
    pub(crate) fn work(&self) -> impl FnOnce() -> Option<TailnetList> + Send + use<> {
        let cancelled = self.0.clone();
        #[cfg(test)]
        let fixture = TEST_LIST.with_borrow(Clone::clone);
        move || {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            #[cfg(test)]
            if fixture.is_some() {
                return fixture;
            }
            let list = load_with_cancel("tailscale", CLI_TIMEOUT, &cancelled);
            (!cancelled.load(Ordering::Relaxed)).then_some(list)
        }
    }
}

fn load_with_cancel(program: impl AsRef<OsStr>, timeout: Duration, cancelled: &AtomicBool) -> TailnetList {
    let result =
        cli_output(program, timeout, cancelled).and_then(|(status, stdout)| parse_status(&stdout, status.success()));
    match result {
        Ok(peers) => TailnetList::Ready(peers),
        Err(reason) => TailnetList::Unavailable(reason),
    }
}

fn cli_output(
    program: impl AsRef<OsStr>,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<(ExitStatus, Vec<u8>), TailnetUnavailable> {
    let deadline = Instant::now() + timeout;
    let mut child = Command::new(program)
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => TailnetUnavailable::MissingCli,
            _ => TailnetUnavailable::Unreadable,
        })?;
    let stdout = child.stdout.take().expect("piped stdout");
    capture_status(&mut child, stdout, deadline, cancelled)
}

fn capture_status(
    child: &mut Child,
    stdout: impl Read + AsFd,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(ExitStatus, Vec<u8>), TailnetUnavailable> {
    let result = read_status(child, stdout, deadline, cancelled);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn read_status(
    child: &mut Child,
    mut stdout: impl Read + AsFd,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(ExitStatus, Vec<u8>), TailnetUnavailable> {
    use TailnetUnavailable::{OutputTooLarge, TimedOut, Unreadable};

    // A descendant can hold stdout open after the CLI exits. Never wait on a blocking read.
    let flags = fcntl_getfl(&stdout).map_err(|_| Unreadable)?;
    fcntl_setfl(&stdout, flags | OFlags::NONBLOCK).map_err(|_| Unreadable)?;
    let mut output = Vec::new();
    let mut buf = [0; 8192];
    loop {
        // Cancelled work uses the same kill-and-reap path but isn't published.
        if cancelled.load(Ordering::Relaxed) || Instant::now() >= deadline {
            return Err(TimedOut);
        }
        let remaining = OUTPUT_LIMIT - output.len();
        let read_len = buf.len().min(remaining + 1);
        match stdout.read(&mut buf[..read_len]) {
            Ok(0) => {
                if let Some(status) = child.try_wait().map_err(|_| Unreadable)? {
                    return Ok((status, output));
                }
            }
            Ok(n) if n > remaining => return Err(OutputTooLarge),
            Ok(n) => {
                output.extend_from_slice(&buf[..n]);
                continue;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return Err(Unreadable),
        }
        thread::sleep(IDLE_WAIT.min(deadline.saturating_duration_since(Instant::now())));
    }
}

fn parse_status(output: &[u8], success: bool) -> Result<Vec<TailnetPeer>, TailnetUnavailable> {
    use TailnetUnavailable::{NoPeers, NotRunning, SignedOut, Unreadable};

    // The CLI can report an unavailable local daemon only on stderr.
    if output.is_empty() && !success {
        return Err(NotRunning);
    }
    let status: Value = serde_json::from_slice(output).map_err(|_| Unreadable)?;
    match status["BackendState"].as_str() {
        Some("NeedsLogin") => return Err(SignedOut),
        Some("Running") if success => {}
        Some(state) if !state.is_empty() && state != "Running" => return Err(NotRunning),
        _ => return Err(Unreadable),
    }
    let mut peers: Vec<_> = match status.get("Peer") {
        None | Some(Value::Null) => return Err(NoPeers),
        Some(Value::Object(peers)) => {
            peers.iter().filter(|(_, peer)| peer.is_object()).map(|(id, peer)| parse_peer(id.clone(), peer)).collect()
        }
        _ => return Err(Unreadable),
    };
    if peers.is_empty() {
        return Err(NoPeers);
    }
    peers.sort_by_cached_key(|peer| (!peer.online, peer.name.to_lowercase(), peer.id.clone()));
    Ok(peers)
}

fn parse_peer(id: String, peer: &Value) -> TailnetPeer {
    let dns_name = peer["DNSName"].as_str().map(str::trim).map(without_trailing_dot).filter(|s| valid_dns_name(s));
    let name = peer["HostName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| dns_name.and_then(|dns| dns.split('.').next()))
        .unwrap_or("Unnamed machine");
    TailnetPeer {
        id: peer["ID"].as_str().filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or(id),
        name: name.to_owned(),
        online: peer["Online"].as_bool().unwrap_or(false),
        dns_name: dns_name.map(str::to_owned),
        ips: peer["TailscaleIPs"]
            .as_array()
            .map(|ips| ips.iter().filter_map(Value::as_str).filter_map(|s| s.parse().ok()).collect())
            .unwrap_or_default(),
    }
}

fn valid_dns_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn without_trailing_dot(s: &str) -> &str {
    s.strip_suffix('.').unwrap_or(s)
}

#[cfg(test)]
pub(crate) fn test_list(json: &str) -> TailnetList {
    TailnetList::Ready(parse_status(json.as_bytes(), true).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const FIXTURE: &[u8] = br#"{
        "BackendState": "Running",
        "Self": {"HostName": "local", "DNSName": "local.example.test.", "Online": true},
        "Peer": {
            "nodekey:z": {"HostName": "zinc", "DNSName": "zinc.example.test.", "Online": true},
            "nodekey:a": {"ID": "device-1", "HostName": "Studio", "DNSName": "studio.example.test.", "Online": true,
                          "TailscaleIPs": ["fd7a::1", "127.0.0.2"]},
            "nodekey:b": {"HostName": "Studio", "Online": true,
                          "TailscaleIPs": ["fd7a::2", "127.0.0.3", "127.0.0.4"]},
            "nodekey:c": {"HostName": "archive", "Online": false, "TailscaleIPs": ["fd7a::3"]},
            "nodekey:d": {"HostName": "spare", "DNSName": "", "TailscaleIPs": ["not-an-ip"]}
        }
    }"#;

    #[test]
    fn lists_only_peers_sorted_by_online_and_name_without_collapsing_duplicate_names() {
        let peers = parse_status(FIXTURE, true).unwrap();
        let [studio, other, zinc, archive, spare] = peers.as_slice() else { panic!("expected five peers") };
        assert_eq!(studio.name, "Studio");
        assert_eq!(studio.name, other.name);
        assert_eq!(studio.id, "device-1");
        assert_eq!(other.id, "nodekey:b");
        assert_eq!(zinc.name, "zinc");
        assert_eq!(archive.name, "archive");
        assert!(studio.online && other.online && zinc.online);
        assert!(!archive.online && !spare.online);
        assert_eq!(studio.address().as_deref(), Some("studio.example.test"));
        assert_eq!(other.address().as_deref(), Some("127.0.0.3"));
        assert_eq!(archive.address().as_deref(), Some("[fd7a::3]"));
        assert_eq!(spare.address(), None);
    }

    #[test]
    fn rejects_an_endpoint_or_path_instead_of_a_dns_name() {
        for dns in ["ssh://host.test", "/run/rex.sock", "host.test:7297", "host..test", "-host.test"] {
            let peer = parse_peer("peer".into(), &serde_json::json!({"DNSName": dns, "TailscaleIPs": ["127.0.0.1"]}));
            assert_eq!(peer.address().as_deref(), Some("127.0.0.1"));
        }
    }

    #[test]
    fn matches_full_saved_addresses_by_dns_or_any_peer_ip() {
        let peers = parse_status(FIXTURE, true).unwrap();
        let studio = &peers[0];
        for address in [
            "studio.example.test",
            " https://STUDIO.EXAMPLE.TEST.:8443/ ",
            "ssh://operator@studio.example.test:2222/run/rex.sock",
            "http://127.0.0.2:8080",
            "wss://[fd7a:0:0:0:0:0:0:1]:443",
            "ssh://operator@[fd7a::1]:2222/run/rex.sock",
        ] {
            assert!(studio.matches_host(address), "{address}");
        }
        assert!(peers[1].matches_host("ssh://127.0.0.4"));
        for address in [
            "Studio",
            "https://studio.example.test:not-a-port",
            "https://studio.example.test/path",
            "ftp://studio.example.test",
            "unix:///studio.example.test",
            "ssh://studio.example.test@other.example.test",
            "127.0.0.3",
        ] {
            assert!(!studio.matches_host(address), "{address}");
        }
    }

    #[test]
    fn distinguishes_empty_signed_out_stopped_and_unreadable_status() {
        use TailnetUnavailable::*;
        for (output, success, reason) in [
            (r#"{"BackendState":"Running","Peer":{}}"#, true, NoPeers),
            (r#"{"BackendState":"Running","Peer":null}"#, true, NoPeers),
            (r#"{"BackendState":"Running"}"#, true, NoPeers),
            (r#"{"BackendState":"NeedsLogin"}"#, false, SignedOut),
            (r#"{"BackendState":"Stopped"}"#, true, NotRunning),
            ("", false, NotRunning),
            ("not json", true, Unreadable),
            ("{}", true, Unreadable),
            (r#"{"BackendState":"Running","Peer":[]}"#, true, Unreadable),
        ] {
            assert_eq!(parse_status(output.as_bytes(), success).unwrap_err(), reason);
        }
    }

    fn load_fake_cli(script: &str, timeout: Duration) -> TailnetList {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("tailscale");
        std::fs::write(&fake, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        // A child forked by another test thread while the script was being written holds a write
        // descriptor until it execs, and exec of the script fails with ETXTBSY meanwhile.
        let mut list = load_with_cancel(&fake, timeout, &AtomicBool::new(false));
        for _ in 0..20 {
            if !matches!(list, TailnetList::Unavailable(TailnetUnavailable::Unreadable)) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
            list = load_with_cancel(&fake, timeout, &AtomicBool::new(false));
        }
        list
    }

    #[test]
    fn reads_status_from_the_cli_with_no_stdin() {
        let list = load_fake_cli(
            r#"
            [ "$#" -eq 2 ] && [ "$1" = status ] && [ "$2" = --json ] || exit 1
            if read -r line; then exit 1; fi
            printf '%s' '{"BackendState":"Running","Peer":{"nodekey:a":{"HostName":"studio"}}}'
            printf '%s' 'not json' >&2
            "#,
            CLI_TIMEOUT,
        );
        assert!(matches!(list, TailnetList::Ready(peers) if peers.len() == 1 && peers[0].name == "studio"));
    }

    #[test]
    fn missing_cli_timeout_oversize_and_bad_json_leave_discovery_unavailable() {
        use TailnetUnavailable::*;
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            load_with_cancel(dir.path().join("missing"), CLI_TIMEOUT, &AtomicBool::new(false)),
            TailnetList::Unavailable(MissingCli)
        ));
        assert!(matches!(
            load_fake_cli("exec sleep 30", Duration::from_millis(100)),
            TailnetList::Unavailable(TimedOut)
        ));
        assert!(matches!(
            load_fake_cli(&format!("exec head -c {} /dev/zero", OUTPUT_LIMIT + 1), CLI_TIMEOUT),
            TailnetList::Unavailable(OutputTooLarge)
        ));
        assert!(matches!(load_fake_cli("echo not-json", CLI_TIMEOUT), TailnetList::Unavailable(Unreadable)));
    }

    #[test]
    fn leaving_an_add_surface_cancels_queued_and_running_work() {
        let request = TailnetRequest::default();
        let queued = request.work();
        let cancelled = request.0.clone();
        let mut child = Command::new("sleep").arg("30").stdout(Stdio::piped()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        drop(request);
        assert!(queued().is_none());
        assert!(capture_status(&mut child, stdout, Instant::now() + CLI_TIMEOUT, &cancelled).is_err());
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn deadline_holds_when_another_writer_keeps_stdout_open() {
        let (reader, writer) = io::pipe().unwrap();
        let mut child = Command::new("true").stdout(writer.try_clone().unwrap()).spawn().unwrap();
        assert!(child.wait().unwrap().success());
        // Keep a writer alive like an inherited stdout, but release it eventually if the read blocks.
        let (release, hold) = std::sync::mpsc::channel();
        let holder = thread::spawn(move || {
            let released = hold.recv_timeout(CLI_TIMEOUT).is_ok();
            drop(writer);
            released
        });
        let result =
            capture_status(&mut child, reader, Instant::now() + Duration::from_millis(100), &AtomicBool::new(false));
        let _ = release.send(());
        assert!(holder.join().unwrap(), "stdout read blocked past its deadline");
        assert_eq!(result.unwrap_err(), TailnetUnavailable::TimedOut);
    }
}
