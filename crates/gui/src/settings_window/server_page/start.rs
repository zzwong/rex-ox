use super::*;

impl SettingsWindow {
    /// Decides what **Start Server** offers after a status check. Only a
    /// **No listener** result at This Computer's default socket, or a **No
    /// server** result for an `ssh://` host without a socket, can lead to an
    /// enabled button, and only once a qualified launcher is identified.
    /// `flights` is `Flight::finished()` when the status check began.
    pub(super) fn offer_server_start(&mut self, flights: u64, cx: &mut Context<Self>) {
        if server_start::ssh::target(&self.server.local_endpoint).is_some() {
            let stopped = matches!(
                self.server_state.load,
                ServerLiveLoad::Unavailable { reason: ServerCheckFailure::NoServer, .. }
            );
            self.server_state.start = if stopped {
                let endpoint = self.server.local_endpoint.clone();
                self.identify_start_plan(flights, cx, move || {
                    Box::pin(async move { server_start::ssh::check(&endpoint).await.map(Plan::Ssh) })
                });
                StartOffer::Unavailable(server_start::Unavailable::CheckingHost)
            } else {
                StartOffer::DEFAULT
            };
            return;
        }
        let this_computer = server_start::default_endpoint(&self.server.local_endpoint, &self.local_server).is_some();
        let stopped = matches!(
            self.server_state.load,
            ServerLiveLoad::Unavailable { reason: ServerCheckFailure::NoListener, .. }
        );
        self.server_state.start = if !this_computer {
            StartOffer::Unavailable(server_start::Unavailable::NotThisComputer)
        } else if !stopped {
            StartOffer::DEFAULT
        } else {
            match server_start::precheck(&self.server.local_endpoint, &self.local_server) {
                Err(why) => StartOffer::Unavailable(why),
                Ok(socket) => {
                    self.identify_start_plan(flights, cx, move || {
                        Box::pin(async move {
                            server_start::identify().await.map(|launcher| Plan::Local { launcher, socket })
                        })
                    });
                    StartOffer::Unavailable(server_start::Unavailable::Checking)
                }
            }
        };
    }

    fn identify_start_plan(
        &mut self,
        flights: u64,
        cx: &mut Context<Self>,
        identify: impl FnOnce() -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Plan, server_start::Unavailable>> + Send>,
        > + Send
        + 'static,
    ) {
        let seq = self.server_state.op_seq;
        let endpoint = self.server.local_endpoint.clone();
        let rx = run_detached(identify, Err(server_start::Unavailable::UnknownBuild));
        cx.spawn(async move |this, cx| {
            let result = rx.await.unwrap_or(Err(server_start::Unavailable::UnknownBuild));
            let _ = this.update(cx, |sw, cx| {
                if sw.server.local_endpoint != endpoint
                    || sw.server_state.op_seq != seq
                    || !matches!(
                        sw.server_state.start,
                        StartOffer::Unavailable(
                            server_start::Unavailable::Checking | server_start::Unavailable::CheckingHost
                        )
                    )
                {
                    return;
                }
                sw.server_state.start = match result {
                    Ok(plan) => StartOffer::Ready { plan, flights },
                    Err(why) => StartOffer::Unavailable(why),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Replaces a **Start Server** offer that a finished start made stale.
    /// Returns whether the offer can still start.
    pub(super) fn start_offer_current(&mut self) -> bool {
        match self.server_state.start {
            StartOffer::Ready { flights, .. } if server_start::Flight::current(flights) => true,
            StartOffer::Ready { .. } if !server_start::Flight::active() => {
                self.server_state.start = StartOffer::Unavailable(server_start::Unavailable::Stale);
                false
            }
            _ => false,
        }
    }

    pub(in crate::settings_window) fn commit_server_start(&mut self, cx: &mut Context<Self>) {
        if self.server_state.busy.is_some() {
            return;
        }
        let StartOffer::Ready { plan, flights } = self.server_state.start.clone() else {
            self.modal = None;
            cx.notify();
            return;
        };

        let current = match &plan {
            Plan::Local { socket, .. } => {
                server_start::default_endpoint(&self.server.local_endpoint, &self.local_server).as_ref() == Some(socket)
            }
            Plan::Ssh(checked) => checked.is_for(&self.server.local_endpoint),
        };
        if !current {
            self.modal = None;
            self.server_state.start = StartOffer::Unavailable(server_start::Unavailable::NotThisComputer);
            cx.notify();
            return;
        }
        let flight = match server_start::Flight::begin(flights) {
            Ok(flight) => flight,
            Err(server_start::NotBegun::Busy) => {
                self.toast("Another Start Server is still running.", cx);
                return;
            }
            Err(server_start::NotBegun::Stale) => {
                self.server_state.start = StartOffer::Unavailable(server_start::Unavailable::Stale);
                self.modal = None;
                cx.notify();
                return;
            }
        };
        self.modal = None;
        self.server_modal_error = None;
        self.server_state.op_seq += 1;
        let seq = self.server_state.op_seq;
        self.server_state.busy = Some(STARTING_SERVER);
        self.server_state.start = StartOffer::Launching;
        self.server_state.last_error = None;
        self.server_uptime_task = None;
        let endpoint = self.server.local_endpoint.clone();
        let background = cx.background_executor().clone();
        cx.notify();

        let (launched_tx, launched_rx) = futures::channel::oneshot::channel();
        cx.spawn(async move |this, cx| {
            if launched_rx.await.is_ok() {
                let _ = this.update(cx, |sw, cx| {
                    if sw.server_state.op_seq == seq && sw.server_state.start == StartOffer::Launching {
                        sw.server_state.start = StartOffer::Confirming;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        let rx = {
            let endpoint = endpoint.clone();
            run_detached(
                move || {
                    Box::pin(async move {
                        let result = match &plan {
                            Plan::Local { launcher, socket } => {
                                start_and_confirm(launcher, socket, &endpoint, &background, launched_tx)
                                    .await
                                    .map(|info| (info, Answered::Ours))
                            }
                            Plan::Ssh(checked) => {
                                start_and_confirm_ssh(checked, &endpoint, &background, launched_tx).await
                            }
                        };
                        // The next start may begin once this one has fully finished.
                        drop(flight);
                        result
                    })
                },
                Err(Failure::Spawn),
            )
        };
        cx.spawn(async move |this, cx| {
            let result = rx.await.unwrap_or(Err(Failure::Unconfirmed));
            let _ = this.update(cx, |sw, cx| sw.finish_server_start(&endpoint, seq, result, cx));
        })
        .detach();
    }

    pub(super) fn finish_server_start(
        &mut self,
        endpoint: &str,
        seq: u64,
        result: Result<(LiveRead, Answered), Failure>,
        cx: &mut Context<Self>,
    ) {
        if self.server.local_endpoint != endpoint || self.server_state.op_seq != seq {
            return;
        }
        self.server_state.busy = None;
        match result {
            Ok((read, answered)) => {
                self.apply_live_server_info(read.info, read.pairing_policy, cx);
                match answered {
                    Answered::Ours => self.toast("Started the Rex server", cx),
                    Answered::Found => self.server_state.last_error = Some(FOUND_SERVER.to_owned()),
                    Answered::Other => self.server_state.last_error = Some(OTHER_SERVER.to_owned()),
                }
                // A window that couldn't attach to this server tries again,
                // as its Retry does.
                let endpoint = endpoint.to_owned();
                cx.defer(move |cx| {
                    for ws in crate::workspace::workspace_windows(cx) {
                        let _ = ws.update(cx, |ws, _, cx| ws.retry_after_server_start(&endpoint, cx));
                    }
                });
            }
            Err(failure) => {
                self.server_state.start = StartOffer::Failed;
                self.server_state.last_error = Some(failure.message());
            }
        }
        cx.notify();
    }
}
