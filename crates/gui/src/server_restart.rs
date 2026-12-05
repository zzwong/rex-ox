//! Local confirmation and dispatch for a verified systemd user service.

mod target;
pub(crate) mod unix_peer;

use std::{process::Stdio, time::Duration};

use gpui_kit::{Context, Window};
use rex_core::{control::Control, server};
use tokio::{process::Command, time::timeout};

use crate::workspace::Workspace;

pub use target::Target;
use target::resolve;

const CHECK_WITHIN: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    Remote,
    Disconnected,
    Checking,
    NotService,
}

impl Unavailable {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Remote => "Remote servers can't be restarted here",
            Self::Disconnected => "Not connected to the local server",
            Self::Checking => "Checking the server's service…",
            Self::NotService => "Could not verify the server's systemd user service",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Peer {
    connection: u64,
    pid: u32,
}

#[derive(Default)]
pub(crate) struct Probe(Option<(Peer, Result<Target, Unavailable>)>);

fn local_peer<'a>(address: &str, ctl: Option<&'a Control>) -> Result<(&'a Control, Peer), Unavailable> {
    if !server::is_local(address) {
        return Err(Unavailable::Remote);
    }
    let ctl = ctl.filter(|ctl| ctl.is_up()).ok_or(Unavailable::Disconnected)?;
    let connection = ctl.connection();
    let pid = ctl.local_peer_pid(connection).ok_or(Unavailable::NotService)?;
    Ok((ctl, Peer { connection, pid }))
}

fn systemctl() -> Command {
    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", "--no-ask-password", "--no-pager"]).kill_on_drop(true);
    cmd
}

pub(crate) fn is_window_root(window: &Window, cx: &Context<Workspace>) -> bool {
    window.root::<Workspace>().flatten().is_some_and(|root| root.entity_id() == cx.entity_id())
}

impl Workspace {
    pub(crate) fn probe_server_restart(&mut self, cx: &mut Context<Self>) {
        let Ok((ctl, peer)) = local_peer(self.endpoint(), self.installed_control()) else { return };
        let ctl = ctl.clone();
        if self
            .restart_probe
            .0
            .as_ref()
            .is_some_and(|(checked, result)| *checked == peer && *result == Err(Unavailable::Checking))
        {
            return;
        }
        self.restart_probe = Probe(Some((peer, Err(Unavailable::Checking))));
        let task = self.rt.spawn(async move { resolve(&ctl, peer).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.ok().flatten().ok_or(Unavailable::NotService);
            let _ = this.update(cx, |ws, cx| {
                if local_peer(ws.endpoint(), ws.installed_control()).is_ok_and(|(_, current)| current == peer) {
                    ws.restart_probe = Probe(Some((peer, result)));
                    ws.redraw_entered_stage(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn server_restart_target(&self) -> Result<&Target, Unavailable> {
        let (_, peer) = local_peer(self.endpoint(), self.installed_control())?;
        self.restart_probe
            .0
            .as_ref()
            .filter(|(checked, _)| *checked == peer)
            .map_or(Err(Unavailable::Checking), |(_, result)| result.as_ref().map_err(|&why| why))
    }

    pub(crate) fn ask_server_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (ctl, peer) = match local_peer(self.endpoint(), self.installed_control()) {
            Ok(pair) => pair,
            Err(why) => {
                self.toast(why.message(), false);
                cx.notify();
                return;
            }
        };
        let ctl = ctl.clone();
        let Some(check) = self.begin_restart_check(window, cx) else { return };
        let task = self.rt.spawn(async move { resolve(&ctl, peer).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.ok().flatten();
            let _ = this.update_in(cx, |ws, window, cx| {
                if !is_window_root(window, cx) {
                    return;
                }
                let result = match local_peer(ws.endpoint(), ws.installed_control()) {
                    Ok((_, current)) if current == peer => result.ok_or(Unavailable::NotService),
                    _ => Err(Unavailable::Disconnected),
                };
                ws.finish_restart_check(check, result, window, cx);
            });
        })
        .detach();
    }

    pub(crate) fn restart_server(&mut self, confirmed: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Ok((ctl, peer)) = local_peer(self.endpoint(), self.installed_control()) else {
            self.toast("The server connection changed. Open Restart Server again.", true);
            cx.notify();
            return;
        };
        let ctl = ctl.clone();
        let task = self.rt.spawn(async move { resolve(&ctl, peer).await });
        cx.spawn_in(window, async move |this, cx| {
            let checked = task.await.ok().flatten();
            let _ = this.update_in(cx, |ws, window, cx| {
                // Switching hosts can replace the root while the old entity is still alive.
                if !is_window_root(window, cx) {
                    return;
                }
                // Never substitute a new target for the one the user confirmed.
                if !confirmed.confirmed_by(checked.as_ref())
                    || !local_peer(ws.endpoint(), ws.installed_control())
                        .is_ok_and(|(_, current)| current == confirmed.peer)
                    || !confirmed.still_current()
                {
                    ws.toast("The server or its service changed. Open Restart Server again.", true);
                    cx.notify();
                    return;
                }
                ws.queue_server_restart(&confirmed, cx);
            });
        })
        .detach();
    }

    fn queue_server_restart(&mut self, confirmed: &Target, cx: &mut Context<Self>) {
        // Dispatch while the confirming workspace is still alive. Do not
        // start a unit that has already stopped since the last check.
        let child = {
            let _runtime = self.rt.enter();
            systemctl()
                .args(["--no-block", "try-restart", "--", confirmed.unit()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        let task = self.rt.spawn(async move {
            let Ok(mut child) = child else { return Some("Could not restart the Rex server.") };
            match timeout(CHECK_WITHIN, child.wait()).await {
                Ok(Ok(status)) if status.success() => None,
                Ok(_) => Some("Could not restart the Rex server."),
                Err(_) => Some("Systemd did not answer. The server may still restart."),
            }
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Some(why)) = task.await {
                let _ = this.update(cx, |ws, cx| {
                    ws.toast(why, true);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn remote_never_probes_a_service() {
        for address in ["ssh://host", "https://host", "http://127.0.0.1:1234"] {
            assert!(matches!(local_peer(address, None), Err(Unavailable::Remote)));
        }
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires an ordinary isolated lab server at REX_RESTART_DRY_RUN_SOCKET"]
    fn dry_run_refuses_plain_lab() {
        let address = std::env::var("REX_RESTART_DRY_RUN_SOCKET").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (ctl, _events) = Control::connect_as(&address, "restart dry run").await.unwrap();
            let (_, peer) = local_peer(&address, Some(&ctl)).unwrap();
            let selected = resolve(&ctl, peer).await;
            println!("Local Unix peer PID {}: {selected:?} (no restart target)", peer.pid);
            assert_eq!(selected, None);
        });
    }
}
