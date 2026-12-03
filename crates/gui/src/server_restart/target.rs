//! Read-only identity checks for direct and socket-activated Rex services.

use std::{collections::HashMap, fs, process::Output};

use rex_core::control::Control;
use serde_json::{Value, json};
use tokio::{process::Command, time::timeout};

use super::{CHECK_WITHIN, Peer, systemctl, unix_peer};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub(super) peer: Peer,
    process: ServerProcess,
    unit: String,
    unit_cgroup: String,
    accepted_inode: Option<u32>,
    window: WindowEffect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowEffect {
    Outside,
    Closes,
    MayClose,
}

impl WindowEffect {
    fn from_unit(inside: bool, kill_mode: Option<&str>, send_sigkill: Option<&str>) -> Self {
        if !inside {
            Self::Outside
        } else if matches!(kill_mode, Some("mixed" | "control-group")) && send_sigkill == Some("yes") {
            Self::Closes
        } else {
            Self::MayClose
        }
    }
}

impl Target {
    pub(crate) fn unit(&self) -> &str {
        &self.unit
    }

    pub(crate) fn warning(&self) -> String {
        let restore = match self.process.restore {
            Some(true) => {
                "With the current restore setting, saved sessions and tabs reopen with new shells and Program Resume can relaunch eligible programs."
            }
            Some(false) => "With the current restore setting, sessions won't reopen.",
            None => "Could not determine whether sessions will reopen.",
        };
        let window = match self.window {
            WindowEffect::Outside => "",
            WindowEffect::Closes => " This window closes too.",
            WindowEffect::MayClose => " This window runs inside Rex and may close too.",
        };
        format!(
            "All processes running in Rex will be stopped. Anything you have running in your sessions will be lost. {restore}{window}"
        )
    }

    pub(super) fn confirmed_by(&self, checked: Option<&Self>) -> bool {
        checked == Some(self)
    }

    pub(super) fn still_current(&self) -> bool {
        ServerProcess::read(self.process.pid).as_ref() == Some(&self.process)
            && window_inside(&self.unit_cgroup) == Some(self.window != WindowEffect::Outside)
            && self.accepted_inode.is_none_or(|inode| unix_peer::process_owns_socket(self.process.pid, inode))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ServerProcess {
    pid: u32,
    started: u64,
    cgroup: String,
    restore: Option<bool>,
}

impl ServerProcess {
    fn read(pid: u32) -> Option<Self> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The parenthesized comm can contain spaces and parentheses. The first
        // field after it is field 3; process start time is field 22.
        let started = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
        let cgroup = systemd_cgroup(&fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?)?.to_owned();
        let cmdline = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        // A forwarder whose PID happens to match the one the remote server
        // reports must not be offered for restart, so only a `server run`
        // process counts.
        if !is_server_run(&cmdline) {
            return None;
        }
        let restore = restore_setting(&cmdline);
        Some(Self { pid, started, cgroup, restore })
    }
}

fn is_server_run(cmdline: &[u8]) -> bool {
    let mut args = cmdline.strip_suffix(b"\0").unwrap_or(cmdline).split(|&byte| byte == 0).skip(1);
    args.next() == Some(b"server") && args.next() == Some(b"run")
}

fn restore_setting(cmdline: &[u8]) -> Option<bool> {
    // server.status does not expose restore. The foreground server defaults
    // to saving/restoring sessions; only interpret the known `server run` form.
    let mut args = cmdline.strip_suffix(b"\0").unwrap_or(cmdline).split(|&byte| byte == 0).skip(1);
    if args.next()? != b"server" || args.next()? != b"run" {
        return None;
    }
    let mut restore = true;
    let mut previous_may_take_value = false;
    for arg in args {
        if arg == b"--" {
            break;
        }
        if arg == b"--restore" || arg.starts_with(b"--restore=") {
            if previous_may_take_value {
                return None;
            }
            restore = match arg.strip_prefix(b"--restore=") {
                None | Some(b"true" | b"True" | b"TRUE" | b"t" | b"T" | b"1") => true,
                Some(b"false" | b"False" | b"FALSE" | b"f" | b"F" | b"0") => false,
                _ => return None,
            };
            previous_may_take_value = false;
        } else {
            previous_may_take_value = arg.starts_with(b"-")
                && !arg.contains(&b'=')
                && !matches!(
                    arg,
                    b"--exit-empty" | b"--no-fs" | b"--tailscale" | b"--block-plugin-reload" | b"-v" | b"--verbose"
                );
        }
    }
    Some(restore)
}

/// Use systemd's named controller on hybrid systems; otherwise use cgroup v2.
fn systemd_cgroup(cgroups: &str) -> Option<&str> {
    let mut lines = cgroups.lines().filter_map(|line| {
        let mut fields = line.splitn(3, ':');
        Some((fields.next()?, fields.next()?, fields.next()?))
    });
    let (_, _, path) = lines
        .clone()
        .find(|(_, controllers, _)| *controllers == "name=systemd")
        .or_else(|| lines.find(|(id, controllers, _)| *id == "0" && controllers.is_empty()))?;
    path.starts_with('/').then_some(path)
}

fn literal_unit(unit: &str, suffix: &str) -> bool {
    // Avoid glob expansion and template instances chosen by systemctl.
    unit.strip_suffix(suffix).is_some_and(|name| {
        !name.is_empty()
            && !name.ends_with('@')
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-:@\\".contains(&c))
    })
}

fn service_root(cgroup: &str) -> Option<(&str, &str)> {
    let mut group = cgroup;
    loop {
        let (parent, leaf) = group.rsplit_once('/')?;
        if leaf.ends_with(".service") {
            return literal_unit(leaf, ".service").then_some((leaf, group));
        }
        group = parent;
    }
}

fn service_matches(process: &ServerProcess, root: &str, props: &Properties<'_>) -> bool {
    if props.get("MainPID").and_then(|s| s.parse().ok()) != Some(process.pid)
        || props.get("ControlGroup").copied() != Some(root)
    {
        return false;
    }
    if process.cgroup == root {
        return true;
    }
    let Some(subgroup) = process.cgroup.strip_prefix(root).and_then(|s| s.strip_prefix('/')) else { return false };
    if subgroup.is_empty() || subgroup.contains('/') || props.get("Delegate") != Some(&"yes") {
        return false;
    }
    match props.get("DelegateSubgroup").copied().filter(|s| !s.is_empty()) {
        Some(configured) => subgroup == configured,
        // On older systemd releases Rex moves itself into server/ when delegated.
        None => subgroup == "server",
    }
}

fn cgroup_contains(root: &str, member: &str) -> bool {
    member == root || member.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
}

fn window_inside(root: &str) -> Option<bool> {
    let cgroups = fs::read_to_string("/proc/self/cgroup").ok()?;
    Some(cgroup_contains(root, systemd_cgroup(&cgroups)?))
}

type Properties<'a> = HashMap<&'a str, &'a str>;

fn properties(output: &str) -> Option<Properties<'_>> {
    let mut props = HashMap::new();
    for line in output.lines() {
        let (name, value) = line.split_once('=')?;
        if props.insert(name, value).is_some() {
            return None;
        }
    }
    Some(props)
}

fn stdout(output: Output) -> Option<String> {
    output.status.success().then(|| String::from_utf8(output.stdout).ok()).flatten()
}

async fn show(unit: &str, props: &[&str]) -> Option<String> {
    stdout(
        systemctl()
            .arg("show")
            .args(props.iter().flat_map(|&name| ["-p", name]))
            .args(["--", unit])
            .output()
            .await
            .ok()?,
    )
}

async fn user_manager_pid() -> Option<u32> {
    // Ask the message bus for the kernel PID of the user manager's bus name.
    let out = Command::new("busctl")
        .kill_on_drop(true)
        .args([
            "--user",
            "--no-pager",
            "--json=short",
            "call",
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            "s",
            "org.freedesktop.systemd1",
        ])
        .output()
        .await
        .ok()?;
    let body: Value = serde_json::from_str(&stdout(out)?).ok()?;
    (body["type"] == "u").then(|| pid(&body["data"][0])).flatten()
}

fn pid(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok().filter(|&pid| pid > 0)
}

#[derive(Debug, Eq, PartialEq)]
enum PeerKind {
    Direct,
    Manager,
}

fn peer_kind(peer: u32, server: u32, manager: Option<u32>) -> Option<PeerKind> {
    if peer == server {
        Some(PeerKind::Direct)
    } else if Some(peer) == manager {
        Some(PeerKind::Manager)
    } else {
        None
    }
}

pub(super) async fn resolve(ctl: &Control, peer: Peer) -> Option<Target> {
    timeout(CHECK_WITHIN, resolve_inner(ctl, peer)).await.ok().flatten()
}

async fn resolve_inner(ctl: &Control, peer: Peer) -> Option<Target> {
    let status = ctl.call_on_connection(peer.connection, "server.status", json!({})).await.ok()?;
    let server_pid = pid(&status["pid"])?;
    let manager = if peer.pid != server_pid { user_manager_pid().await } else { None };
    let kind = peer_kind(peer.pid, server_pid, manager)?;
    let process = ServerProcess::read(server_pid)?;
    let (unit, unit_cgroup) = service_root(&process.cgroup)?;
    let output =
        show(unit, &["MainPID", "ControlGroup", "Delegate", "DelegateSubgroup", "KillMode", "SendSIGKILL"]).await?;
    let props = properties(&output)?;
    if !service_matches(&process, unit_cgroup, &props) {
        return None;
    }
    let accepted_inode = if kind == PeerKind::Manager {
        // A pathname can be rebound while the original peer stays connected.
        // Check the accepted endpoint, not the address of the listening socket.
        Some(unix_peer::peer_inode(ctl.local_socket(peer.connection)?).await?)
    } else {
        None
    };
    let window = WindowEffect::from_unit(
        window_inside(unit_cgroup)?,
        props.get("KillMode").copied(),
        props.get("SendSIGKILL").copied(),
    );
    let selected =
        Target { peer, unit: unit.to_owned(), unit_cgroup: unit_cgroup.to_owned(), process, accepted_inode, window };
    (ctl.local_peer_pid(peer.connection) == Some(peer.pid) && selected.still_current()).then_some(selected)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_server_run_process_counts() {
        assert!(is_server_run(b"/usr/bin/rex\0server\0run\0--state-dir\0/x\0"));
        assert!(!is_server_run(b"/usr/bin/socat\0UNIX-LISTEN:/x\0"));
        assert!(!is_server_run(b"/usr/bin/rex\0server\0status\0"));
        assert!(!is_server_run(b""));
    }

    use super::*;

    const GROUP: &str = "/user.slice/user-1234.slice/user@1234.service/app.slice/rex.service";

    fn process(cgroup: &str) -> ServerProcess {
        ServerProcess { pid: 21, started: 47, cgroup: cgroup.to_owned(), restore: Some(true) }
    }

    #[::core::prelude::v1::test]
    fn net_cls_then_v2_uses_the_last_service_component() {
        let lines = format!("1:net_cls:/\n0::{GROUP}/server\n");
        assert_eq!(systemd_cgroup(&lines).and_then(service_root), Some(("rex.service", GROUP)));
    }

    #[::core::prelude::v1::test]
    fn hybrid_uses_the_systemd_controller() {
        let group =
            systemd_cgroup("5:cpu,cpuacct:/unrelated.service\n1:name=systemd:/user.slice/rex@lab.service\n0::/\n")
                .unwrap();
        assert_eq!(service_root(group), Some(("rex@lab.service", "/user.slice/rex@lab.service")));
    }

    #[::core::prelude::v1::test]
    fn rejects_patterns_or_a_cgroup_without_a_service() {
        for cgroups in ["0::/session.scope", "0::/rex*.service", "0::/rex@.service", "2:cpu:/rex.service", "0::/"] {
            assert_eq!(systemd_cgroup(cgroups).and_then(service_root), None, "{cgroups}");
        }
    }

    #[::core::prelude::v1::test]
    fn main_pid_and_control_group_must_match() {
        let output = format!("MainPID=21\nControlGroup={GROUP}\n");
        let props = properties(&output).unwrap();
        assert!(service_matches(&process(GROUP), GROUP, &props));
        assert!(!service_matches(&ServerProcess { pid: 22, ..process(GROUP) }, GROUP, &props));
        assert!(!service_matches(&process(GROUP), "/other.service", &props));
        assert!(!service_matches(&process(&format!("{GROUP}/shell.scope")), GROUP, &props));
        assert!(!service_matches(&process(GROUP), GROUP, &properties("MainPID=21\n").unwrap()));
    }

    #[::core::prelude::v1::test]
    fn a_unix_proxy_cannot_substitute_the_reported_pid() {
        assert_eq!(peer_kind(33, 21, None), None);
        assert_eq!(peer_kind(33, 21, Some(42)), None);
        assert_eq!(peer_kind(21, 21, None), Some(PeerKind::Direct));
    }

    #[::core::prelude::v1::test]
    fn socket_activation_requires_the_verified_manager_and_delegated_service() {
        assert_eq!(peer_kind(42, 21, Some(42)), Some(PeerKind::Manager));
        let output = format!("MainPID=21\nControlGroup={GROUP}\nDelegate=yes\nDelegateSubgroup=server\n");
        let props = properties(&output).unwrap();
        assert!(service_matches(&process(&format!("{GROUP}/server")), GROUP, &props));
        assert!(!service_matches(&process(&format!("{GROUP}/shell.scope")), GROUP, &props));
        let output = format!("MainPID=21\nControlGroup={GROUP}\nDelegate=yes\n");
        assert!(service_matches(&process(&format!("{GROUP}/server")), GROUP, &properties(&output).unwrap()));
    }

    #[::core::prelude::v1::test]
    fn changed_or_missing_confirmation_target_is_refused() {
        let confirmed = Target {
            peer: Peer { connection: 1, pid: 42 },
            process: process(GROUP),
            unit: "rex.service".into(),
            unit_cgroup: GROUP.into(),
            accepted_inode: Some(25),
            window: WindowEffect::Outside,
        };
        assert!(confirmed.confirmed_by(Some(&confirmed.clone())));
        assert!(!confirmed.confirmed_by(None));
        assert!(!confirmed.confirmed_by(Some(&Target {
            process: ServerProcess { started: 48, ..process(GROUP) },
            ..confirmed.clone()
        })));
        assert!(!confirmed.confirmed_by(Some(&Target { window: WindowEffect::Closes, ..confirmed.clone() })));
        assert!(!confirmed.confirmed_by(Some(&Target { accepted_inode: Some(26), ..confirmed.clone() })));
        assert!(!confirmed.confirmed_by(Some(&Target { peer: Peer { connection: 2, pid: 42 }, ..confirmed.clone() })));
    }

    #[::core::prelude::v1::test]
    fn window_membership_is_a_cgroup_component_boundary() {
        assert!(cgroup_contains(GROUP, GROUP));
        assert!(cgroup_contains(GROUP, &format!("{GROUP}/terminal-7")));
        assert!(!cgroup_contains(GROUP, &format!("{GROUP}-other/terminal-7")));
        assert_eq!(WindowEffect::from_unit(true, Some("mixed"), Some("yes")), WindowEffect::Closes);
        assert_eq!(WindowEffect::from_unit(true, Some("mixed"), Some("no")), WindowEffect::MayClose);
        assert_eq!(WindowEffect::from_unit(true, Some("process"), Some("yes")), WindowEffect::MayClose);
        assert_eq!(WindowEffect::from_unit(false, Some("control-group"), Some("yes")), WindowEffect::Outside);
    }

    #[::core::prelude::v1::test]
    fn foreground_restore_uses_the_default_and_explicit_overrides() {
        assert_eq!(restore_setting(b"/bin/rex\0server\0run\0--log-format\0text\0"), Some(true));
        assert_eq!(restore_setting(b"rex\0server\0run\0--state-dir\0/lab\0--restore=false\0"), Some(false));
        assert_eq!(restore_setting(b"rex\0server\0run\0--restore=false\0--restore\0"), Some(true));
        assert_eq!(restore_setting(b"rex\0server\0run\0--config\0--restore=false\0"), None);
        assert_eq!(restore_setting(b"rex\0server\0other\0"), None);
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires an isolated socket-activated lab at REX_RESTART_ACTIVATED_SOCKET"]
    fn dry_run_identifies_the_activated_service() {
        let address = std::env::var("REX_RESTART_ACTIVATED_SOCKET").unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let (ctl, _events) = Control::connect_as(&address, "restart dry run").await.unwrap();
            let connection = ctl.connection();
            let peer = Peer { connection, pid: ctl.local_peer_pid(connection).unwrap() };
            let selected = resolve(&ctl, peer).await.unwrap();
            let inode = selected.accepted_inode.expect("verified accepted endpoint");
            println!(
                "User manager PID {}; {} MainPID {} owns connected socket inode {inode}",
                peer.pid,
                selected.unit(),
                selected.process.pid
            );
            assert_ne!(selected.process.pid, peer.pid);
        });
    }
}
