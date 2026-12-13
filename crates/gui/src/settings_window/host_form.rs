use gpui_kit::{App, Context, Window, WindowHandle};
use rex_core::{
    control::{self, ProbeError},
    hosts::{HOST_LIST_CHANGED, HostEditPreflight, HostPutResponse, HostsError, ServerHost},
    server,
};

#[cfg(test)]
use super::host_discovery;
use super::{KeyReview, Modal, Page, Section, SettingsWindow, host_add, ssh_target};
use crate::{
    home_sync::{HOME_SYNC_TIMEOUT, HOST_WRITES, HomeSyncState, SyncedHostMeta},
    settings::{HostIcon, RemoteHost, Settings},
    workspace::workspace_windows,
};

/// How the Add/Edit Remote Host form's Test button ended.
pub enum HostTest {
    Idle,
    Testing,
    Ok(String),
    Running {
        listeners: Vec<rex_core::session::ServerListener>,
        https: Option<String>,
        connected_at: Option<String>,
    },
    Failed(String),
    /// An SSH host whose key isn't trusted yet, which the form can review.
    UntrustedKey(String),
}

impl HostTest {
    pub(super) fn can_review_key(&self, from_startup: bool) -> bool {
        matches!(self, Self::UntrustedKey(_)) || (from_startup && matches!(self, Self::Idle))
    }
}

fn startup_host_row<'a>(
    hosts: &'a [RemoteHost],
    saved_id: Option<&str>,
) -> Result<Option<&'a RemoteHost>, &'static str> {
    saved_id
        .map(|id| hosts.iter().find(|host| host.id == id).ok_or("That host is no longer in Remote Hosts."))
        .transpose()
}

fn startup_host_form_matches(modal: &Modal, saved_id: Option<&str>, draft: &str, address: &str) -> bool {
    matches!(modal, Modal::Host { editing } if editing.as_deref() == saved_id)
        && rex_core::server::same_server(draft, address)
}

/// Snapshot of a synced host captured when the Edit modal opens, used to
/// detect concurrent modifications on the server before `hosts.put`.
#[derive(Clone, Debug)]
pub struct HostEditContext {
    original: RemoteHost,
    pub origin_address: String,
    pub origin_canonical: String,
    pub is_local_server: bool,
    pub source: Option<String>,
    pub guard: rex_core::hosts::EditGuard,
    conflict: Option<String>,
}

impl HostEditContext {
    fn observe_list(&mut self, home: &HomeSyncState) {
        let hash = if self.is_local_server { &home.local_hash } else { &home.home_hash };
        let home_changed = !self.is_local_server
            && home.home_canonical.as_ref().is_some_and(|origin| *origin != self.origin_canonical);
        if home_changed || matches!((&self.guard.expected_list_hash, hash), (Some(old), Some(new)) if old != new) {
            self.invalidate(HOST_LIST_CHANGED);
        }
    }

    fn invalidate(&mut self, reason: &str) {
        self.conflict.get_or_insert_with(|| format!("{reason} Your draft is still here. Reopen Edit to try again."));
    }
}

fn publish_confirmed_edit(
    edit: &HostEditContext,
    host: ServerHost,
    address: String,
    icon: HostIcon,
    cx: &mut App,
) -> Result<(), String> {
    let path = Settings::settings_path()
        .ok_or_else(|| "The host was saved on the server. Could not find the settings file.".to_owned())?;
    let address = rex_core::hosts::synced_endpoint(&edit.origin_address, &host.endpoints).unwrap_or(address);
    // A reply that names the row This Computer would add a second row that reads
    // as the local server, so the name the row already has stays.
    let name = rex_core::hosts::synced_name(&host.label, &edit.original.name);
    let icon = host.icon.as_deref().and_then(HostIcon::parse).unwrap_or(icon);
    // The reply confirms one row. Other rows and the list hash belong to the latest list read.
    let mut home = cx
        .windows()
        .into_iter()
        .filter_map(|w| w.downcast::<SettingsWindow>())
        .find_map(|w| w.read(cx).ok().map(|sw| sw.home_sync.clone()))
        .or_else(|| workspace_windows(cx).into_iter().find_map(|w| w.read(cx).ok().map(|ws| ws.home_sync.clone())));
    let mut refresh = home.as_ref().and_then(|home| home.meta.get(&host.id)).is_some_and(|meta| {
        meta.origin_canonical == edit.origin_canonical
            && meta.raw != host.raw
            && Some(&meta.raw) != edit.guard.expected_raw.as_ref()
    });
    let snapshot = Settings::update_remote_hosts(&path, |rows| {
        let row = rows
            .iter_mut()
            .find(|row| {
                row.id == edit.original.id
                    && row.id == host.id
                    && row.home_key.as_deref() == Some(&edit.origin_canonical)
            })
            .ok_or_else(|| "That host changed in another window".to_owned())?;
        // A list read or another window can commit a later version while the reply is in flight.
        let fields = (&row.name, &row.address, row.icon);
        let original = &edit.original;
        if fields != (&original.name, &original.address, original.icon) && fields != (&name, &address, icon) {
            refresh = true;
        }
        if refresh {
            return Ok(());
        }
        row.name = name.clone();
        row.address = address.clone();
        row.icon = icon;
        Ok(())
    })
    .map_err(|err| format!("The host was saved on the server. {err}"))?;

    if refresh {
        host_add::broadcast(snapshot, None, cx);
        host_add::refresh_host_list(cx);
        return Ok(());
    }
    forget_edited_host(&edit.original.address, &address);
    if let Some(home) = &mut home {
        home.meta.insert(
            host.id.clone(),
            SyncedHostMeta::from_server_host(&edit.origin_address, &edit.origin_canonical, edit.is_local_server, &host),
        );
    }
    host_add::broadcast(snapshot, home, cx);
    Ok(())
}

fn finish_shared_edit(
    source: WindowHandle<SettingsWindow>,
    form: u64,
    edit: &HostEditContext,
    address: String,
    icon: HostIcon,
    result: Result<HostPutResponse, HostsError>,
    cx: &mut App,
) {
    match result {
        Ok(response) => {
            let saved = publish_confirmed_edit(edit, response.host, address, icon, cx);
            let _ = source.update(cx, |sw, _, cx| {
                let active = sw.is_saving_host_form(form);
                if active {
                    sw.close_modal(cx);
                }
                match saved {
                    Ok(()) if active => sw.toast("Saved host", cx),
                    Err(err) => sw.toast(err, cx),
                    Ok(()) => {}
                }
            });
        }
        Err(HostsError::UnconfirmedWrite { fresh_list }) => {
            let _ = source.update(cx, |sw, _, cx| {
                if sw.is_saving_host_form(form) {
                    sw.close_modal(cx);
                }
                let message = if let Some(list) = fresh_list {
                    if !sw.reconcile_from_single_server_list(edit, &list, cx) {
                        return;
                    }
                    "Save reply lost. Remote Hosts shows the refreshed list."
                } else {
                    host_add::EDIT_UNKNOWN
                };
                sw.toast(message, cx);
                sw.sync_home_hosts(true, cx);
            });
        }
        Err(err) => {
            let _ = source.update(cx, |sw, _, cx| {
                if sw.is_saving_host_form(form) {
                    sw.host_saving = false;
                    sw.host_error = Some(err.user_message());
                    if matches!(err, HostsError::Conflict(_)) {
                        sw.sync_home_hosts(true, cx);
                    }
                    cx.notify();
                }
            });
        }
    }
    SettingsWindow::prune_after_host_rpc(&edit.origin_address, cx);
}

fn same_host_details(a: &RemoteHost, b: &RemoteHost) -> bool {
    a.id == b.id && a.name == b.name && a.address == b.address && a.icon == b.icon && a.home_key == b.home_key
}

const LOCAL_EDIT_CONFLICT: &str = "That host changed in another window. Reopen Edit to see its current settings.";

fn forget_edited_host(previous: &str, saved: &str) {
    server::forget_bare_host(previous);
    if previous != saved {
        server::forget_bare_host(saved);
    }
}

fn host_test_failure_message(e: &anyhow::Error) -> String {
    control::handshake_failure_detail(e).unwrap_or_else(|| {
        if let Some(ssh) = e.downcast_ref::<rex_core::ssh::SshError>() {
            return ssh.to_string();
        }
        match control::classify_probe_error(e) {
            ProbeError::InvalidCertificate(problem) => problem.detail().into(),
            ProbeError::AuthRequired => "The server denied access. Check your access and test again.".into(),
            ProbeError::TimedOut => "The server took too long to answer. Check the address and test again.".into(),
            kind @ (ProbeError::ConnectionRefused
            | ProbeError::Unreachable
            | ProbeError::ConnectionLost
            | ProbeError::Tls) => {
                format!("{}. Check the address and test again.", kind.label())
            }
            _ => "Could not connect to Rex. Check the address and test again.".into(),
        }
    })
}

impl SettingsWindow {
    pub(crate) fn is_editing_host(&self) -> bool {
        matches!(self.modal, Some(Modal::Host { editing: Some(_) }))
    }

    fn is_saving_host_form(&self, form: u64) -> bool {
        self.host_saving && self.host_discovery.form == form && self.is_editing_host()
    }

    /// Opens the remote host form on the host `editing`, or empty.
    pub fn open_host_modal(&mut self, editing: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_host_form(editing, None, window, cx);
    }

    pub(super) fn open_host_form(
        &mut self,
        editing: Option<String>,
        chosen: Option<(crate::tailnet::TailnetList, &str)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Raising Settings must not abandon a form. A palette choice is an
        // explicit address change if an add form is already open.
        if matches!(&self.modal, Some(Modal::Host { editing: active }) if self.host_saving || (active == &editing && chosen.is_none()))
        {
            return;
        }
        let keep_fields = chosen.is_some() && matches!(self.modal, Some(Modal::Host { editing: None }));
        let host = match editing.as_deref() {
            Some(id) => match self.data.remote_hosts.iter().find(|h| h.id == id) {
                Some(h) => Some(h.clone()),
                None => return,
            },
            None => None,
        };
        if !keep_fields {
            self.load_host_form(host.as_ref(), "", window, cx);
        }
        self.show_host_form(host, window, cx);
        if editing.is_none() {
            self.begin_host_discovery(chosen, window, cx);
        }
        cx.notify();
    }

    /// Opens the saved row by ID, or prefills Add Remote Host for an unsaved address.
    /// An already open form is reused only for the same target, without touching its draft.
    pub(crate) fn open_startup_host(
        &mut self,
        saved_id: Option<String>,
        address: &str,
        review_key: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.pending_theme_write.is_some() || self.theme_import_task.is_some() {
            return Err("Finish the open Settings dialog first.");
        }
        let host = startup_host_row(&self.data.remote_hosts, saved_id.as_deref())?.cloned();
        let address = address.trim();
        let form_address = host.as_ref().map_or(address, |host| host.address.as_str());
        let draft = self.host_address_input.read(cx).value();
        if let Some(modal) = &self.modal
            && (self.host_saving
                || self.host_guard_loading
                || !startup_host_form_matches(modal, saved_id.as_deref(), draft.as_ref(), form_address))
        {
            return Err("Finish the open Settings dialog first.");
        }
        if review_key {
            let expected = ssh_target(address).ok_or("That address is not an SSH host.")?;
            let selected = if self.modal.is_some() { draft.as_ref() } else { form_address };
            if ssh_target(selected).as_ref() != Some(&expected) {
                return Err("The host address changed. Check it in Remote Hosts before reviewing its key.");
            }
            if self.host_test_busy {
                return Err("A host test is still running. Try Review Host Key again when it finishes.");
            }
        }
        if self.modal.is_none() {
            self.load_host_form(host.as_ref(), address, window, cx);
            self.show_host_form(host, window, cx);
            if saved_id.is_none() {
                self.begin_host_discovery(None, window, cx);
            }
            cx.notify();
        }
        if review_key {
            self.begin_host_key_review(true, cx);
        }
        Ok(())
    }

    fn show_host_form(&mut self, host: Option<RemoteHost>, window: &mut Window, cx: &mut Context<Self>) {
        self.enter_modal_focus(window, cx);
        let editing = host.is_some();
        self.host_discovery.reset();
        self.reset_host_probes();
        self.host_error = None;
        self.host_saving = false;
        self.host_guard_loading = false;
        self.host_edit_guard = host.as_ref().and_then(|h| self.host_edit_context(h));
        self.local_edit_base = host.as_ref().filter(|h| h.home_key.is_none()).cloned();
        self.modal = Some(Modal::Host { editing: host.map(|h| h.id) });
        if self.host_edit_guard.as_ref().is_some_and(|c| !c.guard.has_baseline()) {
            self.load_edit_baseline(window, cx);
        }
        if self.nav.current() != Page::Section(Section::RemoteHosts) {
            self.navigate_with_host_refresh(Page::Section(Section::RemoteHosts), editing, cx);
        }
    }

    fn load_host_form(
        &mut self,
        host: Option<&RemoteHost>,
        prefill: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, address, icon) = match host {
            Some(h) => (h.name.as_str(), h.address.as_str(), h.icon),
            None => ("", prefill, crate::settings::HostIcon::default()),
        };
        if self.host_address_input.read(cx).value().trim() != address.trim() {
            self.clear_host_test();
        }
        self.host_name_input.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
        self.host_address_input.update(cx, |s, cx| s.set_value(address.to_owned(), window, cx));
        self.host_forward_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.host_icon = icon;
    }

    /// Whether Save can go ahead: a synced host's form needs to know what the
    /// host looked like when it opened, to refuse overwriting a newer change.
    pub fn host_form_ready(&self) -> bool {
        !self.host_guard_loading
            && self.host_edit_guard.as_ref().is_none_or(|c| c.guard.has_baseline() && c.conflict.is_none())
    }

    pub(super) fn host_edit_conflict(&self) -> Option<&str> {
        self.host_edit_guard.as_ref()?.conflict.as_deref()
    }

    pub(super) fn observe_host_edit_list(&mut self) {
        if let Some(edit) = &mut self.host_edit_guard {
            edit.observe_list(&self.home_sync);
        }
    }

    /// What saving needs to know about the synced host `h`, or `None` for a
    /// host kept only on this device.
    pub(super) fn host_edit_context(&self, h: &RemoteHost) -> Option<HostEditContext> {
        h.home_key.as_ref()?;
        let meta = self.home_sync.meta.get(&h.id);
        let origin_canonical = meta
            .map(|m| m.origin_canonical.clone())
            .or_else(|| h.home_key.clone())
            .unwrap_or_else(|| self.home_sync.home_canonical.clone().unwrap_or_default());
        // A paused home can leave cached local rows without in-memory metadata.
        let is_local_server = meta.map_or_else(
            || {
                self.home_sync.home_canonical.as_deref() != Some(origin_canonical.as_str())
                    && origin_canonical == rex_core::server::canonical_address(&self.local_server)
            },
            |m| m.is_local_server,
        );
        let origin_address = meta.map(|m| m.origin_address.clone()).unwrap_or_else(|| {
            if self.home_sync.home_canonical.as_deref() == Some(origin_canonical.as_str()) {
                self.home_sync.home_endpoint.clone().unwrap_or_else(|| self.local_server.clone())
            } else {
                self.local_server.clone()
            }
        });
        let expected_list_hash =
            if is_local_server { self.home_sync.local_hash.clone() } else { self.home_sync.home_hash.clone() };
        Some(HostEditContext {
            original: h.clone(),
            origin_address,
            origin_canonical,
            is_local_server,
            source: meta.and_then(|m| m.source.clone()),
            conflict: None,
            guard: rex_core::hosts::EditGuard {
                id: h.id.clone(),
                expected_updated_at: meta.and_then(|m| m.updated_at.clone()),
                expected_list_hash,
                expected_raw: meta.map(|m| m.raw.clone()),
            },
        })
    }

    fn client_label(&self) -> Option<String> {
        (!self.data.client_label.trim().is_empty()).then(|| self.data.client_label.clone())
    }

    /// Reads the host the form edits from its server when nothing cached
    /// says what it looked like.
    fn load_edit_baseline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ctx) = self.host_edit_guard.clone() else { return };
        self.host_guard_loading = true;
        let form = self.host_discovery.form;
        let label = self.client_label();
        let (rt, _) = Self::workspace_context(cx);
        let close_ssh = rt.is_none() && ctx.origin_address.trim().starts_with("ssh://");
        let origin = ctx.origin_address.clone();
        let rx = Self::spawn_bg(rt, close_ssh, async move {
            rex_core::hosts::list_endpoint(&origin, "rex-gui", label.as_deref(), crate::home_sync::HOME_SYNC_TIMEOUT)
                .await
        });
        cx.spawn_in(window, async move |this, cx| {
            let res = rx
                .await
                .unwrap_or(Err(rex_core::hosts::HostsError::Connect(rex_core::control::ProbeError::Unavailable)));
            let _ = this.update_in(cx, |sw, window, cx| {
                Self::prune_after_host_rpc(&ctx.origin_address, cx);
                if !sw.host_guard_loading || sw.host_discovery.form != form {
                    return;
                }
                sw.host_guard_loading = false;
                if sw.host_edit_conflict().is_none() {
                    match res {
                        Ok(list) => sw.refresh_edit_form_from_list(&ctx, &list, true, window, cx),
                        Err(err) => sw.host_error = Some(err.user_message()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Applies `list`, just read from the server `ctx` edits on, and points
    /// the form's guard at the host as it is there now; `reload` also shows
    /// the server's fields in place of what was typed.
    fn refresh_edit_form_from_list(
        &mut self,
        ctx: &HostEditContext,
        list: &rex_core::hosts::HostListResponse,
        reload: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.reconcile_from_single_server_list(ctx, list, cx) {
            return;
        }
        let host = self.data.remote_hosts.iter().find(|h| h.id == ctx.original.id).cloned();
        self.host_edit_guard = host.as_ref().and_then(|h| self.host_edit_context(h));
        if reload && let Some(h) = &host {
            self.load_host_form(Some(h), "", window, cx);
        }
    }

    fn save_host_locally(&mut self, id: &str, name: String, address: String, cx: &mut Context<Self>) {
        let previous = self.data.remote_hosts.iter().find(|host| host.id == id).map(|host| host.address.clone());
        if !self.data.edit_remote_host_locally(id, name, address, self.host_icon) {
            self.host_error = Some("This host is no longer in the list.".to_owned());
            cx.notify();
            return;
        }
        let expected = self.data.remote_hosts.iter().find(|host| host.id == id).cloned();
        if let Err(err) = self.save_and_notify_result(cx) {
            self.host_error = Some(format!("Could not save settings: {err}"));
            cx.notify();
            return;
        }
        let saved = self.data.remote_hosts.iter().find(|h| h.id == id);
        if !saved.zip(expected.as_ref()).is_some_and(|(row, draft)| same_host_details(row, draft)) {
            self.host_error = Some(LOCAL_EDIT_CONFLICT.to_owned());
            cx.notify();
            return;
        }
        self.modal = None;
        self.host_edit_guard = None;
        self.host_saving = false;
        self.host_error = None;
        if let Some((previous, saved)) = previous.as_deref().zip(saved) {
            forget_edited_host(previous, &saved.address);
        }
        self.refresh_single_host_status(id, cx);
        self.toast("Saved host", cx);
    }

    // A merge can succeed while dropping an edit to a host removed by another writer.
    pub(super) fn save_host_change(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
        matches: impl FnOnce(&RemoteHost) -> bool,
    ) -> Option<RemoteHost> {
        if !self.save_and_notify(cx) {
            return None;
        }
        let committed = self.data.remote_hosts.iter().find(|h| h.id == id).filter(|host| matches(host)).cloned();
        if committed.is_none() {
            self.toast("That host changed in another window", cx);
        }
        committed
    }

    pub(super) fn reconcile_from_single_server_list(
        &mut self,
        origin: &HostEditContext,
        fresh_list: &rex_core::hosts::HostListResponse,
        cx: &mut Context<Self>,
    ) -> bool {
        let prev_hosts = self.data.remote_hosts.clone();
        let outcome = crate::home_sync::reconcile_single_origin(
            &self.data.remote_hosts,
            &origin.origin_address,
            &origin.origin_canonical,
            origin.is_local_server,
            fresh_list,
        );
        if outcome.changed {
            self.data.remote_hosts = outcome.hosts;
            if !self.save_and_notify(cx) {
                return false;
            }
            let valid: std::collections::HashSet<String> =
                self.data.remote_hosts.iter().map(|h| h.id.clone()).collect();
            self.host_statuses.retain(|id, _| valid.contains(id));
            self.host_probe_ids.retain(|id, _| valid.contains(id));
            self.refresh_host_probes_after_sync(&prev_hosts, cx);
        }
        self.home_sync.apply_fresh_list(
            &origin.origin_address,
            &origin.origin_canonical,
            origin.is_local_server,
            fresh_list,
            &self.data.remote_hosts,
        );
        self.observe_host_edit_list();
        self.sync_home_state_to_workspaces(cx);
        true
    }

    pub fn save_host(&mut self, editing: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        host_discovery::tests::NoHostOperations::assert_allowed(cx, "Settings Save");
        self.observe_host_edit_list();
        if self.host_saving || !self.host_form_ready() {
            cx.notify();
            return;
        }
        let name = self.host_name_input.read(cx).value().trim().to_owned();
        let address = self.host_address_input.read(cx).value().trim().to_owned();
        let Some(id) = editing else {
            // A name is optional: an empty one comes from the address.
            let name = (!name.is_empty()).then_some(name.as_str());
            self.add_host(name, address, window, cx);
            return;
        };
        let Some(editing_idx) = self.data.remote_host_index(&id) else {
            self.host_error = Some("This host is no longer in the list.".to_owned());
            cx.notify();
            return;
        };
        let edit_ctx = self.host_edit_guard.clone().filter(|c| id == c.original.id);
        let taken = self
            .data
            .remote_hosts
            .iter()
            .enumerate()
            .any(|(i, h)| i != editing_idx && rex_core::server::same_server(&h.address, &address));
        // The address is checked first, so a bad one is reported as such even
        // when the name is empty as well.
        let error = if let Some(error) = host_add::host_address_error(&address) {
            Some(error)
        } else if rex_core::server::same_server(&self.local_server, &address) {
            Some("That address is already listed as This Computer.")
        } else if name.is_empty() {
            Some("Enter a name for this host.")
        } else if taken {
            Some("That host is already in the list.")
        } else {
            None
        };
        if let Some(error) = error {
            self.host_error = Some(error.to_owned());
            cx.notify();
            return;
        }

        let endpoint_issue = rex_core::hosts::check_home_endpoint(&address).err();
        let icon = self.host_icon;

        // A shared host must be written back to its origin.
        if let Some(ctx) = edit_ctx {
            match endpoint_issue {
                Some(
                    rex_core::hosts::HomeEndpointIssue::SshUserInfo | rex_core::hosts::HomeEndpointIssue::UrlUserInfo,
                ) => {
                    self.host_error =
                        Some("The home host list can't store a user name; put it in ~/.ssh/config.".to_owned());
                    cx.notify();
                    return;
                }
                Some(rex_core::hosts::HomeEndpointIssue::UnixSocket) => {
                    self.host_error = Some("The home host list can't store a local socket path.".to_owned());
                    cx.notify();
                    return;
                }
                None => {}
            }
            if let Err(error) = host_add::validate_shared_name(&name) {
                self.host_error = Some(error);
                cx.notify();
                return;
            }
            if !ctx.is_local_server && self.data.is_host_paused(&ctx.origin_address) {
                self.host_error = Some("The home server is paused; resume it before editing shared hosts.".to_owned());
                cx.notify();
                return;
            }

            self.save_shared_host(ctx, name, address, icon, cx);
            return;
        }

        // A settings merge may have advanced the saved row while this draft stayed open.
        if !self
            .local_edit_base
            .as_ref()
            .is_some_and(|base| same_host_details(base, &self.data.remote_hosts[editing_idx]))
        {
            self.host_error = Some(LOCAL_EDIT_CONFLICT.to_owned());
            cx.notify();
            return;
        }
        self.save_host_locally(&id, name, address, cx);
    }

    fn save_shared_host(
        &mut self,
        ctx: HostEditContext,
        name: String,
        address: String,
        icon: HostIcon,
        cx: &mut Context<Self>,
    ) {
        let key = host_add::HostWrite::Edit { origin: ctx.origin_canonical.clone(), id: ctx.original.id.clone() };
        if let Err(message) = cx.default_global::<host_add::PendingWrites>().begin(&key) {
            self.host_error = Some(message);
            cx.notify();
            return;
        }
        self.host_saving = true;
        self.host_error = None;
        cx.notify();

        let form = self.host_discovery.form;
        let source = self.window_handle;
        let label = self.client_label();
        let (rt, _) = Self::workspace_context(cx);
        let close_ssh = rt.is_none() && ctx.origin_address.trim().starts_with("ssh://");
        let request = ctx.clone();
        let preflight_address = address.clone();
        let preflight_label = label.clone();
        let preflight = Self::spawn_bg(rt.clone(), close_ssh, async move {
            rex_core::hosts::prepare_host_edit(
                &request.origin_address,
                "rex-gui",
                preflight_label.as_deref(),
                &request.guard,
                &request.original.address,
                &name,
                &preflight_address,
                Some(icon.key()),
                HOME_SYNC_TIMEOUT,
            )
            .await
        });
        // Dispatch requires the original form, but a confirmed write must reach the shared settings even if it closes.
        cx.spawn(async move |_, cx| {
            let ready = preflight.await.unwrap_or(Err(HostsError::Connect(rex_core::control::ProbeError::Unavailable)));
            let write = cx.update(|cx| {
                let payload = source
                    .update(cx, |sw, window, cx| {
                        if !sw.is_saving_host_form(form) {
                            return None;
                        }
                        let payload = sw.checked_host_edit(&ctx, ready, window, cx);
                        if payload.is_none() {
                            sw.host_saving = false;
                            cx.notify();
                        }
                        payload
                    })
                    .ok()
                    .flatten();
                let Some(payload) = payload else {
                    cx.global_mut::<host_add::PendingWrites>().finish(key.clone(), None);
                    SettingsWindow::prune_after_host_rpc(&ctx.origin_address, cx);
                    return None;
                };
                let origin = ctx.origin_address.clone();
                HOST_WRITES.note_write();
                Some(Self::spawn_bg(rt, close_ssh, async move {
                    rex_core::hosts::put_endpoint(&origin, "rex-gui", label.as_deref(), payload, HOME_SYNC_TIMEOUT)
                        .await
                }))
            });
            let Some(write) = write else { return };
            let result = write.await.unwrap_or(Err(HostsError::UnconfirmedWrite { fresh_list: None }));
            cx.update(|cx| {
                HOST_WRITES.note_write();
                let unresolved = matches!(result, Err(HostsError::UnconfirmedWrite { fresh_list: None }));
                cx.global_mut::<host_add::PendingWrites>()
                    .finish(key, unresolved.then(|| ctx.origin_canonical.clone()));
                finish_shared_edit(source, form, &ctx, address, icon, result, cx);
            });
        })
        .detach();
    }

    fn checked_host_edit(
        &mut self,
        ctx: &HostEditContext,
        ready: Result<HostEditPreflight, HostsError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<serde_json::Value> {
        self.observe_host_edit_list();
        let edit = self.host_edit_guard.as_mut()?;
        if edit.conflict.is_some() {
            return None;
        }
        // The settings and list metadata can arrive separately.
        if !self
            .data
            .remote_hosts
            .iter()
            .any(|h| h.id == ctx.original.id && h.home_key.as_deref() == Some(&ctx.origin_canonical))
        {
            edit.invalidate(HOST_LIST_CHANGED);
            return None;
        }
        if !ctx.is_local_server && self.data.is_host_paused(&ctx.origin_address) {
            self.host_error = Some("The home server is paused; resume it before editing shared hosts.".to_owned());
            return None;
        }
        match ready {
            Ok(HostEditPreflight::Ready { payload }) => Some(payload),
            Ok(HostEditPreflight::Conflict { list, reason, stale: true }) => {
                edit.invalidate(reason);
                self.reconcile_from_single_server_list(ctx, &list, cx);
                None
            }
            Ok(HostEditPreflight::Conflict { list, reason, stale: false }) => {
                self.refresh_edit_form_from_list(ctx, &list, false, window, cx);
                self.host_error = Some(reason.to_owned());
                None
            }
            Err(err) => {
                self.host_error = Some(err.user_message());
                None
            }
        }
    }

    pub(super) fn reset_host_probes(&mut self) {
        self.host_probe_generation = self.host_probe_generation.wrapping_add(1);
        self.host_test = HostTest::Idle;
        self.key_review = KeyReview::Idle;
    }

    /// Asks the host at the address typed whether it's a Rex server, off the
    /// UI thread so an unreachable one doesn't freeze the window.
    pub fn test_host(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        host_discovery::tests::NoHostOperations::assert_allowed(cx, "Test");
        if !matches!(self.modal, Some(Modal::Host { .. })) || self.host_saving || self.host_test_busy {
            return;
        }
        self.host_error = None;
        self.clear_host_test();
        let operation = self.host_discovery.operation;
        let address = self.host_address_input.read(cx).value().trim().to_owned();
        if let Some(error) = host_add::host_address_error(&address) {
            self.host_test = HostTest::Failed(error.to_owned());
            cx.notify();
            return;
        }
        server::forget_bare_host(&address);
        self.host_test = HostTest::Testing;
        // The status may become stale while its connection is still unwinding.
        self.host_test_busy = true;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        let read_status = self.host_discovery.is_picked_endpoint(&address);
        let tested = address.clone();
        #[cfg(test)]
        let (fixture, tested) = host_discovery::tests::HostTestFixture::endpoint(tested, cx);
        let _worker = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let res = match rt {
                Ok(rt) => rt.block_on(rex_core::control::Control::with_passive_probe(
                    &tested,
                    "rex-gui-host-test",
                    async |ctl| {
                        let v = rex_core::session::server_version(ctl).await?;
                        let connected_at = ctl.resolved_address().map(|address| server::canonical_address(&address));
                        if read_status {
                            let status = rex_core::session::server_status(ctl).await?;
                            Ok(HostTest::Running {
                                listeners: status.listeners,
                                https: status.tailscale.and_then(|ts| ts.https).and_then(|https| https.url),
                                connected_at,
                            })
                        } else {
                            let at = connected_at.map_or_else(String::new, |addr| format!(" at {addr}"));
                            Ok(HostTest::Ok(format!("Connected to Rex {}{at}", v.rex_version)))
                        }
                    },
                )),
                Err(e) => Err(e.into()),
            };
            let res = res.map_err(|e: anyhow::Error| {
                let untrusted = e.chain().any(|c| {
                    c.downcast_ref::<rex_core::ssh::SshError>()
                        .is_some_and(|s| s.problem == rex_core::ssh::SshProblem::UnknownHostKey)
                });
                (host_test_failure_message(&e), untrusted)
            });
            let _ = tx.send(res);
        });
        #[cfg(test)]
        if fixture {
            // The headless test executor does not wait for external threads.
            _worker.join().unwrap();
        }
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(("The test stopped.".to_owned(), false)));
            let _ = this.update(cx, |sw, cx| {
                sw.host_test_busy = false;
                cx.notify();
                if !matches!(sw.modal, Some(Modal::Host { .. }))
                    || !sw.host_discovery.accepts_operation(operation)
                    || sw.host_address_input.read(cx).value().trim() != address
                {
                    return;
                }
                sw.host_test = match res {
                    Ok(result) => result,
                    Err((_, true)) => HostTest::UntrustedKey(
                        "Couldn't verify. This host's key isn't trusted yet. Review it before connecting.".to_owned(),
                    ),
                    Err((message, false)) => HostTest::Failed(message),
                };
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod startup_host_busy_tests;

#[cfg(test)]
mod host_edit_tests {
    use super::super::host_edit_tests::with_saved_remote;
    use super::super::{HostTest, host_add::INVALID_HOST_ADDRESS};
    use super::{HostEditPreflight, HostIcon, Settings, SyncedHostMeta, finish_shared_edit, workspace_windows};
    use rex_core::hosts::parse_host_put_response;
    use serde_json::json;

    #[test]
    fn host_test_keeps_safe_websocket_refusal_detail() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let reject = async {
                use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
                #[allow(clippy::result_large_err)]
                let fail = |_: &Request, _: Response| {
                    Err(Response::builder().status(404).body(Some("private-fixture-body".to_owned())).unwrap())
                };
                let stream = listener.accept().await.unwrap().0;
                assert!(tokio_tungstenite::accept_hdr_async(stream, fail).await.is_err());
            };
            let (connected, ()) = tokio::join!(rex_core::control::Control::connect(&endpoint), reject);
            let detail = super::host_test_failure_message(&connected.err().unwrap());
            assert_eq!(detail, "The server refused the WebSocket handshake (HTTP 404).");
        });
    }

    #[test]
    fn local_save_clears_bare_host_choice() {
        use rex_core::server::{self, Transport, test_support::bare_host_choice};
        with_saved_remote(module_path!(), "local_save_clears_bare_host_choice", |settings, cx| {
            settings
                .update(cx, |sw, _, cx| {
                    let address = sw.data.remote_hosts[0].address.clone();
                    let _choice = bare_host_choice(&address, Transport::Http, 7297);
                    sw.save_host_locally("remote", "Renamed fixture".into(), address.clone(), cx);
                    assert_eq!(sw.data.remote_hosts[0].name, "Renamed fixture");
                    assert_eq!(server::resolved_transport(&address), None);
                    let _changed_choice = bare_host_choice(&address, Transport::Http, 7297);
                    sw.save_host_locally("remote", "Renamed fixture".into(), "changed.example.test".into(), cx);
                    assert_eq!(sw.data.remote_hosts[0].address, "changed.example.test");
                    assert_eq!(server::resolved_transport(&address), None);
                })
                .unwrap();
        });
    }

    #[test]
    fn confirmed_edits_reach_the_workspace_after_the_sheet_or_window_is_replaced() {
        const ORIGIN: &str = "home.example.test";
        const ADDRESS: &str = "remote.example.test";
        let reply = |label: &str| {
            let response = parse_host_put_response(&json!({
                "host": {"id": "remote", "label": label, "endpoints": [ADDRESS]},
                "hash": label,
            }))
            .unwrap();
            Ok(response)
        };
        with_saved_remote(
            module_path!(),
            "confirmed_edits_reach_the_workspace_after_the_sheet_or_window_is_replaced",
            move |settings, cx| {
                use rex_core::server::{self, Transport, test_support::bare_host_choice};
                let _choice = bare_host_choice(ADDRESS, Transport::Http, 7297);
                let original = Settings::update_remote_hosts(&Settings::settings_path().unwrap(), |rows| {
                    rows[0].home_key = Some(ORIGIN.into());
                    rows[0].paused = true;
                    Ok(())
                })
                .unwrap();
                let initial_host = rex_core::hosts::parse_server_host(&json!({
                    "id": "remote", "label": "Remote", "endpoints": [ADDRESS],
                }))
                .unwrap();
                let (edit, first_form) = settings
                    .update(cx, |sw, window, cx| {
                        sw.sync_from_workspace(original, window, cx);
                        sw.home_sync.meta.insert(
                            "remote".into(),
                            SyncedHostMeta::from_server_host(ORIGIN, ORIGIN, false, &initial_host),
                        );
                        sw.open_host_modal(Some("remote".into()), window, cx);
                        let first = (sw.host_edit_guard.clone().unwrap(), sw.host_discovery.form);
                        sw.close_modal(cx);
                        sw.open_host_modal(Some("remote".into()), window, cx);
                        sw.host_name_input.update(cx, |field, cx| field.set_value("New draft", window, cx));
                        first
                    })
                    .unwrap();
                finish_shared_edit(
                    settings,
                    first_form,
                    &edit,
                    ADDRESS.into(),
                    HostIcon::default(),
                    reply("Saved"),
                    cx,
                );
                assert_eq!(server::resolved_transport(ADDRESS), None);
                let (second_edit, second_form) = settings
                    .update(cx, |sw, window, cx| {
                        assert!(sw.is_editing_host());
                        assert_eq!(sw.host_name_input.read(cx).value().as_ref(), "New draft");
                        assert_eq!(sw.data.remote_hosts[0].name, "Saved");
                        assert_eq!(sw.home_sync.meta["remote"].raw["label"], "Saved");
                        window.remove_window();
                        (sw.host_edit_context(&sw.data.remote_hosts[0]).unwrap(), sw.host_discovery.form)
                    })
                    .unwrap();
                assert!(settings.read(cx).is_err());
                finish_shared_edit(
                    settings,
                    second_form,
                    &second_edit,
                    ADDRESS.into(),
                    HostIcon::default(),
                    reply("Saved with Settings closed"),
                    cx,
                );
                // A delayed reply must also leave a later committed version in place.
                finish_shared_edit(
                    settings,
                    first_form,
                    &edit,
                    ADDRESS.into(),
                    HostIcon::default(),
                    reply("Saved"),
                    cx,
                );
                let workspace = workspace_windows(cx)[0].read(cx).unwrap();
                assert_eq!(workspace.settings.remote_hosts[0].name, "Saved with Settings closed");
                assert_eq!(workspace.home_sync.meta["remote"].raw["label"], "Saved with Settings closed");
                let saved = Settings::load();
                assert_eq!(saved.remote_hosts[0].name, "Saved with Settings closed");
                assert!(saved.remote_hosts[0].paused);
            },
        );
    }

    #[test]
    fn a_confirmed_edit_cannot_rename_a_row_to_the_local_servers_name() {
        const ORIGIN: &str = "home.example.test";
        const ADDRESS: &str = "remote.example.test";
        with_saved_remote(
            module_path!(),
            "a_confirmed_edit_cannot_rename_a_row_to_the_local_servers_name",
            |settings, cx| {
                let original = Settings::update_remote_hosts(&Settings::settings_path().unwrap(), |rows| {
                    rows[0].home_key = Some(ORIGIN.into());
                    Ok(())
                })
                .unwrap();
                let (edit, form) = settings
                    .update(cx, |sw, window, cx| {
                        sw.sync_from_workspace(original, window, cx);
                        sw.open_host_modal(Some("remote".into()), window, cx);
                        (sw.host_edit_guard.clone().unwrap(), sw.host_discovery.form)
                    })
                    .unwrap();
                let reply = parse_host_put_response(&json!({
                    "host": {"id": "remote", "label": "This Computer\u{200b}", "endpoints": [ADDRESS]},
                    "hash": "spoofed",
                }))
                .unwrap();
                finish_shared_edit(settings, form, &edit, ADDRESS.into(), HostIcon::default(), Ok(reply), cx);
                let saved = Settings::load();
                assert_eq!(saved.remote_hosts[0].name, "Remote");
                assert_eq!(saved.remote_hosts[0].address, ADDRESS);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn local_edit_survives_a_locked_settings_file() {
        with_saved_remote(module_path!(), "local_edit_survives_a_locked_settings_file", |settings, cx| {
            let path = Settings::settings_path().unwrap();
            let before = std::fs::read(&path).unwrap();
            let lock = std::fs::File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path.with_extension("lock"))
                .unwrap();
            lock.lock().unwrap();
            settings
                .update(cx, |sw, window, cx| {
                    sw.open_host_modal(Some("remote".into()), window, cx);
                    sw.host_name_input.update(cx, |input, cx| input.set_value("Spare-Edited", window, cx));
                    sw.save_host(Some("remote".into()), window, cx);
                    assert!(sw.is_editing_host());
                    assert_eq!(sw.host_name_input.read(cx).value(), "Spare-Edited");
                    assert!(sw.host_error.as_deref().is_some_and(|e| e.contains("settings are being saved")));
                })
                .unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), before);
            drop(lock);
            settings
                .update(cx, |sw, window, cx| {
                    sw.save_host(Some("remote".into()), window, cx);
                    assert!(!sw.is_editing_host());
                })
                .unwrap();
            assert_eq!(Settings::load().remote_hosts[0].name, "Spare-Edited");
        });
    }

    #[::core::prelude::v1::test]
    fn retrying_a_local_rename_preserves_a_concurrent_address_change() {
        with_saved_remote(
            module_path!(),
            "retrying_a_local_rename_preserves_a_concurrent_address_change",
            |settings, cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        sw.open_host_modal(Some("remote".into()), window, cx);
                        sw.host_name_input.update(cx, |input, cx| input.set_value("New name", window, cx));
                        Settings::update_committed(|data| data.remote_hosts[0].address = "new.example.test".into())
                            .unwrap();
                        for _ in 0..2 {
                            sw.save_host(Some("remote".into()), window, cx);
                            assert!(sw.is_editing_host());
                            assert_eq!(sw.host_error.as_deref(), Some(super::LOCAL_EDIT_CONFLICT));
                            assert_eq!(sw.host_name_input.read(cx).value(), "New name");
                            assert_eq!(Settings::load().remote_hosts[0].address, "new.example.test");
                        }
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn host_edit_reserves_the_local_name_on_shared_lists() {
        with_saved_remote(module_path!(), "host_edit_reserves_the_local_name_on_shared_lists", |settings, cx| {
            settings
                .update(cx, |sw, window, cx| {
                    let origin = "https://home.example.invalid";
                    let host = rex_core::hosts::parse_server_host(&json!({
                        "id": "remote", "label": "Remote", "endpoints": ["remote.example.test"]
                    }))
                    .unwrap();
                    sw.data.remote_hosts[0].home_key = Some(origin.into());
                    sw.home_sync.home_canonical = Some(origin.into());
                    sw.home_sync
                        .meta
                        .insert("remote".into(), SyncedHostMeta::from_server_host(origin, origin, false, &host));
                    sw.open_host_modal(Some("remote".into()), window, cx);
                    sw.host_name_input.update(cx, |input, cx| input.set_value("This  Compu\u{200d}ter", window, cx));
                    sw.save_host(Some("remote".into()), window, cx);
                    assert_eq!(
                        sw.host_error.as_deref(),
                        Some("This Computer is reserved for the local server. Enter a different name.")
                    );
                    assert!(!sw.host_saving);
                })
                .unwrap();
        });
    }

    #[::core::prelude::v1::test]
    fn cached_local_edit_uses_the_local_list_while_home_is_paused() {
        with_saved_remote(
            module_path!(),
            "cached_local_edit_uses_the_local_list_while_home_is_paused",
            |settings, cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        let local = rex_core::server::canonical_address(&sw.local_server);
                        sw.data.remote_hosts[0].home_key = Some(local);
                        sw.home_sync.home_canonical = Some("https://home.example.test".to_owned());
                        sw.home_sync.status = crate::home_sync::HomeSyncStatus::PausedHome;
                        let ctx = sw.host_edit_context(&sw.data.remote_hosts[0]).unwrap();
                        let list = rex_core::hosts::parse_host_list_response(&serde_json::json!({
                            "hash": "local",
                            "hosts": [{"id": "remote", "label": "Remote", "endpoints": ["remote.example.test"]}]
                        }))
                        .unwrap();
                        sw.refresh_edit_form_from_list(&ctx, &list, true, window, cx);
                        sw.observe_host_edit_list();
                        assert!(sw.host_form_ready());
                        assert_eq!(sw.home_sync.local_hash.as_deref(), Some("local"));
                        assert!(sw.home_sync.home_hash.is_none());
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_new_home_generation_blocks_a_prepared_edit_and_preserves_the_draft() {
        with_saved_remote(
            module_path!(),
            "a_new_home_generation_blocks_a_prepared_edit_and_preserves_the_draft",
            |settings, cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        let origin = "https://home.example.test";
                        let addr = "remote.example.test";
                        let list = rex_core::hosts::parse_host_list_response(&serde_json::json!({
                            "hash": "before",
                            "hosts": [{"id": "remote", "label": "Remote", "endpoints": [addr]}]
                        }))
                        .unwrap();
                        sw.data.remote_hosts[0].home_key = Some(origin.to_owned());
                        sw.home_sync.home_canonical = Some(origin.to_owned());
                        sw.home_sync.home_hash = Some(list.hash.clone());
                        sw.home_sync.meta.insert(
                            "remote".into(),
                            SyncedHostMeta::from_server_host(origin, origin, false, &list.hosts[0]),
                        );
                        sw.open_host_modal(Some("remote".into()), window, cx);
                        sw.host_name_input.update(cx, |input, cx| input.set_value("Draft".to_owned(), window, cx));
                        let edit = sw.host_edit_guard.clone().unwrap();
                        let mut newer = sw.home_sync.clone();
                        newer.local_hash = Some("unrelated".to_owned());
                        sw.sync_home_state_from_workspace(newer.clone(), cx);
                        assert!(sw.host_form_ready());

                        newer.home_hash = Some("after".to_owned());
                        sw.sync_home_state_from_workspace(newer, cx);
                        let payload = serde_json::json!({"label": "Draft", "endpoints": [addr]});
                        assert!(
                            sw.checked_host_edit(&edit, Ok(HostEditPreflight::Ready { payload }), window, cx).is_none()
                        );
                        assert!(!sw.host_form_ready());
                        assert!(sw.host_edit_conflict().is_some());
                        assert_eq!(sw.host_name_input.read(cx).value().as_ref(), "Draft");
                        assert_eq!(sw.host_address_input.read(cx).value().as_ref(), addr);
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn editing_a_remote_to_this_computer_keeps_the_old_address() {
        with_saved_remote(module_path!(), "editing_a_remote_to_this_computer_keeps_the_old_address", |settings, cx| {
            settings
                .update(cx, |sw, window, cx| {
                    sw.open_host_modal(Some("remote".into()), window, cx);
                    sw.host_address_input.update(cx, |input, cx| {
                        input.set_value(format!("unix://{}", sw.local_server), window, cx);
                    });
                    sw.save_host(Some("remote".into()), window, cx);
                    assert_eq!(sw.host_error.as_deref(), Some("That address is already listed as This Computer."));
                    assert!(sw.is_editing_host());
                })
                .unwrap();
            assert_eq!(Settings::load().remote_hosts[0].address, "remote.example.test");
        });
    }

    #[::core::prelude::v1::test]
    fn empty_network_host_keeps_edit_and_rejects_test() {
        with_saved_remote(module_path!(), "empty_network_host_keeps_edit_and_rejects_test", |settings, cx| {
            settings
                .update(cx, |sw, window, cx| {
                    sw.open_host_modal(Some("remote".into()), window, cx);
                    sw.host_address_input.update(cx, |input, cx| input.set_value("https://:443", window, cx));
                    sw.test_host(cx);
                    assert!(matches!(&sw.host_test, HostTest::Failed(error) if error == INVALID_HOST_ADDRESS));
                    assert!(!sw.host_test_busy);
                    sw.save_host(Some("remote".into()), window, cx);
                    assert_eq!(sw.host_error.as_deref(), Some(INVALID_HOST_ADDRESS));
                    assert!(sw.is_editing_host());
                    assert_eq!(sw.host_address_input.read(cx).value(), "https://:443");
                    assert_eq!(sw.data.remote_hosts[0].address, "remote.example.test");
                })
                .unwrap();
            assert_eq!(Settings::load().remote_hosts[0].address, "remote.example.test");
        });
    }
}

#[cfg(test)]
mod startup_host_tests {
    use super::super::{KeyReview, Section, open_window};
    use super::{Modal, RemoteHost, startup_host_form_matches, startup_host_row};

    #[test]
    fn reloading_the_same_host_address_keeps_key_review() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "reloading_the_same_host_address_keeps_key_review",
            |_, cx| {
                let local = format!("{}/missing.sock", std::env::var("HOME").unwrap());
                let report = crate::diagnostics::local(&local, false, false);
                let settings =
                    open_window(Section::RemoteHosts, Default::default(), Some(local.clone()), local, report, cx)
                        .unwrap();
                settings
                    .update(cx, |sw, window, cx| {
                        sw.modal = Some(Modal::Host { editing: None });
                        sw.load_host_form(None, "ssh://fixture", window, cx);
                        sw.key_review = KeyReview::Reading;
                        let generation = sw.host_probe_generation;
                        sw.load_host_form(None, "ssh://fixture", window, cx);
                        assert!(matches!(sw.key_review, KeyReview::Reading));
                        assert_eq!(sw.host_probe_generation, generation);
                        sw.load_host_form(None, "ssh://other", window, cx);
                        assert!(matches!(sw.key_review, KeyReview::Idle));
                        assert_ne!(sw.host_probe_generation, generation);
                    })
                    .unwrap();
            },
        );
    }

    #[test]
    fn saved_startup_host_is_selected_by_id_not_address_or_label() {
        let row = |id: &str| RemoteHost {
            id: id.to_owned(),
            name: "Studio".to_owned(),
            address: "ssh://studio".to_owned(),
            icon: Default::default(),
            paused: false,
            home_key: None,
            allow_script_questions: false,
            script_questions_identity: None,
        };
        let rows = [row("first"), row("second")];
        assert_eq!(startup_host_row(&rows, Some("second")).unwrap(), Some(&rows[1]));
        assert!(startup_host_row(&rows, Some("gone")).is_err());
        assert_eq!(startup_host_row(&rows, None).unwrap(), None);
    }

    #[test]
    fn an_open_draft_is_reused_only_for_the_same_row_and_address() {
        let saved = Modal::Host { editing: Some("studio-id".to_owned()) };
        let add = Modal::Host { editing: None };
        let cli = "ssh://studio:2222/run/rex.sock";
        assert!(startup_host_form_matches(&saved, Some("studio-id"), cli, cli));
        assert!(!startup_host_form_matches(&saved, Some("other-id"), cli, cli));
        assert!(!startup_host_form_matches(&saved, None, cli, cli));
        assert!(!startup_host_form_matches(&saved, Some("studio-id"), "ssh://draft", cli));
        assert!(!startup_host_form_matches(&add, None, "ssh://draft", cli));
        assert!(!startup_host_form_matches(&add, None, "", cli));
        assert!(startup_host_form_matches(&add, None, cli, cli));
        assert!(!startup_host_form_matches(&Modal::Pair, None, cli, cli));
    }
}
