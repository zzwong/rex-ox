use gpui_kit::{Context, Window};
use rex_core::ssh::AgentStatus;

use super::SettingsWindow;

#[derive(Default)]
pub(super) struct SshAgentCheck {
    generation: u64,
    pub(super) status: Option<AgentStatus>,
}

struct SshAgentProbe {
    generation: u64,
    saved_socket: String,
}

impl SshAgentCheck {
    fn start(&mut self, saved_socket: &str) -> SshAgentProbe {
        self.generation += 1;
        self.status = None;
        SshAgentProbe { generation: self.generation, saved_socket: saved_socket.to_owned() }
    }

    fn complete(&mut self, probe: SshAgentProbe, saved_socket: &str, status: AgentStatus) -> bool {
        if probe.generation != self.generation || probe.saved_socket != saved_socket {
            return false;
        }
        self.status = Some(status);
        true
    }
}

impl SettingsWindow {
    /// Opens the Custom socket editor with the saved path in it and the
    /// field ready. Nothing is saved until Use, so dismissing the window
    /// leaves the effective agent as it was.
    pub fn open_ssh_agent_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ssh_agent_custom = true;
        let saved = self.data.ssh_agent_socket.clone();
        self.ssh_agent_input.update(cx, |s, cx| {
            s.set_value(saved, window, cx);
            s.focus(window, cx);
        });
        self.check_ssh_agent(cx);
        cx.notify();
    }

    pub(super) fn ssh_agent_needs_socket(&self) -> bool {
        self.ssh_agent_custom && self.data.ssh_agent_socket.trim().is_empty()
    }

    pub(super) fn sync_ssh_agent_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let socket = &self.data.ssh_agent_socket;
        if self.ssh_agent_input.read(cx).value().as_ref() != socket {
            self.ssh_agent_input.update(cx, |s, cx| s.set_value(socket, window, cx));
        }
    }

    /// Asks the saved SSH agent whether it answers, off the UI thread.
    pub fn check_ssh_agent(&mut self, cx: &mut Context<Self>) {
        let probe = self.ssh_agent_check.start(&self.data.ssh_agent_socket);
        cx.notify();
        if self.ssh_agent_needs_socket() {
            return;
        }
        let saved = probe.saved_socket.trim();
        let socket = (!saved.is_empty()).then(|| match (saved.strip_prefix("~/"), std::env::var_os("HOME")) {
            (Some(rest), Some(home)) => std::path::PathBuf::from(home).join(rest),
            _ => std::path::PathBuf::from(saved),
        });
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let status = tokio::runtime::Builder::new_current_thread().enable_all().build().map_or(
                AgentStatus::Unreachable,
                |rt| {
                    rt.block_on(async {
                        tokio::time::timeout(
                            std::time::Duration::from_secs(5),
                            rex_core::ssh::agent_status(socket.as_deref()),
                        )
                        .await
                        .unwrap_or(AgentStatus::Unreachable)
                    })
                },
            );
            let _ = tx.send(status);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(status) = rx.await {
                let _ = this.update(cx, |sw, cx| {
                    if sw.ssh_agent_check.complete(probe, &sw.data.ssh_agent_socket, status) {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentStatus, SshAgentCheck};

    #[test]
    fn only_the_current_saved_choice_can_update_status_out_of_order() {
        let mut check = SshAgentCheck::default();
        let a = check.start("/agent-a.sock");
        let b = check.start("/agent-b.sock");
        let system = check.start("");

        assert!(!check.complete(b, "", AgentStatus::Keys(2)));
        assert_eq!(check.status, None);
        assert!(check.complete(system, "", AgentStatus::Empty));
        assert!(!check.complete(a, "", AgentStatus::Keys(1)));
        assert_eq!(check.status, Some(AgentStatus::Empty));
    }

    #[test]
    fn an_older_check_of_the_same_socket_cannot_overwrite_a_newer_one() {
        let mut check = SshAgentCheck::default();
        let socket = "/agent.sock";
        let first = check.start(socket);
        let second = check.start(socket);

        assert!(check.complete(second, socket, AgentStatus::Keys(1)));
        assert!(!check.complete(first, socket, AgentStatus::Unreachable));
        assert_eq!(check.status, Some(AgentStatus::Keys(1)));
    }

    #[test]
    fn the_latest_reply_still_needs_to_match_the_saved_socket() {
        let mut check = SshAgentCheck::default();
        let probe = check.start("/agent-a.sock");
        assert!(!check.complete(probe, "/agent-b.sock", AgentStatus::Keys(1)));
        assert_eq!(check.status, None);
    }
}
