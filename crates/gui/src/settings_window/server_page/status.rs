use super::*;

impl SettingsWindow {
    pub(crate) fn server_connection_restored(&mut self, endpoint: &str, cx: &mut Context<Self>) {
        if self.nav.current() == Page::Section(Section::Server)
            && server::same_server(&self.server.local_endpoint, endpoint)
            && !matches!(self.server_state.load, ServerLiveLoad::Unchecked)
            && matches!(self.server_state.busy, None | Some(CHECKING_SERVER_STATUS))
        {
            self.check_server_status(cx);
        }
    }

    pub fn maybe_refresh_server_status(&mut self, cx: &mut Context<Self>) {
        if self.server_state.busy.is_none() {
            self.refresh_server_status(cx);
        }
    }

    pub fn refresh_server_status(&mut self, cx: &mut Context<Self>) {
        if self.server_state.busy.is_some() {
            return;
        }
        self.server_state.unconfirmed_pairing_removals.clear();
        self.server_state.last_error = None;
        self.check_server_status(cx);
    }

    pub(super) fn check_server_status(&mut self, cx: &mut Context<Self>) {
        self.server_state.op_seq += 1;
        let seq = self.server_state.op_seq;
        let tailscale_events = self.server_state.tailscale_events;
        // Read before the check, so a start that finishes during it makes the
        // resulting offer stale.
        let flights = server_start::Flight::finished();
        let retained = match &self.server_state.load {
            ServerLiveLoad::Ready(info) => Some(RetainedPairing {
                pairing: info.pairing.clone(),
                policy: self.server_state.pairing_policy.clone(),
            }),
            ServerLiveLoad::Loading => self.server_state.retained_pairing.clone(),
            _ => None,
        };
        self.server_state.retained_pairing = retained;
        self.server_state.busy = Some(CHECKING_SERVER_STATUS);
        self.server_state.load = ServerLiveLoad::Loading;
        self.server_uptime_task = None;
        let endpoint = self.server.local_endpoint.clone();
        let local = server::is_local(&endpoint);
        let background = cx.background_executor().clone();
        cx.notify();

        let rx = run_on_endpoint(endpoint.clone(), move |ctl| {
            Box::pin(async move { read_live_info(&ctl, &background, local).await })
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Status check stopped.")));
            let _ = this.update(cx, |sw, cx| {
                sw.finish_server_check(&endpoint, seq, tailscale_events, flights, res, cx);
            });
        })
        .detach();
    }

    pub(super) fn finish_server_check(
        &mut self,
        endpoint: &str,
        seq: u64,
        tailscale_events: u64,
        flights: u64,
        result: anyhow::Result<LiveRead>,
        cx: &mut Context<Self>,
    ) {
        if self.server.local_endpoint != endpoint || self.server_state.op_seq != seq {
            return;
        }
        self.server_state.busy = None;
        // The status reply can predate a Tailscale event delivered on the workspace connection.
        if self.server_state.tailscale_events != tailscale_events {
            self.check_server_status(cx);
            return;
        }
        self.server_state.retained_pairing = None;
        match result {
            Ok(read) => self.apply_live_server_info(read.info, read.pairing_policy, cx),
            Err(err) => self.apply_server_load_error(&err),
        }
        self.offer_server_start(flights, cx);
        cx.notify();
    }

    pub(super) fn apply_server_load_error(&mut self, err: &anyhow::Error) {
        self.server_uptime_task = None;
        self.server = ServerSnapshot::detect(Some(&self.server.local_endpoint));
        self.server_state.load = ServerLiveLoad::from_error(err);
        self.server_state.start = StartOffer::DEFAULT;
        self.server_state.pairing_policy = None;
    }

    pub(super) fn apply_live_server_info(
        &mut self,
        info: ServerLiveInfo,
        pairing_policy: Option<PairingPolicy>,
        cx: &mut Context<Self>,
    ) {
        if self.server_state.ready_info().is_none_or(|old| old.status.started_at != info.status.started_at) {
            self.server_uptime_task = None;
        }
        if let Some(v) = &info.version {
            self.report.server = Some(v.clone());
        }
        if server_start::default_endpoint(&self.server.local_endpoint, &self.local_server).is_some()
            && let Some(installed) = &info.installed
            && let Some(image) = installed.image
        {
            server_start::remember_running(&installed.path, image);
        }
        self.server_state.start = StartOffer::DEFAULT;
        sync_tailscale_snapshot(&mut self.server, info.status.tailscale.as_ref());
        self.server_state.load = ServerLiveLoad::Ready(Box::new(info));
        self.server_state.pairing_policy = pairing_policy;
        self.sync_server_uptime_timer(cx);
        self.sync_pair_sheet_after_status();
    }

    pub(in crate::settings_window) fn sync_server_uptime_timer(&mut self, cx: &Context<Self>) {
        let Some(info) =
            self.server_state.ready_info().filter(|_| self.nav.current() == Page::Section(Section::Server))
        else {
            self.server_uptime_task = None;
            return;
        };
        if self.server_uptime_task.is_some() {
            return;
        }
        let Some(started_at) = crate::activity::parse_rfc3339(&info.status.started_at) else {
            return;
        };
        self.server_uptime_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let delay = next_server_uptime_update(started_at, SystemTime::now());
                cx.background_executor().timer(delay).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    pub(crate) fn invalidate_tailscale_status(&mut self, endpoint: &str, cx: &mut Context<Self>) {
        if server::same_server(&self.server.local_endpoint, endpoint) {
            self.server_state.tailscale_events += 1;
            self.maybe_refresh_server_status(cx);
        }
    }

    pub fn apply_tailscale_status(&mut self, endpoint: &str, ts: TailscaleStatus, cx: &mut Context<Self>) {
        if !server::same_server(&self.server.local_endpoint, endpoint) {
            return;
        }
        self.server_state.tailscale_events += 1;
        sync_tailscale_snapshot(&mut self.server, Some(&ts));
        if let ServerLiveLoad::Ready(info) = &mut self.server_state.load {
            info.status.tailscale = Some(ts);
        }
        cx.notify();
    }
}
