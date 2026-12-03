use gpui_kit::{App, Context};

use super::{HostTest, Modal, SettingsWindow};

const UNTRUSTED_HOST_KEY: &str = "This host's key isn't trusted yet. Review it before connecting.";

/// Reviewing an SSH host's keys before trusting them.
pub(super) enum KeyReview {
    Idle,
    Reading,
    Ready(HostProbe, rex_core::ssh::HostKeys),
    CheckingTrust,
    Failed(String),
}

#[derive(Clone)]
pub(super) struct HostProbe {
    pub(super) generation: u64,
    pub(super) address: String,
}

impl HostProbe {
    fn matches(&self, generation: u64, modal: Option<&Modal>, address: &str) -> bool {
        self.generation == generation && matches!(modal, Some(Modal::Host { .. })) && self.address == address.trim()
    }
}

pub(super) fn ssh_target(address: &str) -> Option<rex_core::ssh::SshTarget> {
    address.trim().strip_prefix("ssh://").and_then(|rest| rex_core::ssh::SshTarget::parse(rest).ok())
}

impl SettingsWindow {
    fn host_probe_is_current(&self, probe: &HostProbe, cx: &App) -> bool {
        probe.matches(
            self.host_probe_generation,
            self.modal.as_ref(),
            self.host_address_input.read(cx).value().as_ref(),
        )
    }

    /// Reads the SSH host's keys and fingerprints for the user to check.
    pub(super) fn review_host_key(&mut self, cx: &mut Context<Self>) {
        self.begin_host_key_review(false, cx);
    }

    pub(super) fn begin_host_key_review(&mut self, from_startup: bool, cx: &mut Context<Self>) {
        if self.host_saving
            || self.host_test_busy
            || !matches!(self.modal, Some(Modal::Host { .. }))
            || !self.host_test.can_review_key(from_startup)
            || !matches!(self.key_review, KeyReview::Idle)
        {
            return;
        }
        let address = self.host_address_input.read(cx).value().trim().to_owned();
        let Some(target) = ssh_target(&address) else { return };
        self.host_probe_generation = self.host_probe_generation.wrapping_add(1);
        let probe = HostProbe { generation: self.host_probe_generation, address };
        self.host_test = HostTest::UntrustedKey(UNTRUSTED_HOST_KEY.to_owned());
        self.key_review = KeyReview::Reading;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| rt.block_on(rex_core::ssh::scan_host_keys(&target)));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Reading the host keys stopped.")));
            let _ = this.update(cx, |sw, cx| {
                if !sw.host_probe_is_current(&probe, cx) {
                    return;
                }
                sw.key_review = match res {
                    Ok(keys) => KeyReview::Ready(probe, keys),
                    Err(e) => sw.host_key_review_failed(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn host_key_review_failed(&mut self, error: anyhow::Error) -> KeyReview {
        use rex_core::ssh::{SshError, SshProblem};
        let message = format!("{error:#}");
        if error
            .downcast_ref::<SshError>()
            .is_some_and(|e| matches!(e.problem, SshProblem::ChangedHostKey | SshProblem::RevokedHostKey))
        {
            self.host_test = HostTest::Failed(message.clone());
        }
        KeyReview::Failed(message)
    }

    pub(super) fn cancel_host_key_review(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation == self.host_probe_generation && matches!(self.modal, Some(Modal::Host { .. })) {
            self.host_probe_generation = self.host_probe_generation.wrapping_add(1);
            self.key_review = KeyReview::Idle;
            cx.notify();
        }
    }

    /// Trusts the keys shown by this button, then tests the host again.
    pub(super) fn trust_host_key(&mut self, generation: u64, cx: &mut Context<Self>) {
        let KeyReview::Ready(probe, keys) = &self.key_review else { return };
        if self.host_saving || generation != probe.generation || !self.host_probe_is_current(probe, cx) {
            return;
        }
        let Some(target) = ssh_target(&probe.address) else { return };
        let (probe, keys) = (probe.clone(), keys.clone());
        self.key_review = KeyReview::CheckingTrust;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| rt.block_on(rex_core::ssh::recheck_host_keys(&target, keys)));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Checking the host key stopped.")));
            let _ = this.update(cx, |sw, cx| {
                if !sw.host_probe_is_current(&probe, cx) || !matches!(sw.key_review, KeyReview::CheckingTrust) {
                    return;
                }
                if sw.host_saving {
                    sw.key_review = KeyReview::Idle;
                } else {
                    match res.and_then(rex_core::ssh::trust) {
                        Ok(()) => {
                            sw.toast("Trusted host key", cx);
                            sw.test_host(cx);
                        }
                        Err(e) => sw.key_review = sw.host_key_review_failed(e),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Section, open_window};
    use super::{HostProbe, HostTest, KeyReview, Modal, UNTRUSTED_HOST_KEY, ssh_target};

    #[test]
    fn cancel_leaves_the_changed_host_key_explanation() {
        use rex_core::ssh::{SshError, SshProblem};

        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "cancel_leaves_the_changed_host_key_explanation",
            |_, cx| {
                let address = format!("{}/missing.sock", std::env::var("HOME").unwrap());
                let report = crate::diagnostics::local(&address, false, false);
                let settings =
                    open_window(Section::RemoteHosts, Default::default(), Some(address.clone()), address, report, cx)
                        .unwrap();
                settings.update(cx, |sw, _, cx| {
                sw.modal = Some(Modal::Host { editing: None });
                sw.host_test = HostTest::UntrustedKey(UNTRUSTED_HOST_KEY.into());
                let error = SshError { host: "fixture".into(), problem: SshProblem::ChangedHostKey };
                sw.key_review = sw.host_key_review_failed(error.into());
                sw.cancel_host_key_review(sw.host_probe_generation, cx);
                assert!(matches!(sw.key_review, KeyReview::Idle));
                assert!(matches!(&sw.host_test, HostTest::Failed(message) if message.contains("host key has changed")));
                assert!(!sw.host_test.can_review_key(false));
            }).unwrap();
            },
        );
    }

    #[test]
    fn startup_review_does_not_supersede_a_settings_test() {
        for test in [HostTest::Testing, HostTest::Ok(String::new()), HostTest::Failed("Host key changed".into())] {
            assert!(!test.can_review_key(true));
            assert!(!test.can_review_key(false));
        }
        assert!(HostTest::Idle.can_review_key(true));
        assert!(!HostTest::Idle.can_review_key(false));
        assert!(HostTest::UntrustedKey(String::new()).can_review_key(true));
        assert!(HostTest::UntrustedKey(String::new()).can_review_key(false));
    }

    #[test]
    fn ssh_review_keeps_the_cli_user_port_and_socket() {
        let cli = "ssh://login@studio:2222/run/rex.sock";
        let target = ssh_target(cli).unwrap();
        assert_eq!(target.dest, "login@studio");
        assert_eq!(target.port, Some(2222));
        assert_eq!(target.socket.as_deref(), Some("/run/rex.sock"));
        assert_eq!(ssh_target(&format!(" {cli} ")), Some(target.clone()));
        for other in ["ssh://studio:2222/run/rex.sock", "ssh://login@studio/run/rex.sock", "ssh://login@studio:2222"] {
            assert_ne!(ssh_target(other), Some(target.clone()));
        }
        assert!(ssh_target("https://studio").is_none());
    }

    #[test]
    fn stale_probe_cannot_update_a_closed_reopened_or_edited_form() {
        let modal = Modal::Host { editing: None };
        let probe = HostProbe { generation: 12, address: "ssh://studio:2222".to_owned() };
        assert!(probe.matches(12, Some(&modal), " ssh://studio:2222 "));
        assert!(!probe.matches(12, None, &probe.address));
        assert!(!probe.matches(12, Some(&modal), "ssh://studio"));
        assert!(!probe.matches(13, Some(&modal), &probe.address));
    }
}
