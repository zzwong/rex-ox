use gpui_kit::*;

use super::{HostEditContext, Modal, SettingsWindow, host_add, model};
use crate::{settings::RemoteHost, workspace::write_explicit_clipboard};

/// A remote host's menu, open on the host `menu.target`.
pub struct HostMenu {
    pub menu: crate::contextmenu::ContextMenu<model::HostAction>,
    /// Opened by a right click, at `menu.at`; otherwise it hangs from the
    /// row's more button.
    pub at_pointer: bool,
}

impl SettingsWindow {
    pub fn reorder_host(&mut self, id: &str, delta: isize, cx: &mut Context<Self>) {
        if let Some(index) = self.data.remote_host_index(id)
            && self.data.move_remote_host(index, delta).is_some()
        {
            self.save_and_notify(cx);
        }
    }

    /// Puts the host `id` where a drag dropped it, which is the same move
    /// the menu's Move Up and Move Down make.
    pub fn drop_host(&mut self, id: &str, target: usize, cx: &mut Context<Self>) {
        if let Some(index) = self.data.remote_host_index(id)
            && self.data.move_remote_host_to(index, target).is_some()
        {
            self.save_and_notify(cx);
        }
    }

    /// The menu for host `id` as it stands now, `None` once it's gone.
    pub fn host_menu_entries(&self, id: &str, cx: &App) -> Option<Vec<crate::contextmenu::Entry<model::HostAction>>> {
        use crate::contextmenu::Entry;
        let index = self.data.remote_host_index(id)?;
        let host = &self.data.remote_hosts[index];
        let status = self.effective_host_status(host, cx);
        let disconnected = crate::host_link::is_disconnected(&host.address);
        let rows = model::host_menu(index, self.data.remote_hosts.len(), host.paused, disconnected, &status);
        Some(
            rows.into_iter()
                .map(|row| match row {
                    None => Entry::Separator,
                    Some((action, enabled)) => {
                        let item = Entry::item(action.label(), action).enabled(enabled);
                        if action.destroys() { item.danger() } else { item }
                    }
                })
                .collect(),
        )
    }

    /// Opens host `id`'s menu at the pointer `at`, or from its more button.
    pub fn open_host_menu(&mut self, id: &str, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let Some(entries) = self.host_menu_entries(id, cx) else { return };
        self.open_menu = None;
        let menu = crate::contextmenu::ContextMenu::new(entries, Some(id.to_owned()), at.unwrap_or_default());
        self.host_menu = Some(HostMenu { menu, at_pointer: at.is_some() });
        cx.notify();
    }

    /// The more button opens its host's menu, or closes it when it's the
    /// one already hanging from it.
    pub fn toggle_host_menu(&mut self, id: &str, cx: &mut Context<Self>) {
        let open_here = self.host_menu.as_ref().is_some_and(|m| !m.at_pointer && m.menu.target.as_deref() == Some(id));
        if open_here {
            self.host_menu = None;
            cx.notify();
        } else {
            self.open_host_menu(id, None, cx);
        }
    }

    /// Brings the open menu's rows up to date with its host, which a probe
    /// or a sync can change while it's open, and closes it once the host is
    /// gone. A highlight is kept only while the rows stay the same.
    fn sync_host_menu(&mut self, cx: &App) -> bool {
        let Some(id) = self.host_menu.as_ref().and_then(|m| m.menu.target.clone()) else { return false };
        let Some(entries) = self.host_menu_entries(&id, cx) else {
            self.host_menu = None;
            return false;
        };
        if let Some(m) = self.host_menu.as_mut()
            && m.menu.entries != entries
        {
            m.menu.entries = entries;
            m.menu.selected = None;
        }
        true
    }

    pub fn hover_host_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.sync_host_menu(cx) && self.host_menu.as_mut().is_some_and(|m| m.menu.hover(index)) {
            cx.notify();
        }
    }

    pub fn pick_host_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sync_host_menu(cx) {
            cx.notify();
            return;
        }
        let Some(m) = self.host_menu.as_ref() else { return };
        if let (Some(id), Some(action)) = (m.menu.target.clone(), m.menu.pick(index)) {
            self.run_host_action(&id, action, window, cx);
        }
    }

    /// Gives an open host menu first say over a key, as the terminal's menu
    /// has: arrows, Home, End, Enter and Escape are its own, and any other
    /// key closes it and goes on. True when the menu took the key.
    pub(super) fn host_menu_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::contextmenu::MenuKey;
        if !self.sync_host_menu(cx) {
            return false;
        }
        let Some(m) = self.host_menu.as_mut() else { return false };
        let k = &ev.keystroke;
        let plain = !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform;
        match if plain { m.menu.key(&k.key) } else { MenuKey::Pass } {
            MenuKey::Handled => {
                cx.notify();
                true
            }
            MenuKey::Pick(action) => {
                if let Some(id) = m.menu.target.clone() {
                    self.run_host_action(&id, action, window, cx);
                }
                true
            }
            MenuKey::Close => {
                self.host_menu = None;
                cx.notify();
                true
            }
            MenuKey::Pass => {
                self.host_menu = None;
                cx.notify();
                false
            }
        }
    }

    /// Runs a host row's action, from its menu or its inline button,
    /// through the page's own handler for it: Pause still asks first when
    /// windows use the host.
    pub fn run_host_action(
        &mut self,
        id: &str,
        action: model::HostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use model::HostAction;
        self.host_menu = None;
        cx.notify();
        match action {
            HostAction::Edit => self.open_host_modal(Some(id.to_owned()), window, cx),
            HostAction::Pause => self.request_pause_host(id, cx),
            HostAction::Resume => self.resume_host(id, cx),
            HostAction::Retry => self.retry_remote_host(id, cx),
            HostAction::CopyAddress => {
                if let Some(host) = self.data.remote_hosts.iter().find(|h| h.id == id) {
                    write_explicit_clipboard(host.address.clone(), cx);
                    self.toast("Copied host address", cx);
                }
            }
            HostAction::Reconnect => self.reconnect_host(id, cx),
            HostAction::Disconnect => self.disconnect_host(id, cx),
            HostAction::MoveUp => self.reorder_host(id, -1, cx),
            HostAction::MoveDown => self.reorder_host(id, 1, cx),
            HostAction::Remove => self.request_remove_host(id, cx),
        }
    }

    /// Remove Host inside the Edit sheet: it closes the form and asks the
    /// same question the row's menu does.
    pub fn remove_host_from_sheet(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.enter_modal_focus(window, cx);
        self.request_remove_host(id, cx);
    }

    /// Asks before removing host `id`; [`Self::remove_host`] runs on Remove.
    pub fn request_remove_host(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.data.remote_hosts.iter().find(|h| h.id == id) else { return };
        if let Some(origin) = &host.home_key {
            let key = host_add::HostWrite::Remove { origin: origin.clone(), id: id.to_owned() };
            if let Some(message) = cx.default_global::<host_add::PendingWrites>().message(&key) {
                self.toast(message, cx);
                return;
            }
        }
        self.open_menu = None;
        self.host_discovery.reset();
        self.host_edit_guard = None;
        self.host_saving = false;
        self.host_guard_loading = false;
        self.modal = Some(Modal::ConfirmRemoveHost { id: id.to_owned() });
        cx.notify();
    }

    /// Where `host`'s row comes from, as far as the last sync knows.
    pub fn host_origin(&self, host: &RemoteHost) -> model::HostOrigin {
        let declared = self.home_sync.meta.get(&host.id).is_some_and(|m| m.source.is_some());
        model::HostOrigin::of(host.home_key.is_some(), declared)
    }

    pub fn remove_host(&mut self, id: &str, cx: &mut Context<Self>) {
        if matches!(self.modal, Some(Modal::ConfirmRemoveHost { .. })) {
            self.modal = None;
        }
        let Some(index) = self.data.remote_host_index(id) else {
            return;
        };
        let target = self.data.remote_hosts[index].clone();
        let Some(origin) = self.host_edit_context(&target) else {
            let removed = self.data.remote_hosts.remove(index);
            if !self.save_and_notify(cx) {
                return;
            }
            if self.data.remote_host_index(id).is_some() {
                self.toast("That host changed in another window", cx);
                return;
            }
            crate::host_link::reconnect(&removed.address);
            self.host_probe_ids.remove(&removed.id);
            self.host_statuses.remove(&removed.id);
            if removed.address.starts_with("ssh://") && crate::workspace::workspace_windows(cx).is_empty() {
                Self::prune_ssh_tunnels_now(cx);
            }
            self.toast(format!("Removed {}", removed.name), cx);
            return;
        };

        if !origin.is_local_server && self.data.is_host_paused(&origin.origin_address) {
            self.toast(
                format!(
                    "Could not remove {} while the home server is paused. Resume it first, or pause {} instead.",
                    target.name, target.name
                ),
                cx,
            );
            return;
        }

        let key = host_add::HostWrite::Remove { origin: origin.origin_canonical.clone(), id: target.id.clone() };
        if let Err(message) = cx.default_global::<host_add::PendingWrites>().begin(&key) {
            self.toast(message, cx);
            return;
        }
        let label = (!self.data.client_label.trim().is_empty()).then(|| self.data.client_label.clone());
        let (rt, _) = Self::workspace_context(cx);
        let close_ssh = rt.is_none() && origin.origin_address.trim().starts_with("ssh://");
        let id_req = target.id.clone();
        let origin_req = origin.origin_address.clone();
        crate::home_sync::HOST_WRITES.note_write();
        let rx = Self::spawn_bg(rt, close_ssh, async move {
            rex_core::hosts::remove_endpoint(
                &origin_req,
                "rex-gui",
                label.as_deref(),
                &id_req,
                crate::home_sync::HOME_SYNC_TIMEOUT,
            )
            .await
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or(Err(rex_core::hosts::HostsError::UnconfirmedWrite { fresh_list: None }));
            crate::home_sync::HOST_WRITES.note_write();
            let unresolved = matches!(res, Err(rex_core::hosts::HostsError::UnconfirmedWrite { fresh_list: None }));
            cx.update(|cx| {
                cx.global_mut::<host_add::PendingWrites>()
                    .finish(key, unresolved.then(|| origin.origin_canonical.clone()))
            });
            let _ = this.update(cx, |sw, cx| {
                Self::prune_after_host_rpc(&origin.origin_address, cx);
                sw.finish_remove_host(&target, &origin, res, cx);
            });
        })
        .detach();
    }

    fn finish_remove_host(
        &mut self,
        target: &RemoteHost,
        origin: &HostEditContext,
        res: Result<rex_core::hosts::HostRemoveResponse, rex_core::hosts::HostsError>,
        cx: &mut Context<Self>,
    ) {
        match res {
            Ok(resp) => {
                if let Some(pos) = self.data.remote_host_index(&target.id) {
                    self.data.remote_hosts.remove(pos);
                }
                if !self.save_and_notify(cx) {
                    return;
                }
                crate::host_link::reconnect(&target.address);
                self.home_sync.meta.remove(&target.id);
                if origin.is_local_server {
                    self.home_sync.local_hash = Some(resp.hash);
                } else {
                    self.home_sync.home_hash = Some(resp.hash);
                }
                self.host_probe_ids.remove(&target.id);
                self.host_statuses.remove(&target.id);
                self.sync_home_state_to_workspaces(cx);
                if target.address.starts_with("ssh://") && crate::workspace::workspace_windows(cx).is_empty() {
                    Self::prune_ssh_tunnels_now(cx);
                }
                if origin.source.is_some() {
                    self.toast(format!("Hid {} (declared in init.lua)", target.name), cx);
                } else {
                    self.toast(format!("Removed {}", target.name), cx);
                }
            }
            Err(rex_core::hosts::HostsError::UnconfirmedWrite { fresh_list }) => {
                let message = if let Some(list) = fresh_list {
                    let present = list.hosts.iter().any(|h| h.id == target.id);
                    if !self.reconcile_from_single_server_list(origin, &list, cx) {
                        return;
                    }
                    if present {
                        format!("Remove reply lost. {} is still in the host list.", target.name)
                    } else {
                        crate::host_link::reconnect(&target.address);
                        format!("Remove reply lost. {} is no longer in the host list.", target.name)
                    }
                } else {
                    host_add::REMOVE_UNKNOWN.to_owned()
                };
                self.toast(message, cx);
                self.sync_home_hosts(true, cx);
            }
            // The server still lists the host, so dropping the row here
            // would only last until the next sync.
            Err(rex_core::hosts::HostsError::Unsupported) => {
                self.toast(
                    format!(
                        "Could not remove {}: its server can't change its host list. Pause it instead.",
                        target.name
                    ),
                    cx,
                );
            }
            Err(err) => {
                self.toast(format!("Could not remove {}: {} — pause it instead", target.name, err.user_message()), cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::settings::Settings;

    use super::super::host_edit_tests::with_saved_remote;

    #[::core::prelude::v1::test]
    fn reconnect_menu_respects_manual_disconnect_for_mouse_and_keyboard() {
        use super::model::{HostAction, RemoteHostStatus};
        use crate::contextmenu::{ContextMenu, Entry, MenuKey};
        use gpui_kit::point;

        with_saved_remote(
            module_path!(),
            "reconnect_menu_respects_manual_disconnect_for_mouse_and_keyboard",
            |settings, cx| {
                let _guard = crate::host_link::serialize();
                crate::host_link::clear();
                settings
                    .update(cx, |sw, _, cx| {
                        let address = format!("{}-remote", sw.local_server);
                        sw.data.remote_hosts[0].address = address.clone();
                        sw.host_statuses
                            .insert("remote".into(), RemoteHostStatus::Offline("Host key not trusted".into()));
                        let entries = sw.host_menu_entries("remote", cx).unwrap();
                        let index = entries
                        .iter()
                        .position(
                            |entry| matches!(entry, Entry::Item(item) if item.action == Some(HostAction::Reconnect)),
                        )
                        .unwrap();
                        let mut menu = ContextMenu::new(entries, None, point(gpui_kit::px(0.0), gpui_kit::px(0.0)));
                        assert_eq!(menu.pick(index), None);
                        for _ in 0..4 {
                            menu.key("down");
                        }
                        assert_eq!(menu.key("enter"), MenuKey::Pick(HostAction::Disconnect));

                        sw.disconnect_host("remote", cx);
                        let entries = sw.host_menu_entries("remote", cx).unwrap();
                        let index = entries
                        .iter()
                        .position(
                            |entry| matches!(entry, Entry::Item(item) if item.action == Some(HostAction::Reconnect)),
                        )
                        .unwrap();
                        let mut menu = ContextMenu::new(entries, None, point(gpui_kit::px(0.0), gpui_kit::px(0.0)));
                        assert_eq!(menu.pick(index), Some(HostAction::Reconnect));
                        for _ in 0..3 {
                            menu.key("down");
                        }
                        assert_eq!(menu.key("enter"), MenuKey::Pick(HostAction::Reconnect));
                        sw.reconnect_host("remote", cx);
                        assert!(!crate::host_link::is_disconnected(&address));
                    })
                    .unwrap();
                crate::host_link::clear();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn stale_remove_reports_that_the_host_changed_instead() {
        with_saved_remote(module_path!(), "stale_remove_reports_that_the_host_changed_instead", |settings, cx| {
            let path = Settings::settings_path().unwrap();
            let base = Settings::load();
            let mut edited = base.clone();
            edited.remote_hosts[0].address = "other.example.test".into();
            edited.save_changes_to_path(&base, &path).unwrap();

            settings
                .update(cx, |sw, _, cx| {
                    sw.request_remove_host("remote", cx);
                    sw.remove_host("remote", cx);
                    assert_eq!(sw.data.remote_hosts[0].address, "other.example.test");
                    assert_eq!(
                        sw.toast.as_ref().map(|(message, _)| message.as_ref()),
                        Some("That host changed in another window")
                    );
                })
                .unwrap();
            assert_eq!(Settings::load().remote_hosts[0].address, "other.example.test");
        });
    }
}
