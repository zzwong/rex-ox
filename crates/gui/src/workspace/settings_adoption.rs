use std::time::Instant;

use gpui_kit::{prelude::*, *};
use rex_core::session;
use serde_json::Value;

use super::{Link, Msg, NotificationRaise, Workspace, activate_notification_window, workspace_windows};

#[cfg(test)]
mod tests;

/// What Change SSH Agent does before it touches the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentRoute {
    /// Open the Custom editor; no setting changes here.
    Custom,
    /// Recheck this named agent, then commit its socket.
    Named(&'static str),
    /// Apply System, or refuse a Mac-only value, through the action.
    Apply,
}

fn agent_route(value: Option<&Value>) -> AgentRoute {
    match value.and_then(crate::setting_actions::agent_step) {
        Some(crate::setting_actions::AgentStep::Custom) => AgentRoute::Custom,
        Some(crate::setting_actions::AgentStep::Named(key)) => AgentRoute::Named(key),
        Some(crate::setting_actions::AgentStep::System) | Some(crate::setting_actions::AgentStep::MacOnly) | None => {
            AgentRoute::Apply
        }
    }
}

/// The settings a named agent commits when it is still there, or why it
/// can't. A missing agent leaves the existing socket as it was.
fn named_agent_settings(
    settings: &crate::settings::Settings,
    key: &str,
    found: Option<crate::known_agents::KnownAgent>,
) -> Result<(crate::known_agents::KnownAgent, crate::settings::Settings), String> {
    let Some(agent) = found else {
        return Err(format!("{} isn't available; the SSH agent is unchanged", crate::known_agents::agent_label(key)));
    };
    let mut next = settings.clone();
    next.ssh_agent_socket = agent.path.to_string_lossy().into_owned();
    Ok((agent, next))
}

/// Points ssh at the agent Settings chose. It's one choice for the whole
/// app, as the settings file is.
pub(super) fn use_ssh_agent(settings: &crate::settings::Settings) {
    let socket = settings.ssh_agent_socket.trim();
    let path = match (socket.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => std::path::PathBuf::from(home).join(rest),
        _ => std::path::PathBuf::from(socket),
    };
    rex_core::ssh::set_agent_socket((!socket.is_empty()).then_some(path));
}

/// The family the terminal draws in, which its faces are read for.
pub(super) fn terminal_family(settings: &crate::settings::Settings) -> &str {
    settings.font_family.as_deref().unwrap_or(crate::stage::FONT_FAMILY)
}

impl Workspace {
    pub(crate) fn commit_toolbar_layout(
        &mut self,
        target: crate::settings::ToolbarLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = crate::settings::Settings::update_committed(|s| s.toolbar_layout = target);
        if let Err(why) = self.finish_settings_commit(saved, window, cx) {
            self.toast(why, true);
            cx.notify();
        }
    }

    /// Takes shortcut changes made in the palette, saving and spreading
    /// them as Settings > Shortcuts does.
    pub(crate) fn apply_shortcuts(
        &mut self,
        shortcuts: Vec<crate::settings::ShortcutEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.settings.clone();
        next.shortcuts = shortcuts;
        if next == self.settings {
            return;
        }
        self.adopt_settings(next, window, cx);
        self.save_settings(window, cx);
    }

    /// Saves what changed in this window, then gives every other window
    /// the result, so none of them later writes back an old value.
    pub fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.settings.save_changes(&self.settings_base) {
            Ok(saved) => self.publish_saved_settings(saved, window, cx),
            Err(e) => self.toast(format!("Saving settings: {e}"), true),
        }
    }

    fn publish_saved_settings(
        &mut self,
        saved: crate::settings::Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Adoption needs the still-live values to detect edits merged from disk.
        if saved != self.settings {
            self.adopt_settings(saved.clone(), window, cx);
        }
        self.settings_base = saved;
        crate::notify::Notifier::update_tailscale_preferences(&self.settings, cx);
        let me = self.surface.window_handle.window_id();
        let next = self.settings.clone();
        cx.defer(move |cx| {
            for ws in workspace_windows(cx) {
                if ws.window_id() == me {
                    continue;
                }
                let next = next.clone();
                let _ = ws.update(cx, |ws, window, cx| ws.apply_settings_from_window(next, window, cx));
            }
        });
        let snapshot = self.settings.clone();
        let open: Vec<WindowHandle<crate::settings_window::SettingsWindow>> =
            cx.windows().into_iter().filter_map(|w| w.downcast()).collect();
        if !open.is_empty() {
            cx.defer(move |cx| {
                for handle in open {
                    let snap = snapshot.clone();
                    let _ = handle.update(cx, |sw, window, cx| sw.sync_from_workspace(snap, window, cx));
                }
            });
        }
    }

    pub fn apply_settings_from_window(
        &mut self,
        next: crate::settings::Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_base = next.clone();
        self.adopt_settings(next, window, cx);
    }

    pub(super) fn open_setting_step(&mut self, name: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if name == crate::setting_actions::SSH_AGENT {
            self.open_ssh_agent_choice(window, cx);
        } else {
            self.open_palette(crate::palette::Mode::Setting(name), window, cx);
        }
    }

    /// Changes a setting as its action asks, then saves and spreads it as
    /// the Settings window does.
    pub(crate) fn change_setting(
        &mut self,
        name: &str,
        value: Option<Value>,
        confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let decl = crate::setting_actions::find(name).ok_or_else(|| format!("Unknown setting action: {name}"))?;
        // Font style can name a face, which only fontconfig can confirm: read
        // the list here, before the settings file is locked.
        if name == crate::setting_actions::FONT_STYLE_ACTION {
            let family = terminal_family(&self.settings);
            if !crate::settings_window::model::faces_known(family) {
                crate::settings_window::model::fetch_faces(family);
            }
        }
        if name == crate::setting_actions::SSH_AGENT {
            match agent_route(value.as_ref()) {
                AgentRoute::Custom => {
                    self.in_settings(crate::settings_window::Section::RemoteHosts, window, cx, |sw, window, cx| {
                        sw.open_ssh_agent_custom(window, cx);
                    });
                    return Ok(());
                }
                AgentRoute::Named(key) => {
                    self.commit_named_agent(key, window, cx);
                    return Ok(());
                }
                AgentRoute::Apply => {}
            }
        }
        if matches!(decl.kind, crate::setting_actions::Kind::Toggle { .. })
            || matches!(decl.field, "cursor_shader" | "inactive_content_opacity" | "inactive_surface_opacity")
        {
            // An explicit set can match this window and still differ from standalone Settings.
            let mut applied = Ok(());
            let saved = crate::settings::Settings::update_committed(|committed| {
                applied = decl.apply(committed, value.as_ref());
            });
            applied?;
            self.finish_settings_commit(saved, window, cx)?;
        } else if value.is_none() && decl.cycles() {
            if name == crate::setting_actions::CUSTOM_SCHEMES_ACTION {
                return Err("Choose a value for Links That Open Apps in the window.".to_owned());
            }
            // A relative change must read the value under the same lock
            // that saves the next one, even when another process wrote it.
            let saved = crate::settings::Settings::update_committed(|committed| {
                decl.apply(committed, None).expect("cycling uses declared choices");
            });
            self.finish_settings_commit(saved, window, cx)?;
        } else {
            let mut next = self.settings.clone();
            decl.apply(&mut next, value.as_ref())?;
            if name == crate::setting_actions::CUSTOM_SCHEMES_ACTION {
                // The policy in force must be the chosen one even if this
                // window's copy already shows it.
                let policy = next.custom_schemes;
                let saved = crate::settings::Settings::update_committed(|committed| committed.custom_schemes = policy);
                self.finish_settings_commit(saved, window, cx)?;
            } else if decl.activity_kind().is_some() || matches!(decl.field, "theme_light" | "theme_dark") {
                // Another window may have changed the file since this one read it.
                self.commit_status_change(window, cx, |committed| {
                    decl.apply(committed, value.as_ref()).expect("validated setting arguments");
                })?;
            } else if next != self.settings {
                let saved = next.save_changes(&self.settings_base);
                self.finish_settings_commit(saved, window, cx)?;
            }
        }
        if confirm && !decl.says_its_value() {
            self.toast(format!("{}: {}", decl.row_title(), decl.state(&self.settings)), false);
        }
        Ok(())
    }

    pub(crate) fn commit_status_change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut crate::settings::Settings),
    ) -> Result<(), String> {
        self.finish_settings_commit(crate::settings::Settings::update_committed(edit), window, cx)
    }

    pub(super) fn finish_settings_commit(
        &mut self,
        saved: std::io::Result<crate::settings::Settings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let saved = saved.map_err(|e| format!("Saving settings: {e}"))?;
        self.adopt_settings(saved.clone(), window, cx);
        self.publish_saved_settings(saved, window, cx);
        Ok(())
    }

    /// Imports the theme, colours and terminal font the Ghostty config names.
    /// The migration writes only `Ghostty:` imports of its own, asks nothing,
    /// and leaves the Settings window alone.
    pub(super) fn migrate_ghostty_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ghostty_migration_task.is_some() {
            self.toast("A Ghostty config migration is still running.", false);
            cx.notify();
            return;
        }
        self.ghostty_migration_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    let migration = crate::ghostty_config::read()?;
                    let dir = crate::settings_window::model::user_themes_dir()
                        .ok_or("Could not locate the themes directory.")?;
                    let taken = |name: &str| {
                        crate::themes::is_builtin(name)
                            || crate::themes::theme_dirs().iter().any(|dir| dir.join(name).symlink_metadata().is_ok())
                    };
                    let mut saved = Vec::new();
                    for imported in &migration.themes {
                        let name = crate::ghostty_config::save(imported, &dir, &taken)?;
                        saved.push((name, imported.appearance.unwrap_or(imported.theme.dark)));
                    }
                    Ok::<_, String>((saved, migration.font))
                })
                .await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.ghostty_migration_task = None;
                match result {
                    Ok((themes, font)) => ws.finish_ghostty_migration(themes, font, window, cx),
                    Err(message) => {
                        ws.toast(message, true);
                        cx.notify();
                    }
                }
            });
        }));
    }

    fn finish_ghostty_migration(
        &mut self,
        themes: Vec<(String, bool)>,
        font: crate::ghostty_config::Font,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.settings.clone();
        for (name, dark) in &themes {
            if *dark {
                next.theme_dark = Some(name.clone());
            } else {
                next.theme_light = Some(name.clone());
            }
        }
        if let Some(family) = &font.family {
            next.font_family = (family != crate::stage::FONT_FAMILY).then(|| family.clone());
            // A face belongs to the family it was chosen from.
            next.font_face = None;
        }
        if let Some(size) = font.size {
            let size = size.clamp(*crate::settings::FONT_SIZES.start(), *crate::settings::FONT_SIZES.end());
            next.font_size = (size != crate::stage::FONT_SIZE).then_some(size);
        }
        if next != self.settings {
            self.adopt_settings(next, window, cx);
            self.save_settings(window, cx);
        }
        if !themes.is_empty() {
            let theme = self.settings.active_theme(self.system_dark);
            self.set_theme(theme, cx);
        }
        cx.notify();
    }

    /// Opens Change SSH Agent once the documented sockets have been read,
    /// off the UI thread, so the rows name only agents this machine has now.
    fn open_ssh_agent_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            crate::known_agents::refresh();
            let _ = tx.send(());
        });
        cx.spawn_in(window, async move |this, cx| {
            let _ = rx.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.open_palette(crate::palette::Mode::Setting(crate::setting_actions::SSH_AGENT), window, cx);
            });
        })
        .detach();
    }

    /// A named preset is rechecked before it is saved: an agent that has
    /// gone away leaves the socket alone, as an unreachable one never falls
    /// back to another agent.
    fn commit_named_agent(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::known_agents::recheck(key));
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = rx.await.ok().flatten();
            let _ = this.update_in(cx, |ws, window, cx| match named_agent_settings(&ws.settings, key, found) {
                Ok((agent, next)) => ws.set_ssh_agent_settings(next, agent.label, window, cx),
                Err(why) => {
                    ws.toast(why, true);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn set_ssh_agent_settings(
        &mut self,
        next: crate::settings::Settings,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if next != self.settings {
            self.adopt_settings(next, window, cx);
            self.save_settings(window, cx);
        }
        self.toast(format!("SSH Agent: {label}"), false);
        cx.notify();
    }

    /// A variable family has no static face list. Its axis still matters
    /// to the palette, even if the user never opens Settings.
    pub(super) fn read_terminal_faces(family: &str, cx: &mut Context<Self>) {
        use crate::settings_window::model;
        if model::faces_known(family) && model::cached_weight_axis(family).is_some() {
            return;
        }
        let family = family.to_owned();
        cx.spawn(async move |this, cx| {
            let read = family.clone();
            cx.background_executor()
                .spawn(async move {
                    if !model::faces_known(&read) {
                        model::fetch_faces(&read);
                    }
                    if model::cached_weight_axis(&read).is_none() {
                        model::remember_weight_axis(&read, model::variable_weight_axis(&read));
                    }
                })
                .await;
            let _ = this.update(cx, |_, cx| {
                // Deferred because the initiating window is being updated.
                cx.defer(move |cx: &mut App| {
                    for window in workspace_windows(cx) {
                        let _ = window.update(cx, |ws, _, cx| {
                            if terminal_family(&ws.settings).eq_ignore_ascii_case(&family) {
                                ws.refresh_font_step(cx);
                                cx.notify();
                            }
                        });
                    }
                });
            });
        })
        .detach();
    }

    /// Takes `next` as this window's settings and applies what changed,
    /// leaving what was last saved alone.
    fn adopt_settings(&mut self, next: crate::settings::Settings, window: &mut Window, cx: &mut Context<Self>) {
        if next.changes_only_tint_from(&self.settings) {
            self.settings = next;
            // A paint change must not pick up terminal theme edits from disk.
            self.sync_window_theme(cx);
            return;
        }
        let old_opacity = self.window_opacity();
        if next.changes_only_quick_window_from(&self.settings) {
            let style_changed = self.settings.quick_terminal_style != next.quick_terminal_style;
            self.settings = next;
            if self.is_quick_terminal() {
                self.apply_window_opacity(old_opacity, window);
                if style_changed {
                    self.refresh_display_theme(cx);
                }
                cx.notify();
            }
            return;
        }
        let old_layout = self.settings.toolbar_layout;
        if next.toolbar_layout != old_layout
            || next.sidebar_swipe != self.settings.sidebar_swipe
            || next.trackpad_gestures != self.settings.trackpad_gestures
        {
            self.sidebar_swipe.reset();
        }
        let old_headers = self.settings.pane_headers;
        let old_font_size = self.settings.font_size;
        let old_blink_speed = self.settings.blink_speed;
        let old_cursor_style = self.settings.cursor_style;
        let old_link_handling = self.settings.link_handling;
        let old_client_label = self.settings.client_label.clone();
        let old_remote_hosts = self.settings.remote_hosts.clone();
        let old_font_family = terminal_family(&self.settings).to_owned();
        if next.smooth_scrolling != self.settings.smooth_scrolling
            || next.terminal_anchoring != self.settings.terminal_anchoring
        {
            self.reset_scrolling();
        }
        if !next.smooth_terminal_resizing {
            for (_, mut t) in self.terminals.present_each() {
                t.clear_resize_preview();
            }
        }
        self.implicit_end.update(next.last_tab_closing);
        self.settings = next;
        crate::updates::notice::configure(&self.settings, cx);
        self.refresh_question_permission(cx);
        use_ssh_agent(&self.settings);
        self.refresh_motion(cx);
        crate::scrollbars::follow_motion(self.settings.animation_style, cx);
        crate::kinetic::configure(self.settings.scroll_momentum, cx);
        crate::settings_window::kit::set_icon_style(self.settings.icon_style, cx);
        self.use_recorded_shortcuts();
        self.fetch_keymap();
        self.appearance = self.settings.color_scheme.as_appearance();

        let new_theme = self.settings.active_theme(self.system_dark);
        self.set_theme(new_theme, cx);

        if self.settings.font_size != old_font_size {
            self.font_size.set(self.settings.font_size.unwrap_or(crate::stage::FONT_SIZE));
        }

        self.apply_window_opacity(old_opacity, window);

        if self.settings.toolbar_layout != old_layout {
            self.follow_toolbar_layout(old_layout, window, cx);
        }

        if self.settings.pane_headers != old_headers {
            self.surface.header_reveal = None;
        }

        if self.settings.blink_speed != old_blink_speed || self.settings.cursor_style != old_cursor_style {
            self.reset_cursor_blink_at(Instant::now());
        }

        if self.settings.link_handling != old_link_handling {
            if self.settings.link_handling == crate::settings::LinkHandling::Off {
                self.surface.hovered_link = None;
                self.surface.link_hover_key = None;
            } else {
                self.hover_link(self.surface.pointer, false, cx);
            }
        }

        if self.settings.client_label != old_client_label
            && let Some(ctl) = self.installed_control().cloned()
        {
            let label = self.settings.client_label.clone();
            let tx = self.msg_tx.clone();
            self.rt.spawn(async move {
                if let Err(e) = session::set_client_label(&ctl, &label).await {
                    let _ = tx.send(Msg::Status(format!("Client label: {e:#}")));
                }
            });
        }

        if self.settings.remote_hosts != old_remote_hosts {
            if let Some(target) = self.pending_restart() {
                self.check_restart_host(&target, window, cx);
            } else if !self.is_configured_target(self.endpoint())
                && old_remote_hosts.iter().any(|h| rex_core::server::same_server(&h.address, self.endpoint()))
            {
                self.pause_active_connection("Remote host".to_owned(), window, cx);
            } else if !matches!(self.status(), Link::Paused { .. }) && self.settings.is_host_paused(self.endpoint()) {
                let host_name = self.settings.host_name(self.endpoint()).unwrap_or_else(|| "Remote Host".to_owned());
                self.pause_active_connection(host_name, window, cx);
            } else if matches!(self.status(), Link::Paused { .. })
                && !self.has_chosen_host_switch()
                && !self.settings.is_host_paused(self.endpoint())
            {
                self.resume_paused_host(window, cx);
            }
            if let Some(pending) = &self.switches.host
                && (!self.is_configured_target(&pending.address) || self.settings.is_host_paused(&pending.address))
            {
                let notification_raise = pending.notification_raise;
                self.cancel_host_switch();
                match notification_raise {
                    Some(NotificationRaise::OnFinish) => activate_notification_window(window, cx),
                    Some(NotificationRaise::Requested) => self.badge_front_changed(cx),
                    None => {}
                }
            }
            for h in &self.settings.remote_hosts {
                if h.paused {
                    self.host_sessions.cancel_host(&rex_core::server::canonical_address(&h.address));
                }
            }
            self.reconcile_switcher_hosts(cx);
            self.prune_unused_ssh_tunnels(cx);
        }

        self.reconcile_sidebar_hosts();
        crate::badge::refresh_badge(cx);
        if self
            .toast
            .as_ref()
            .and_then(|t| t.activity_state)
            .is_some_and(|state| !crate::notify::activity_state_enabled(&self.settings, state))
        {
            self.toast = None;
        }
        if terminal_family(&self.settings) != old_font_family {
            Self::read_terminal_faces(terminal_family(&self.settings), cx);
        }
        self.refresh_status_palette(window, cx);
        cx.notify();
    }

    fn apply_window_opacity(&self, previous: f32, window: &Window) {
        let opacity = self.window_opacity();
        if (opacity - previous).abs() > f32::EPSILON {
            let client_border = matches!(window.window_decorations(), Decorations::Client { .. });
            window.set_background_appearance(if opacity < 1.0 || client_border {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Opaque
            });
        }
    }

    /// How much of the window covers the desktop. The panels are drawn
    /// translucent, so what a compositor blurs behind the window shows
    /// through them.
    pub fn set_opacity(&mut self, opacity: f32, window: &mut Window, cx: &mut Context<Self>) {
        let lo = *crate::settings::OPACITY.start();
        let opacity = opacity.clamp(lo, *crate::settings::OPACITY.end());
        let mut next = self.settings.clone();
        next.opacity = opacity;
        match self.finish_settings_commit(next.save_changes(&self.settings_base), window, cx) {
            Ok(()) => self.toast(format!("Window opacity {:.0}%", self.settings.opacity * 100.0), false),
            Err(err) => self.toast(err, true),
        }
        cx.notify();
    }

    /// Steps the terminal font size; `None` goes back to the default.
    pub(super) fn zoom(&mut self, step: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let (lo, hi) = (*crate::settings::FONT_SIZES.start(), *crate::settings::FONT_SIZES.end());
        let size = match step {
            Some(d) => (self.font_size.target() + d).clamp(lo, hi),
            None => crate::stage::FONT_SIZE,
        };
        let mut next = self.settings.clone();
        next.font_size = (size != crate::stage::FONT_SIZE).then_some(size);
        match next.save_changes(&self.settings_base) {
            Ok(saved) => {
                self.font_size.set(saved.font_size.unwrap_or(crate::stage::FONT_SIZE));
                self.settings.font_size = saved.font_size;
                self.publish_saved_settings(saved, window, cx);
                self.toast(format!("Text size {size:.0}"), false);
            }
            Err(e) => self.toast(format!("Saving settings: {e}"), true),
        }
        cx.notify();
    }
}
