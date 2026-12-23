use super::*;

impl SettingsWindow {
    pub(super) fn open_server_confirm(&mut self, action: ServerAction, window: &mut Window, cx: &mut Context<Self>) {
        let ssh_start = action == ServerAction::Start
            && matches!(self.server_state.start, StartOffer::Ready { plan: Plan::Ssh(_), .. });
        if !server::is_local(&self.server.local_endpoint) && !ssh_start {
            self.toast("Server settings can only be changed on the local socket.", cx);
            return;
        }
        if self.server_state.busy.is_some() {
            return;
        }
        if action == ServerAction::Start && !self.start_offer_current() {
            cx.notify();
            return;
        }
        if self.modal == Some(Modal::Pair) {
            self.end_pair_sheet_on_modal_close(cx);
        }
        self.enter_modal_focus(window, cx);
        self.server_modal_error = None;
        let current_ts = self.server_state.ready_info().and_then(|i| i.status.tailscale.as_ref());
        match action {
            ServerAction::TailscaleEnable => {
                self.ts_enable_limit_access = current_ts.is_none_or(TailscaleStatus::limit_access);
                let host = current_ts.and_then(TailscaleStatus::short_hostname).unwrap_or("");
                self.ts_hostname_input.update(cx, |s, cx| s.set_value(host, window, cx));
            }
            ServerAction::TailscaleRename => {
                let host = current_ts.and_then(TailscaleStatus::short_hostname).unwrap_or("");
                self.ts_hostname_input.update(cx, |s, cx| {
                    s.set_value(host, window, cx);
                    s.focus(window, cx);
                });
            }
            _ => {}
        }
        self.modal = Some(Modal::ConfirmServer(action));
        cx.notify();
    }

    pub fn commit_server_action(&mut self, action: ServerAction, cx: &mut Context<Self>) {
        if action == ServerAction::Start {
            self.commit_server_start(cx);
            return;
        }
        let endpoint = self.server.local_endpoint.clone();
        if !server::is_local(&endpoint) {
            self.modal = None;
            self.toast("Server settings can only be changed on the local socket.", cx);
            return;
        }
        if self.server_state.busy.is_some() {
            return;
        }

        let validated_hostname = match action {
            ServerAction::TailscaleEnable => {
                let raw = self.ts_hostname_input.read(cx).value().trim().to_owned();
                if raw.is_empty() {
                    None
                } else {
                    match validate_tailscale_hostname(&raw) {
                        Ok(h) => Some(h),
                        Err(msg) => {
                            self.server_modal_error = Some(msg.to_owned());
                            cx.notify();
                            return;
                        }
                    }
                }
            }
            ServerAction::TailscaleRename => {
                let raw = self.ts_hostname_input.read(cx).value().to_string();
                match validate_tailscale_hostname(&raw) {
                    Ok(h) => Some(h),
                    Err(msg) => {
                        self.server_modal_error = Some(msg.to_owned());
                        cx.notify();
                        return;
                    }
                }
            }
            _ => None,
        };
        let allow_tailnet_members = !self.ts_enable_limit_access;

        self.modal = None;
        self.server_modal_error = None;
        self.server_state.op_seq += 1;
        let seq = self.server_state.op_seq;
        self.server_state.busy = Some(match action {
            ServerAction::Start => STARTING_SERVER,
            ServerAction::Stop => "Stopping…",
            _ => "Updating Tailscale…",
        });
        let tailscale_events = self.server_state.tailscale_events;
        self.server_state.last_error = None;
        let local = server::is_local(&endpoint);
        let background = cx.background_executor().clone();
        cx.notify();

        let rx = run_on_endpoint(endpoint, move |ctl| {
            Box::pin(async move {
                match action {
                    ServerAction::Start => anyhow::bail!("Start Server runs without a connection."),
                    ServerAction::Stop => {
                        session::server_stop(&ctl, false).await?;
                        Ok(ServerOpResult::Stopped)
                    }
                    ServerAction::TailscaleEnable => {
                        session::server_tailscale_enable(&ctl, validated_hostname.as_deref(), allow_tailnet_members)
                            .await?;
                        let info = Box::new(read_live_info(&ctl, &background, local).await?);
                        Ok(ServerOpResult::Updated { toast: "Enabled built-in Tailscale", info })
                    }
                    ServerAction::TailscaleDisable => {
                        session::server_tailscale_disable(&ctl).await?;
                        let info = Box::new(read_live_info(&ctl, &background, local).await?);
                        Ok(ServerOpResult::Updated { toast: "Disabled built-in Tailscale", info })
                    }
                    ServerAction::TailscaleSetLimitAccess { limit_to_account } => {
                        session::server_tailscale_enable(&ctl, None, !limit_to_account).await?;
                        let info = Box::new(read_live_info(&ctl, &background, local).await?);
                        Ok(ServerOpResult::Updated {
                            toast: if limit_to_account {
                                "Limited Tailscale access to your account"
                            } else {
                                "Allowed tailnet members"
                            },
                            info,
                        })
                    }
                    ServerAction::TailscaleLogin => {
                        session::server_tailscale_login(&ctl).await?;
                        let info = Box::new(read_live_info(&ctl, &background, local).await?);
                        Ok(ServerOpResult::Updated { toast: "Requested Tailscale sign-in link", info })
                    }
                    ServerAction::TailscaleLogout => {
                        session::server_tailscale_logout(&ctl).await?;
                        let info = Box::new(read_live_info(&ctl, &background, local).await?);
                        Ok(ServerOpResult::Updated { toast: "Signed out of Tailscale", info })
                    }
                    ServerAction::TailscaleRename => {
                        let host = validated_hostname.as_deref().unwrap_or_default();
                        session::server_tailscale_rename(&ctl, host).await?;
                        let info = Box::new(read_live_info(&ctl, &background, local).await?);
                        Ok(ServerOpResult::Updated { toast: "Renamed Tailscale device", info })
                    }
                }
            })
        });

        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Server action stopped.")));
            let _ = this.update(cx, |sw, cx| {
                if sw.server_state.op_seq != seq {
                    return;
                }
                sw.server_state.busy = None;
                match res {
                    Ok(ServerOpResult::Stopped) => {
                        // A Stop acknowledgement is not a status observation. Probing a
                        // socket-activated service here could immediately start it again.
                        sw.server_uptime_task = None;
                        sw.server = ServerSnapshot::detect(Some(&sw.server.local_endpoint));
                        sw.server_state.load = ServerLiveLoad::Unchecked;
                        sw.server_state.start = StartOffer::DEFAULT;
                        sw.toast("Stop requested. Refresh to check server status.", cx);
                    }
                    Ok(ServerOpResult::Updated { toast, info }) => {
                        if sw.server_state.tailscale_events == tailscale_events {
                            sw.apply_live_server_info(info.info, info.pairing_policy, cx);
                        }
                        sw.toast(toast, cx);
                    }
                    Err(err) => {
                        let lost_status = matches!(
                            ServerCheckFailure::from_error(&err),
                            ServerCheckFailure::NoListener | ServerCheckFailure::Incompatible(_)
                        );
                        if lost_status {
                            sw.apply_server_load_error(&err);
                        }
                        if !lost_status || sw.modal == Some(Modal::Pair) {
                            sw.server_state.last_error = Some(format!("{err:#}"));
                        }
                        sw.toast("Server action failed", cx);
                    }
                }
                if !matches!(action, ServerAction::Stop)
                    && (sw.server_state.tailscale_events != tailscale_events || sw.modal == Some(Modal::Pair))
                    && !matches!(sw.server_state.load, ServerLiveLoad::Unchecked)
                {
                    // Recheck the current state without clearing an action error or retrying the action.
                    sw.check_server_status(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn commit_client_label(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.client_label_input.read(cx).value().to_string();
        match validate_client_label(&raw) {
            Ok(clean) => {
                self.client_label_error = None;
                if raw != clean {
                    self.client_label_input.update(cx, |s, cx| s.set_value(clean.clone(), window, cx));
                }
                self.data.client_label = clean.clone();
                if self.save_and_notify(cx) {
                    self.toast(if clean.is_empty() { "Cleared client label" } else { "Saved client label" }, cx);
                }
            }
            Err(msg) => {
                self.client_label_error = Some(msg.to_owned());
                cx.notify();
            }
        }
    }
}
