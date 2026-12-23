use super::*;

impl SettingsWindow {
    pub fn request_remove_device(
        &mut self,
        id: DeviceId,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !server::is_local(&self.server.local_endpoint) || self.server_state.busy.is_some() || self.modal.is_some() {
            return;
        }
        let name = session::display_name(name.as_deref());
        let endpoint = self.server.local_endpoint.clone();
        self.open_modal(Modal::ConfirmRemoveDevice { id, name, endpoint }, window, cx);
    }

    pub fn commit_remove_device(&mut self, id: DeviceId, endpoint: &str, cx: &mut Context<Self>) {
        if self.server.local_endpoint != endpoint {
            self.modal = None;
            self.server_modal_error = None;
            cx.notify();
            return;
        }
        if self.server_state.busy.is_some() {
            return;
        }
        let endpoint = self.server.local_endpoint.clone();
        if !server::is_local(&endpoint) {
            self.modal = None;
            self.toast("Server settings can only be changed on the local socket.", cx);
            return;
        }
        self.modal = None;
        self.server_modal_error = None;
        self.server_state.op_seq += 1;
        let seq = self.server_state.op_seq;
        self.server_state.busy = Some("Removing…");
        self.server_state.last_error = None;
        cx.notify();

        let id_for_work = id.clone();
        let rx = run_on_endpoint(endpoint.clone(), move |ctl| {
            Box::pin(async move {
                let connection = ctl.connection();
                session::pairing_remove(&ctl, connection, &id_for_work).await
            })
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Removal stopped.")));
            let outcome = match res {
                Ok(status) => RemoveOutcome::Removed(status),
                Err(err) => match PairingFailure::classify(&err) {
                    PairingFailure::Unknown => {
                        RemoveOutcome::Unconfirmed(reread_pairing_status(endpoint.clone()).await)
                    }
                    PairingFailure::NotFound => {
                        RemoveOutcome::AlreadyRemoved(reread_pairing_status(endpoint.clone()).await)
                    }
                    PairingFailure::Conflict => RemoveOutcome::Conflict,
                    _ => RemoveOutcome::Failed,
                },
            };
            let _ = this.update_in(cx, |sw, window, cx| {
                sw.finish_remove_device(&endpoint, seq, &id, outcome, window, cx);
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_remove_device(
        &mut self,
        endpoint: &str,
        seq: u64,
        id: &DeviceId,
        outcome: RemoveOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.server.local_endpoint != endpoint || self.server_state.op_seq != seq {
            return;
        }
        self.server_state.busy = None;
        let previous_ids: Vec<DeviceId> = self
            .server_state
            .ready_info()
            .and_then(|info| info.pairing.as_ref())
            .map(|pairing| pairing.devices.iter().map(|device| device.id.clone()).collect())
            .unwrap_or_default();

        match outcome {
            RemoveOutcome::Removed(status) => {
                self.set_pairing_status(Some(status));
                self.server_state.unconfirmed_pairing_removals.retain(|other| other != id);
                self.announce_pairing_notice("Removed device");
                self.toast("Removed device", cx);
            }
            RemoveOutcome::Unconfirmed(read) => {
                if let Ok(pairing) = read {
                    self.set_pairing_status(pairing);
                }
                if !self.server_state.unconfirmed_pairing_removals.contains(id) {
                    self.server_state.unconfirmed_pairing_removals.push(id.clone());
                }
                self.toast("Rex didn't confirm the removal", cx);
            }
            RemoveOutcome::AlreadyRemoved(read) => {
                match read {
                    Ok(pairing) => self.set_pairing_status(pairing),
                    Err(_) => self.remove_local_paired_device(id),
                }
                self.server_state.unconfirmed_pairing_removals.retain(|other| other != id);
                self.announce_pairing_notice("Removed device");
                self.toast("That device was already removed", cx);
            }
            RemoveOutcome::Conflict => {
                self.toast("Rex couldn't save its list of paired devices", cx);
            }
            RemoveOutcome::Failed => {
                self.toast("Rex couldn't remove the device", cx);
            }
        }
        let next = self.pairing_focus_after_removal(&previous_ids, id, cx);
        self.modal_prior_focus = Some(next.clone());
        next.focus(window, cx);
        cx.notify();
    }

    fn set_pairing_status(&mut self, pairing: Option<PairingStatus>) {
        if let ServerLiveLoad::Ready(info) = &mut self.server_state.load {
            info.pairing = pairing;
        }
    }

    fn remove_local_paired_device(&mut self, id: &DeviceId) {
        if let ServerLiveLoad::Ready(info) = &mut self.server_state.load
            && let Some(pairing) = info.pairing.as_mut()
        {
            pairing.devices.retain(|device| &device.id != id);
        }
    }

    fn announce_pairing_notice(&mut self, message: &'static str) {
        let seq = self.server_state.pairing_notice.map_or(0, |(_, seq)| seq) + 1;
        self.server_state.pairing_notice = Some((message, seq));
    }

    fn pairing_focus_after_removal(&self, previous_ids: &[DeviceId], removed: &DeviceId, cx: &App) -> FocusHandle {
        let devices = self
            .server_state
            .ready_info()
            .and_then(|info| info.pairing.as_ref())
            .map(|pairing| pairing.devices.as_slice())
            .unwrap_or(&[]);
        let enabled: Vec<&DeviceId> = devices
            .iter()
            .filter(|device| !self.server_state.unconfirmed_pairing_removals.contains(&device.id))
            .map(|device| &device.id)
            .collect();
        if enabled.is_empty() {
            return self.control_focus("srv-paired-heading", cx).tab_stop(false);
        }
        let old_index = previous_ids.iter().position(|other| other == removed).unwrap_or(0);
        let index = old_index.min(enabled.len() - 1);
        self.control_focus(remove_device_button_id(enabled[index]), cx)
    }
}
