use gpui_kit::{prelude::*, *};
use rex_core::session;
use serde_json::{Value, json};

use super::{Link, Msg, Workspace, workspace_windows};

impl Workspace {
    /// What Copy Version Info, Copy Debug Info and Settings > Developer say
    /// about this window: its own build, the server's, and the desktop.
    pub(super) fn report(&self, window: &Window) -> crate::diagnostics::Report {
        let mut r = crate::diagnostics::local(
            self.endpoint(),
            self.installed_control().is_some(),
            matches!(window.window_decorations(), Decorations::Client { .. }),
        );
        r.server = self.server_version.clone();
        if let Some(ctl) = self.installed_control() {
            r.connection = ctl.connection_info();
            r.resolved_transport = ctl.resolved_transport();
        }
        r.gpu = window.gpu_specs().map(|specs| crate::diagnostics::Gpu {
            device: specs.device_name,
            driver: specs.driver_name,
            driver_info: specs.driver_info,
        });
        r
    }

    /// Opens Settings at `section` and runs `f` on it once it's up, whether
    /// this window or another opened it.
    pub(super) fn in_settings(
        &mut self,
        section: crate::settings_window::Section,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(
            &mut crate::settings_window::SettingsWindow,
            &mut Window,
            &mut Context<crate::settings_window::SettingsWindow>,
        ) + 'static,
    ) {
        self.open_settings(Some(section), window, cx);
        Self::with_open_settings(cx, f);
    }

    pub(crate) fn open_add_host_settings(
        &mut self,
        selected: Option<(crate::tailnet::TailnetList, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_with_host_refresh(Some(crate::settings_window::Section::RemoteHosts), false, window, cx);
        Self::with_open_settings(cx, move |sw, window, cx| {
            if let Some((list, id)) = selected {
                sw.open_tailnet_host(list, &id, window, cx);
            } else {
                sw.open_host_modal(None, window, cx);
            }
        });
    }

    pub(super) fn with_open_settings(
        cx: &mut Context<Self>,
        f: impl FnOnce(
            &mut crate::settings_window::SettingsWindow,
            &mut Window,
            &mut Context<crate::settings_window::SettingsWindow>,
        ) + 'static,
    ) {
        cx.defer(move |cx| {
            let open = cx.windows().into_iter().find_map(|w| w.downcast::<crate::settings_window::SettingsWindow>());
            if let Some(handle) = open {
                let _ = handle.update(cx, f);
            }
        });
    }

    pub(super) fn show_theme_import_request(
        &mut self,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), crate::remote::Refusal> {
        use crate::{
            remote::{Code, Refusal},
            settings_window::{Section, SettingsWindow},
        };
        let open = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>());
        let handle = match open {
            Some(handle) => handle,
            None => {
                self.open_settings(Some(Section::Themes), window, cx);
                self.settings_window.ok_or_else(|| Refusal::new(Code::Internal, "Could not open Settings."))?
            }
        };
        handle
            .update(cx, |sw, window, cx| sw.open_theme_import_request(path, window, cx))
            .map_err(|_| Refusal::new(Code::Internal, "Could not reach the Settings window."))?
            .map_err(|why| Refusal::new(Code::Refused, why))
    }

    /// Runs a host action on the host `asked` names. Connect, Disconnect
    /// and Remove are Settings > Remote Hosts' Resume, Pause and Remove, so
    /// they ask first where those do.
    pub(super) fn host_action(
        &mut self,
        verb: crate::host_picker::HostVerb,
        asked: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::{host_picker::HostVerb, settings_window::model::HostAction};
        let hosts = self.listed_hosts();
        let Some(host) = crate::host_picker::find(&hosts, asked).cloned() else {
            let endpoint = crate::host_picker::redacted_endpoint_label(asked);
            let label = endpoint.as_deref().unwrap_or(asked);
            self.toast(format!("No host named “{label}”"), true);
            cx.notify();
            return;
        };
        let action = match verb {
            HostVerb::Switch => {
                return self.switch_host_to(host.address, host.name, session::HostTarget::Default, window, cx);
            }
            HostVerb::NewSession => {
                let target = session::HostTarget::CreateSession(None);
                return self.switch_host_to(host.address, host.name, target, window, cx);
            }
            HostVerb::Connect if !host.paused => Err(format!("{} is connected", host.name)),
            HostVerb::Disconnect if host.paused => Err(format!("{} is disconnected", host.name)),
            HostVerb::Connect => Ok(HostAction::Resume),
            HostVerb::Disconnect => Ok(HostAction::Pause),
            HostVerb::Remove => Ok(HostAction::Remove),
        };
        let (action, id) = match (action, host.remote_id) {
            (Ok(action), Some(id)) => (action, id),
            (Err(why), _) => {
                self.toast(why, false);
                cx.notify();
                return;
            }
            (Ok(_), None) => {
                self.toast(format!("{} isn't one of the remote hosts", host.name), true);
                cx.notify();
                return;
            }
        };
        self.in_settings(crate::settings_window::Section::RemoteHosts, window, cx, move |sw, window, cx| {
            sw.run_host_action(&id, action, window, cx);
        });
    }

    pub(super) fn reload_config(&self) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            let msg = match ctl.call("server.config_reload", json!({})).await {
                Ok(v) => match crate::server_keymap::problems(&v["diagnostics"]).as_slice() {
                    [] => Msg::Note("Reloaded the config file".to_owned()),
                    [one] => Msg::Status(one.clone()),
                    [first, rest @ ..] => Msg::Status(format!("{first} (and {} more)", rest.len())),
                },
                Err(e) => Msg::Status(format!("Reload Config: {e:#}")),
            };
            let _ = tx.send(msg);
        });
    }

    /// Opens Settings. `requested` names a page the caller needs; without
    /// one an open window stays where it is, and a new one opens on the page
    /// last shown in this run, or General on the first open.
    pub fn open_settings(
        &mut self,
        requested: Option<crate::settings_window::Section>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_with_host_refresh(requested, true, window, cx);
    }

    pub(super) fn open_settings_with_host_refresh(
        &mut self,
        requested: Option<crate::settings_window::Section>,
        refresh_remote_hosts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One Settings window serves every workspace window, so two can't
        // write the settings file over each other.
        let open: Vec<WindowHandle<crate::settings_window::SettingsWindow>> =
            cx.windows().into_iter().filter_map(|w| w.downcast()).collect();
        let source = cx.entity();
        for handle in open {
            let home_sync = self.home_sync.clone();
            let reopened = handle.update(cx, |sw, w, cx| {
                sw.set_shortcut_source(&source, self.current_shortcut_map(), cx);
                sw.sync_home_state_from_workspace(home_sync, cx);
                if let Some(page) = crate::settings_window::model::page_on_invoke(
                    requested,
                    true,
                    crate::settings_window::model::last_page(),
                ) {
                    sw.navigate_with_host_refresh(page, refresh_remote_hosts, cx);
                }
                w.activate_window();
            });
            if reopened.is_ok() {
                self.settings_window = Some(handle);
                return;
            }
        }
        self.settings_window = None;
        let Some(initial) =
            crate::settings_window::model::page_on_invoke(requested, false, crate::settings_window::model::last_page())
        else {
            return;
        };
        let on_change: crate::settings_window::SettingsChangeHook = Box::new(move |next, cx| {
            crate::notify::Notifier::update_tailscale_preferences(&next, cx);
            cx.defer(move |cx| {
                for ws in workspace_windows(cx) {
                    let next = next.clone();
                    let _ = ws.update(cx, |ws, window, cx| ws.apply_settings_from_window(next, window, cx));
                }
            });
        });
        match crate::settings_window::open_linked_window(
            initial,
            refresh_remote_hosts,
            self.settings.clone(),
            Some(self.endpoint().to_owned()),
            self.local_server.clone(),
            self.home_sync.clone(),
            self.report(window),
            on_change,
            cx,
        ) {
            Ok(handle) => {
                let _ = handle.update(cx, |sw, _, cx| {
                    sw.set_shortcut_source(&source, self.current_shortcut_map(), cx);
                });
                self.settings_window = Some(handle);
            }
            Err(error) => {
                self.toast(crate::window_open::report_failure("Settings", &error), true);
                cx.notify();
            }
        }
    }

    /// Shows About, or brings the window already showing it forward: one
    /// About serves every workspace, since its facts are the same for all.
    pub(super) fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = crate::about::open_or_raise(self.report(window), self.saved_theme.clone(), cx) {
            self.toast(crate::window_open::report_failure("About", &error), true);
            cx.notify();
        }
    }

    /// Shows About and has it start the verified update check, for the
    /// update notice's **Install update…**. Returns whether About is showing.
    pub(crate) fn open_about_and_check(&mut self, version: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let opened = crate::about::open_and_check(self.report(window), self.saved_theme.clone(), version, cx);
        if let Err(error) = &opened {
            self.toast(crate::window_open::report_failure("About", error), true);
            cx.notify();
        }
        opened.is_ok()
    }

    pub(crate) fn diagnostics_target(&self, window: WindowId, entity: EntityId) -> crate::diagnostics_window::Target {
        use crate::diagnostics_window::{ConnectionId, Link as DiagnosticLink, Target};
        let link = if self.current_control(self.accepted_epoch()) {
            DiagnosticLink::Connected(ConnectionId { control: self.incarnation(), epoch: self.accepted_epoch() })
        } else {
            match self.status() {
                Link::Connecting => DiagnosticLink::Connecting,
                Link::Up | Link::Lost(_) | Link::Restored(_) => DiagnosticLink::Reconnecting,
                Link::Failed(_) | Link::StartupFailed(_) | Link::Paused { .. } | Link::Disconnected { .. } => {
                    DiagnosticLink::Disconnected
                }
            }
        };
        let destination = self.receipt_destination(window, entity);
        Target {
            id: destination.workspace,
            destination_epoch: destination.epoch,
            label: format!("{} on {}", self.session_label(), self.current_host_name()),
            endpoint: self.endpoint().to_owned(),
            link,
        }
    }

    /// Opens or raises the shared Diagnostics window on the invoking connection.
    pub(super) fn open_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // This workspace is leased during the command, so Diagnostics cannot look it up yet.
        let target = self.diagnostics_target(window.window_handle().window_id(), cx.entity_id());
        if let Err(error) = crate::diagnostics_window::open(target, self.saved_theme.clone(), cx) {
            self.toast(crate::window_open::report_failure("Diagnostics", &error), true);
            cx.notify();
        }
    }

    pub(super) fn publish_server_version(&mut self, v: session::ServerVersion, cx: &mut Context<Self>) {
        self.server_version = Some(v.clone());
        let endpoint = self.endpoint().to_owned();
        cx.defer(move |cx| {
            let settings =
                cx.windows().into_iter().find_map(|w| w.downcast::<crate::settings_window::SettingsWindow>());
            if let Some(handle) = settings {
                let _ = handle.update(cx, |sw, _, cx| sw.set_server_version(&endpoint, v, cx));
            }
        });
    }

    pub(super) fn on_tailscale_status(&mut self, ev: &Value, cx: &mut Context<Self>) {
        let ts = session::TailscaleStatus::parse(&ev["payload"]);
        let endpoint = self.endpoint().to_owned();
        cx.defer(move |cx| {
            let settings =
                cx.windows().into_iter().find_map(|w| w.downcast::<crate::settings_window::SettingsWindow>());
            if let Some(handle) = settings {
                let _ = handle.update(cx, |sw, _, cx| sw.apply_tailscale_status(&endpoint, ts, cx));
            }
        });
    }
}
