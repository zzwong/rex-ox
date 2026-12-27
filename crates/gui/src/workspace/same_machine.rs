//! Proof that a pane's server sees the same files as this window, so a local path means the same to both.

use std::{fs, os::unix::fs::MetadataExt, path::Path, path::PathBuf, time::Duration};

use gpui_kit::App;
use rex_core::{control::Control, server};
use serde_json::json;

use super::{Workspace, image_paste::PasteTarget};
use crate::{block_view::FILE_BROWSER, server_restart::unix_peer};

/// Keys typed after a drop wait this long at most.
pub(super) const PROVE_WITHIN: Duration = Duration::from_secs(1);
/// A plugin can offer the terminal's interface from another process, so the interface alone proves nothing.
const CREATOR: &str = "com.superlogical.terminal";

/// What the pane's row and the socket say before the server is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Claim {
    connection: u64,
    peer: u32,
    host_id: String,
}

impl Workspace {
    pub(crate) fn made_by_terminal(&self, block: &str) -> bool {
        self.snapshot().block(block).and_then(|row| row.creator()) == Some(CREATOR)
    }

    /// None when the pane is on another machine, or nothing shows that it is on this one.
    pub(super) fn same_machine_claim(&self, pane: &PasteTarget) -> Option<Claim> {
        if !self.made_by_terminal(&pane.block) {
            return None;
        }
        self.local_pane_claim(pane)
    }

    pub(super) fn export_claim(&self, pane: &PasteTarget) -> Option<ExportClaim> {
        let block = self.snapshot().block(&pane.block)?;
        if block.creator() != Some("com.superlogical.fs")
            || block.flavor() != Some(FILE_BROWSER)
            || !server::is_local(self.endpoint())
            || !server::same_server(self.endpoint(), &self.local_server)
        {
            return None;
        }
        let source = self.local_pane_claim(pane)?;
        let socket = self.installed_control()?.local_socket_at(pane.connection, &self.local_server)?;
        Some(ExportClaim { source, socket })
    }

    fn local_pane_claim(&self, pane: &PasteTarget) -> Option<Claim> {
        let row = self.snapshot().block(&pane.block)?.raw();
        let host_id = row["host_id"].as_str().filter(|id| !id.trim().is_empty())?;
        if !row["host"].is_null() || !self.current_control(pane.connection) {
            return None;
        }
        let peer = self.installed_control()?.local_peer_pid(pane.connection)?;
        Some(Claim { connection: pane.connection, peer, host_id: host_id.to_owned() })
    }
}

async fn server_pid(ctl: &Control, claim: &Claim) -> Option<u32> {
    let status = ctl.call_on_connection(claim.connection, "server.status", json!({})).await.ok()?;
    if status["host_id"] != *claim.host_id {
        return None;
    }
    let (_, pid) = unix_peer::reported_pid(Some(claim.peer), status["pid"].as_u64()?)?;
    Some(pid)
}

/// Every step uses the claim's connection. Any missing answer is a no.
pub(super) async fn prove(ctl: Control, claim: Claim, proc: PathBuf) -> bool {
    let holds = async {
        let pid = server_pid(&ctl, &claim).await?;
        // With socket activation the credentials name the listener, so the server must own the accepted end.
        let accepted = if claim.peer == pid {
            None
        } else {
            Some(unix_peer::peer_inode(ctl.local_socket(claim.connection)?).await?)
        };
        let checked = tokio::task::spawn_blocking(move || {
            accepted.is_none_or(|inode| unix_peer::process_owns_socket(pid, inode)) && shares_mounts(&proc, pid)
        });
        (checked.await.ok()? && ctl.local_peer_pid(claim.connection) == Some(claim.peer)).then_some(())
    };
    holds.await.is_some()
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ExportClaim {
    source: Claim,
    socket: server::LocalSocket,
}

pub(super) struct ExportPeer {
    proc: PathBuf,
    pid: u32,
    descriptor: PathBuf,
    inode: u32,
}

impl ExportClaim {
    pub(super) async fn verify(&self, ctl: &Control, proc: PathBuf) -> Option<ExportPeer> {
        let pid = server_pid(ctl, &self.source).await?;
        // Even a matching PID can name a listener that passed the connection to a forwarder.
        let inode = unix_peer::peer_inode(self.socket).await?;
        let descriptor = tokio::task::spawn_blocking(move || unix_peer::socket_descriptor(pid, inode)).await.ok()??;
        let connection = self.source.connection;
        (ctl.local_peer_pid(connection) == Some(self.source.peer) && ctl.local_socket(connection) == Some(self.socket))
            .then_some(ExportPeer { proc, pid, descriptor, inode })
    }
}

impl ExportPeer {
    pub(super) fn current(&self) -> bool {
        let server = self.proc.join(self.pid.to_string());
        let uid = rustix::process::geteuid().as_raw();
        let account = fs::read_to_string(server.join("status")).ok().is_some_and(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .is_some_and(|ids| ids.split_ascii_whitespace().map(|id| id.parse::<u32>().ok()).eq([Some(uid); 4]))
        });
        account
            && shares_mounts(&self.proc, self.pid)
            && same_object(&server.join("root"), &self.proc.join("self/root"))
            && fs::read_link(&self.descriptor)
                .is_ok_and(|link| link.as_os_str() == std::ffi::OsStr::new(&format!("socket:[{}]", self.inode)))
    }
}

fn same_object(a: &Path, b: &Path) -> bool {
    let identity = |path: &Path| fs::metadata(path).ok().map(|m| (m.dev(), m.ino()));
    identity(a).is_some_and(|id| identity(b) == Some(id))
}

/// A container can share the socket while its paths lead elsewhere.
fn shares_mounts(proc: &Path, pid: u32) -> bool {
    same_object(&proc.join(pid.to_string()).join("ns/mnt"), &proc.join("self/ns/mnt"))
}

#[cfg(test)]
pub(super) struct TestProc(pub PathBuf);

#[cfg(test)]
impl gpui_kit::Global for TestProc {}

pub(super) fn proc_root(_cx: &App) -> PathBuf {
    #[cfg(test)]
    if let Some(root) = _cx.try_global::<TestProc>() {
        return root.0.clone();
    }
    "/proc".into()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn export_requires_the_same_account_root_mounts_and_accepted_socket() {
        let dir = tempfile::tempdir().unwrap();
        let proc = dir.path();
        let uid = rustix::process::geteuid().as_raw();
        let status = proc.join("42/status");
        let descriptor = proc.join("42/fd/7");
        fs::create_dir_all(proc.join("42/fd")).unwrap();
        symlink("socket:[123]", &descriptor).unwrap();
        for process in ["42", "self"] {
            fs::create_dir_all(proc.join(process).join("ns")).unwrap();
        }
        let ids = |uid| format!("Uid:\t{uid}\t{uid}\t{uid}\t{uid}\n");
        fs::write(&status, ids(uid)).unwrap();
        let peer = ExportPeer { proc: proc.into(), pid: 42, descriptor, inode: 123 };
        for name in ["ns/mnt", "root"] {
            let own = proc.join("self").join(name);
            let server = proc.join("42").join(name);
            fs::write(&own, b"").unwrap();
            fs::write(&server, b"").unwrap();
            assert!(!peer.current());
            fs::remove_file(&server).unwrap();
            fs::hard_link(&own, &server).unwrap();
        }
        assert!(peer.current());
        fs::write(&status, ids(uid.wrapping_add(1))).unwrap();
        assert!(!peer.current());
        fs::write(&status, ids(uid)).unwrap();
        fs::remove_file(&peer.descriptor).unwrap();
        symlink("socket:[124]", &peer.descriptor).unwrap();
        assert!(!peer.current());
    }
}
