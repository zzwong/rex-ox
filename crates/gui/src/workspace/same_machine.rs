//! Proof that a pane's server sees the same files as this window, so a local path means the same to both.

use std::{fs, os::unix::fs::MetadataExt, path::Path, path::PathBuf, time::Duration};

use gpui_kit::App;
use rex_core::control::Control;
use serde_json::json;

use super::{Workspace, image_paste::PasteTarget};
use crate::server_restart::unix_peer;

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
    pub(super) fn made_by_terminal(&self, block: &str) -> bool {
        self.snapshot().block(block).and_then(|row| row.creator()) == Some(CREATOR)
    }

    /// None when the pane is on another machine, or nothing shows that it is on this one.
    pub(super) fn same_machine_claim(&self, pane: &PasteTarget) -> Option<Claim> {
        let row = self.snapshot().block(&pane.block)?.raw();
        let host_id = row["host_id"].as_str().filter(|id| !id.trim().is_empty())?;
        if !row["host"].is_null() || !self.made_by_terminal(&pane.block) || !self.current_control(pane.connection) {
            return None;
        }
        let peer = self.installed_control()?.local_peer_pid(pane.connection)?;
        Some(Claim { connection: pane.connection, peer, host_id: host_id.to_owned() })
    }
}

/// Every step uses the claim's connection. Any missing answer is a no.
pub(super) async fn prove(ctl: Control, claim: Claim, proc: PathBuf) -> bool {
    let holds = async {
        let status = ctl.call_on_connection(claim.connection, "server.status", json!({})).await.ok()?;
        if status["host_id"] != *claim.host_id {
            return None;
        }
        let (peer, pid) = unix_peer::reported_pid(Some(claim.peer), status["pid"].as_u64()?)?;
        // With socket activation the credentials name the listener, so the server must own the accepted end.
        let accepted =
            if peer == pid { None } else { Some(unix_peer::peer_inode(ctl.local_socket(claim.connection)?).await?) };
        let checked = tokio::task::spawn_blocking(move || {
            accepted.is_none_or(|inode| unix_peer::process_owns_socket(pid, inode)) && shares_mounts(&proc, pid)
        });
        (checked.await.ok()? && ctl.local_peer_pid(claim.connection) == Some(claim.peer)).then_some(())
    };
    holds.await.is_some()
}

/// A container can share the socket while its paths lead elsewhere.
fn shares_mounts(proc: &Path, pid: u32) -> bool {
    let namespace = |process: &str| {
        fs::metadata(proc.join(process).join("ns/mnt")).ok().map(|namespace| (namespace.dev(), namespace.ino()))
    };
    namespace(&pid.to_string()).is_some_and(|server| namespace("self") == Some(server))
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
