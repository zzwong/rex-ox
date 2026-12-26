//! The unified session picker: aggregates sessions on the active server and
//! any configured remote hosts, with per-host probing, caching, retry, and
//! explicit new-session actions.

use gpui_kit::{
    component::input::{InputEvent, InputState},
    *,
};
use rex_core::{server, session::SessionEntry};

use crate::{
    popover::Reveal,
    workspace::{Command, Workspace},
};

mod cache;
mod entries;
mod presentation;
mod shortcuts;

#[allow(unused_imports, reason = "keep the switcher::HOST_CACHE_TTL path")]
pub use cache::HOST_CACHE_TTL;
#[allow(unused_imports, reason = "keep the switcher::probe_hosts path")]
pub(crate) use cache::probe_hosts;
pub use cache::{HOST_PROBE_TIMEOUT, HostSessionCache, HostSessions};
pub(crate) use entries::first_selection;
pub use entries::{
    Entry, HostSnapshot, HostState, Listed, ListedHost, SelectionKey, build_entries, disambiguate_host_names,
};
use entries::{cached_host_state, picker_host_state, resolve_selection, seed_selection, step_selection};

#[cfg(test)]
pub(crate) use presentation::LAID_OUT_NEW_SESSION_HINT;
#[allow(unused_imports, reason = "keep the switcher::row_layout path")]
pub use presentation::row_layout;
use presentation::{HEADER_H, MAX_LIST_H, ROW_H};
pub(crate) use presentation::{PickerLabels, PickerRow, PickerSpeech, duplicate_session_suffixes};
#[cfg(test)]
use shortcuts::session_shortcuts;
use shortcuts::{NumberedKey, SessionShortcuts};

pub(crate) const SESSION_PLACEHOLDER: &str = "Filter or create…";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerSurface {
    Popover,
    Palette,
}

impl PickerSurface {
    fn close(self, ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        match self {
            Self::Popover => ws.close_switcher(window, cx),
            Self::Palette => {
                ws.dismiss_palette(window, cx);
            }
        }
    }
}

pub struct Switcher {
    pub input: Entity<InputState>,
    pub reveal: Reveal,
    selected_key: Option<SelectionKey>,
    speech: PickerSpeech,
    shortcuts: SessionShortcuts,
    scroll_y: f32,
    flick: crate::kinetic::Flick,
    view_h: f32,
    content_h: f32,
    /// The thumb shows while `scroll_y` moves, and `thumb_y` is the offset it
    /// last showed for.
    thumb: crate::scrollbar_style::Reveal,
    thumb_y: f32,
    keyboard_pointer: Option<Point<Pixels>>,
    auto_probe_hosts: bool,
    _input_subscription: Subscription,
    _key_subscription: Subscription,
}

impl Switcher {
    fn selection_index(&self, entries: &[Entry]) -> Option<usize> {
        self.selected_key.as_ref().and_then(|key| resolve_selection(entries, key))
    }
}

impl Workspace {
    pub fn toggle_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.after_palette_closed(window, cx, |ws, window, cx| {
            if ws.switcher_is_open() {
                ws.close_switcher(window, cx);
            } else {
                ws.activate_switcher(window, cx);
            }
        });
    }

    /// Whether the session picker is open, or still fading away.
    pub fn switcher_is_open(&self) -> bool {
        self.switcher.as_ref().is_some_and(|s| !s.reveal.closing)
    }

    pub fn open_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.after_palette_closed(window, cx, Self::activate_switcher);
    }

    fn activate_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_activity(window, cx);
        self.close_tab_menu(cx);
        if self.surface.find.is_some() {
            self.close_find(window, cx);
        }
        self.refresh_sessions();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(SESSION_PLACEHOLDER));
        input.update(cx, |i, cx| i.focus(window, cx));
        let input_subscription = Self::subscribe_field(&input, window, cx, |ws, _, ev, window, cx| match ev {
            InputEvent::Change => ws.switcher_refilter(window, cx),
            InputEvent::PressEnter { .. } if ws.overlay_action_takes_key("enter") => {
                ws.switcher_accept(window, cx);
            }
            _ => {}
        });
        let focus = input.read(cx).focus_handle(cx);
        // The input's own actions (including Up/Down) run before raw key-down listeners.
        let key_subscription = cx.listener(move |ws, event: &KeystrokeEvent, window, cx| {
            if focus.is_focused(window) && event.input_preference == InputPreference::KeyBindings {
                if !ws.overlay_action_takes_key(&event.keystroke.key) {
                    cx.stop_propagation();
                    return;
                }
                let physical = crate::keys::current_physical();
                ws.switcher_key(&event.keystroke, physical, gpui_linux::last_key_held(), window, cx);
            }
        });
        let key_subscription = cx.intercept_keystrokes(key_subscription);
        // The sender can open the picker, but only the user can initiate work on other hosts.
        let auto_probe_hosts = !self.is_remote_control_dispatch();
        self.switcher = Some(Switcher {
            input,
            reveal: Reveal::opening(),
            selected_key: None,
            speech: PickerSpeech::default(),
            shortcuts: SessionShortcuts::default(),
            scroll_y: 0.0,
            flick: Default::default(),
            view_h: MAX_LIST_H,
            content_h: 0.0,
            thumb: Default::default(),
            thumb_y: 0.0,
            keyboard_pointer: Some(window.mouse_position()),
            auto_probe_hosts,
            _input_subscription: input_subscription,
            _key_subscription: key_subscription,
        });
        if auto_probe_hosts {
            self.prepare_session_picker(cx);
        }
        self.switcher_refilter(window, cx);
    }

    pub fn close_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.switcher.as_mut().filter(|s| !s.reveal.closing) else { return };
        self.host_sessions.cancel_in_flight();
        s.speech.cancel(None);
        s.reveal.close();
        if s.input.read(cx).focus_handle(cx).is_focused(window) {
            self.surface.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn prepare_session_picker(&mut self, cx: &mut Context<Self>) {
        self.sync_home_hosts(false, cx);
        self.probe_switcher_hosts(false);
    }

    fn session_picker_open(&self) -> bool {
        self.switcher.as_ref().is_some_and(|s| !s.reveal.closing)
            || self.palette.as_ref().is_some_and(|p| p.mode == crate::palette::Mode::Sessions)
    }

    pub(crate) fn is_configured_target(&self, address: &str) -> bool {
        server::same_server(address, &self.local_server)
            || self.settings.remote_hosts.iter().any(|h| server::same_server(&h.address, address))
    }

    fn current_host_connected(&self) -> bool {
        self.is_connected()
    }

    pub(crate) fn current_host_name(&self) -> String {
        if matches!(self.status(), crate::workspace::Link::StartupFailed(_)) {
            self.startup_host_name()
        } else if server::same_server(self.endpoint(), &self.local_server) {
            self.settings.host_name(self.endpoint()).unwrap_or_else(|| "This Computer".to_owned())
        } else {
            self.settings.host_name(self.endpoint()).unwrap_or_else(|| "Current Server".to_owned())
        }
    }

    fn current_entries_slice(&self) -> Vec<SessionEntry> {
        if self.sessions.entries.is_empty() {
            vec![SessionEntry { id: self.shown_id().to_owned(), label: self.session_label() }]
        } else {
            self.sessions.entries.clone()
        }
    }

    pub(crate) fn listed_hosts(&self) -> Vec<ListedHost> {
        let mut hosts = self.configured_hosts();
        let names = disambiguate_host_names(hosts.iter().map(|h| h.name.as_str()));
        for (host, name) in hosts.iter_mut().zip(names) {
            host.name = name;
        }
        hosts.sort_by_key(|h| h.listed != Listed::Current);
        hosts
    }

    fn configured_hosts(&self) -> Vec<ListedHost> {
        crate::sidebar_hosts::hosts_in_settings_order(&self.local_server, self.endpoint(), &self.settings.remote_hosts)
            .into_iter()
            .enumerate()
            .map(|(settings_index, (mut host, remote))| {
                let listed = if host.is_current {
                    host.address = self.endpoint().to_owned();
                    if (!host.is_local && remote.is_none())
                        || matches!(self.status(), crate::workspace::Link::StartupFailed(_))
                    {
                        host.name = self.current_host_name();
                    }
                    Listed::Current
                } else if host.is_local {
                    Listed::ThisComputer
                } else {
                    Listed::Remote
                };
                let remote = remote.or_else(|| {
                    self.settings.remote_hosts.iter().find(|h| server::same_server(&h.address, &host.address))
                });
                ListedHost {
                    canonical: host.canonical,
                    settings_index,
                    remote_id: remote.map(|h| h.id.clone()),
                    paused: remote.is_some_and(|h| h.paused),
                    address: host.address,
                    name: host.name,
                    icon: host.icon,
                    listed,
                }
            })
            .collect()
    }

    fn switcher_query(&self, cx: &App) -> String {
        self.switcher.as_ref().map(|s| s.input.read(cx).value().to_string()).unwrap_or_default()
    }

    /// What a host list shows at a row's end: how many sessions the host
    /// has, or why it has none. It reads the state the window already has,
    /// so drawing a list never dials a host.
    pub(crate) fn host_list_tail(&self, host: &ListedHost) -> Option<String> {
        // The row the window is on carries the tick instead, as the Mac's
        // This Mac row does.
        if host.listed == Listed::Current {
            return None;
        }
        let state = if host.paused {
            HostState::Paused
        } else if crate::host_link::is_disconnected(&host.address) {
            HostState::Disconnected("Not connected")
        } else {
            let sidebar = self.sidebar_picker_state(&host.canonical);
            if self.host_sessions.get(&host.canonical).is_none() && sidebar.is_none() {
                return None;
            }
            picker_host_state(
                cached_host_state(&self.host_sessions, &host.canonical),
                sidebar,
                !host.canonical.starts_with("ssh://") && self.sidebar_host_watched(&host.canonical),
            )
        };
        Some(crate::host_picker::state_label(&state))
    }

    fn switcher_entries(&self, cx: &App) -> Vec<Entry> {
        self.picker_entries(&self.switcher_query(cx))
    }

    pub(crate) fn picker_entries(&self, query: &str) -> Vec<Entry> {
        let current_sessions = self.current_entries_slice();
        let current_state = if self.current_host_connected() {
            HostState::Loaded { sessions: &current_sessions, refreshing: false }
        } else {
            match self.status() {
                crate::workspace::Link::Connecting => HostState::Loading,
                crate::workspace::Link::Lost(_) | crate::workspace::Link::Up | crate::workspace::Link::Restored(_) => {
                    HostState::Disconnected("Reconnecting…")
                }
                crate::workspace::Link::Failed(rex_core::control::Disconnect::DevicePolicy) => {
                    HostState::Disconnected(rex_core::control::ProbeError::DevicePolicy.label())
                }
                crate::workspace::Link::Failed(_) | crate::workspace::Link::StartupFailed(_) => {
                    HostState::Disconnected("Offline")
                }
                crate::workspace::Link::Disconnected { .. } => HostState::Disconnected("Not connected"),
                crate::workspace::Link::Paused { .. } => HostState::Paused,
            }
        };

        let snapshots: Vec<HostSnapshot<'_>> = self
            .configured_hosts()
            .into_iter()
            .map(|h| {
                let disconnected = crate::host_link::is_disconnected(&h.address)
                    || (h.listed == Listed::Current && self.status().can_reconnect_here());
                let state = match h.listed {
                    Listed::Current => current_state.clone(),
                    Listed::Remote if h.paused => HostState::Paused,
                    Listed::Remote if disconnected => HostState::Disconnected("Not connected"),
                    Listed::ThisComputer | Listed::Remote => picker_host_state(
                        cached_host_state(&self.host_sessions, &h.canonical),
                        self.sidebar_picker_state(&h.canonical),
                        !h.canonical.starts_with("ssh://") && self.sidebar_host_watched(&h.canonical),
                    ),
                };
                let is_current = h.listed == Listed::Current;
                let is_local = match h.listed {
                    Listed::Current => server::same_server(self.endpoint(), &self.local_server),
                    Listed::ThisComputer => true,
                    Listed::Remote => false,
                };
                HostSnapshot {
                    canonical: h.canonical,
                    address: h.address,
                    name: h.name,
                    icon: h.icon,
                    is_current,
                    is_local,
                    disconnected,
                    settings_index: Some(h.settings_index),
                    current_session: is_current.then_some(self.shown_id()),
                    state,
                }
            })
            .collect();

        build_entries(&snapshots, query)
    }

    fn settle_switcher_picker_speech(&mut self, input: EntityId, generation: u64, cx: &App) -> bool {
        let active = |s: &Switcher| !s.reveal.closing && s.input.entity_id() == input;
        if !self.switcher.as_ref().is_some_and(active) {
            return false;
        }
        let entries = self.switcher_entries(cx);
        let Some(s) = self.switcher.as_mut() else { return false };
        let selected = s.selection_index(&entries);
        let current = PickerLabels::new(&entries).selected(&entries, selected);
        s.speech.settle(generation, &current)
    }

    fn switcher_refilter(&mut self, window: &Window, cx: &mut Context<Self>) {
        let entries = self.switcher_entries(cx);
        let query = self.switcher_query(cx);
        if let Some(s) = self.switcher.as_mut() {
            let selected = first_selection(&entries, &query);
            s.selected_key = selected.and_then(|i| entries[i].selection_key());
            s.keyboard_pointer = Some(window.mouse_position());
            s.update_list_layout(&entries, selected);
        }
        cx.notify();
    }

    fn clear_switcher_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.switcher.as_ref().map(|s| s.input.clone()) else { return };
        input.update(cx, |i, cx| i.set_value("", window, cx));
        self.switcher_refilter(window, cx);
    }

    pub(crate) fn switcher_clamp_selection(&mut self, cx: &mut Context<Self>) {
        if !self.switcher.as_ref().is_some_and(|s| !s.reveal.closing) {
            return;
        }
        let entries = self.switcher_entries(cx);
        let query = self.switcher_query(cx);
        if let Some(s) = self.switcher.as_mut() {
            seed_selection(&entries, &query, &mut s.selected_key);
            s.update_list_layout(&entries, s.selection_index(&entries));
        }
    }

    fn switcher_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.switcher.as_ref().and_then(|s| s.selected_key.clone()) {
            self.switcher_activate(&key, window, cx);
        }
    }

    fn switcher_activate(&mut self, key: &SelectionKey, window: &mut Window, cx: &mut Context<Self>) {
        if !self.switcher.as_ref().is_some_and(|s| !s.reveal.closing) {
            return;
        }
        let mut entries = self.switcher_entries(cx);
        let Some(index) = resolve_selection(&entries, key) else { return };
        self.activate_picker_entry(entries.swap_remove(index), PickerSurface::Popover, window, cx);
    }

    pub(crate) fn activate_picker_entry(
        &mut self,
        entry: Entry,
        surface: PickerSurface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_palette_focus_change(window, cx, |ws, window, cx| {
            ws.run_picker_entry(entry, surface, window, cx);
        });
    }

    fn run_picker_entry(&mut self, entry: Entry, surface: PickerSurface, window: &mut Window, cx: &mut Context<Self>) {
        // Stop pending speech, not selection or dispatch. Some host actions leave the picker open.
        match surface {
            PickerSurface::Popover => {
                let entries = self.switcher_entries(cx);
                if let Some(s) = self.switcher.as_mut() {
                    let selected = s.selection_index(&entries);
                    s.speech.cancel(Some(PickerLabels::new(&entries).selected(&entries, selected)));
                }
            }
            PickerSurface::Palette => self.cancel_palette_picker_speech(),
        }
        cx.notify();
        match entry {
            Entry::RetryHost { host_address, host_name, .. } => {
                if !self.is_configured_target(&host_address) {
                    self.toast(format!("Host “{host_name}” was removed"), true);
                    self.reconcile_switcher_hosts(cx);
                    return;
                }
                self.retry_host_probe(&host_address, cx);
            }
            Entry::ResumeHost { host_address, host_name, .. } => {
                if !self.is_configured_target(&host_address) {
                    self.toast(format!("Host “{host_name}” was removed"), true);
                    self.reconcile_switcher_hosts(cx);
                    return;
                }
                if self.settings.set_host_paused(&host_address, false) {
                    self.save_settings(window, cx);
                }
                if server::same_server(&host_address, self.endpoint())
                    && matches!(self.status(), crate::workspace::Link::Paused { .. })
                {
                    surface.close(self, window, cx);
                    self.resume_paused_host(window, cx);
                } else {
                    self.retry_host_probe(&host_address, cx);
                }
            }
            Entry::Session { offline: true, .. } => {}
            Entry::Session { is_current_host: true, host_address, host_name, id, label, .. } => {
                surface.close(self, window, cx);
                if self.current_host_connected() {
                    self.switch_to(id);
                } else if matches!(
                    self.status(),
                    crate::workspace::Link::Disconnected { .. } | crate::workspace::Link::Connecting
                ) {
                    self.switch_host_to(
                        host_address,
                        host_name,
                        rex_core::session::HostTarget::ExactSession { id, label },
                        window,
                        cx,
                    );
                } else {
                    self.toast(format!("Not connected to {}", self.current_host_name()), true);
                }
            }
            Entry::Session { is_current_host: false, host_address, host_name, id, label, .. } => {
                surface.close(self, window, cx);
                if !self.is_configured_target(&host_address) {
                    self.toast(format!("Host “{host_name}” was removed"), true);
                    return;
                }
                self.switch_host_to(
                    host_address,
                    host_name,
                    rex_core::session::HostTarget::ExactSession { id, label },
                    window,
                    cx,
                );
            }
            Entry::Create { is_current_host: true, query, .. } => {
                surface.close(self, window, cx);
                if self.current_host_connected() {
                    self.create_session(query);
                } else {
                    self.toast(format!("Not connected to {}", self.current_host_name()), true);
                }
            }
            Entry::Create { is_current_host: false, host_address, host_name, query, .. } => {
                surface.close(self, window, cx);
                if !self.is_configured_target(&host_address) {
                    self.toast(format!("Host “{host_name}” was removed"), true);
                    return;
                }
                self.switch_host_to(
                    host_address,
                    host_name,
                    rex_core::session::HostTarget::CreateSession(Some(query)),
                    window,
                    cx,
                );
            }
            Entry::NewSession { is_current_host: true, query, .. } => {
                surface.close(self, window, cx);
                if self.current_host_connected() {
                    match query {
                        Some(query) => self.create_session(query),
                        None => self.new_session(),
                    }
                } else {
                    self.toast(format!("Not connected to {}", self.current_host_name()), true);
                }
            }
            Entry::HostHeader { reconnect: true, host_address, host_name, is_current_host, .. } => {
                let reconnect_here = is_current_host && self.status().can_reconnect_here();
                if !reconnect_here && !self.is_configured_target(&host_address) {
                    self.toast(format!("Host “{host_name}” was removed"), true);
                    self.reconcile_switcher_hosts(cx);
                    return;
                }
                surface.close(self, window, cx);
                if reconnect_here {
                    self.reconnect_host(window, cx);
                } else {
                    crate::host_link::reconnect(&host_address);
                    self.retry_host_probe(&host_address, cx);
                }
            }
            Entry::HostHeader { online: true, is_current_host: true, .. } => {
                surface.close(self, window, cx);
                if self.current_host_connected() {
                    self.new_session();
                } else {
                    self.toast(format!("Not connected to {}", self.current_host_name()), true);
                }
            }
            Entry::NewSession { is_current_host: false, host_address, host_name, .. }
            | Entry::HostHeader { online: true, is_current_host: false, host_address, host_name, .. } => {
                surface.close(self, window, cx);
                if !self.is_configured_target(&host_address) {
                    self.toast(format!("Host “{host_name}” was removed"), true);
                    return;
                }
                self.switch_host_to(
                    host_address,
                    host_name,
                    rex_core::session::HostTarget::CreateSession(None),
                    window,
                    cx,
                );
            }
            Entry::AddRemoteHost => self.open_add_host_from_picker(window, cx),
            Entry::HostHeader { online: false, .. } | Entry::Separator | Entry::Notice { .. } => {}
        }
    }

    fn switcher_key(
        &mut self,
        k: &Keystroke,
        physical: Option<crate::keys::Physical>,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.switcher.as_ref().filter(|s| !s.reveal.closing) else { return };
        match s.shortcuts.dispatch(k) {
            NumberedKey::Select(key) => {
                if !held {
                    self.switcher_activate(&key.clone(), window, cx);
                }
                cx.stop_propagation();
                return;
            }
            NumberedKey::WaitingForFrame | NumberedKey::Disabled => {
                cx.stop_propagation();
                return;
            }
            NumberedKey::Unbound => {}
        }
        match switcher_shortcut(k, physical, &self.keys) {
            Some(
                cmd @ (Command::NewSession | Command::OpenSessions | Command::OpenPalette | Command::OpenAnything),
            ) if held && !crate::commands::repeats(&cmd) => {}
            Some(Command::NewSession) => {
                let entries = self.switcher_entries(cx);
                if let Some(entry) =
                    entries.into_iter().find(|e| matches!(e, Entry::NewSession { is_current_host: true, .. }))
                {
                    self.activate_picker_entry(entry, PickerSurface::Popover, window, cx);
                }
            }
            Some(Command::HighlightListRow(down)) => self.switcher_highlight(if down { 1 } else { -1 }, window, cx),
            Some(cmd @ (Command::OpenSessions | Command::OpenPalette | Command::OpenAnything)) => {
                self.close_switcher(window, cx);
                if cmd != Command::OpenSessions {
                    self.command_in(cmd, window, cx);
                }
            }
            _ => {
                self.switcher_navigation_key(k, window, cx);
                return;
            }
        }
        cx.stop_propagation();
    }

    fn switcher_navigation_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let (by, wrap) = match k.key.as_str() {
            "escape" => {
                // As in the palette's session list: the first Escape only clears a typed filter.
                if self.switcher_query(cx).is_empty() {
                    self.close_switcher(window, cx);
                } else {
                    self.clear_switcher_query(window, cx);
                }
                cx.stop_propagation();
                return;
            }
            "down" => (1, true),
            "up" => (-1, true),
            "n" if k.modifiers.control => (1, true),
            "p" if k.modifiers.control => (-1, true),
            "j" if crate::palette::vim_motion(k, self.settings.vim_list_motions) => (1, true),
            "k" if crate::palette::vim_motion(k, self.settings.vim_list_motions) => (-1, true),
            "pagedown" => (6, false),
            "pageup" => (-6, false),
            _ => return,
        };
        if let Some(s) = self.switcher.as_mut() {
            s.keyboard_pointer = Some(window.mouse_position());
        }
        self.switcher_move_by(by, wrap, cx);
        cx.stop_propagation();
    }

    /// Moves the highlight from the keyboard, so the pointer resting over a
    /// row doesn't take it back.
    pub fn switcher_highlight(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.switcher.as_mut() {
            s.keyboard_pointer = Some(window.mouse_position());
        }
        self.switcher_move(by, cx);
    }

    pub fn switcher_move(&mut self, by: isize, cx: &mut Context<Self>) {
        self.switcher_move_by(by, true, cx);
    }

    fn switcher_move_by(&mut self, by: isize, wrap: bool, cx: &mut Context<Self>) {
        let entries = self.switcher_entries(cx);
        if let Some(s) = self.switcher.as_mut() {
            let next = step_selection(&entries, s.selection_index(&entries), by, wrap);
            s.selected_key = next.and_then(|i| entries[i].selection_key());
            s.update_list_layout(&entries, next);
        }
        cx.notify();
    }
}
/// The list row actions follow the binding that wins the press, physical or
/// logical, as they do in the palette; the switcher's other keys keep their
/// logical lookup.
fn switcher_shortcut(
    k: &Keystroke,
    physical: Option<crate::keys::Physical>,
    keys: &crate::keybind::Keymap,
) -> Option<Command> {
    match (crate::workspace::shortcut_with_physical(k, physical, keys), keys.lookup(k)) {
        (Some(cmd @ Command::HighlightListRow(_)), _) => Some(cmd),
        (_, Some(Command::HighlightListRow(_))) => None,
        (_, logical) => logical,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn list_row_bindings_reach_the_switcher_by_physical_or_logical_key() {
        use gpui_kit::{Keystroke, Modifiers};
        use serde_json::json;

        use crate::{keybind::Keymap, server_keymap::ServerKeymap, workspace::Command};
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["ctrl+alt+[KeyJ]"], "action": "client.list.next"},
            {"keys": ["ctrl+alt+k"], "action": "client.list.previous"},
            {"keys": ["ctrl+z"], "action": "client.palette.toggle"},
        ]}));
        let keys = Keymap::from_server(&map, &crate::actions::ClientActions::new());
        let stroke = |key: &str| Keystroke {
            modifiers: Modifiers { control: true, alt: true, ..Modifiers::default() },
            key: key.into(),
            key_char: None,
        };
        let on_key_j = Some(crate::keys::test_physical("key_j", false, Some('x')));
        assert_eq!(super::switcher_shortcut(&stroke("x"), on_key_j, &keys), Some(Command::HighlightListRow(true)));
        assert_eq!(super::switcher_shortcut(&stroke("x"), None, &keys), None);
        assert_eq!(super::switcher_shortcut(&stroke("k"), None, &keys), Some(Command::HighlightListRow(false)));
        let ctrl_z = Keystroke { modifiers: Modifiers { control: true, ..Modifiers::default() }, ..stroke("z") };
        assert_eq!(super::switcher_shortcut(&ctrl_z, None, &keys), Some(Command::OpenPalette));

        let shadowed = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["ctrl+alt+[KeyX]"], "action": "client.tab.new"},
            {"keys": ["ctrl+alt+j"], "action": "client.list.next"},
        ]}));
        let keys = Keymap::from_server(&shadowed, &crate::actions::ClientActions::new());
        let j_on_key_x = Some(crate::keys::test_physical("key_x", false, Some('j')));
        assert_eq!(
            super::switcher_shortcut(&stroke("j"), j_on_key_x, &keys),
            None,
            "the earlier physical binding wins, so the shadowed list action doesn't run"
        );
        assert_eq!(super::switcher_shortcut(&stroke("j"), None, &keys), Some(Command::HighlightListRow(true)));
    }

    #[test]
    fn escape_clears_a_typed_filter_before_it_closes_the_picker() {
        use gpui_kit::{AppContext, KeyDownEvent, Keystroke, PlatformInput};

        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "escape_clears_a_typed_filter_before_it_closes_the_picker",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.open_switcher(window, cx);
                        let input = ws.switcher.as_ref().unwrap().input.clone();
                        input.update(cx, |i, cx| i.set_value("s", window, cx));
                        ws.switcher_refilter(window, cx);
                    })
                    .unwrap();
                let escape = |cx: &mut gpui_kit::App| {
                    cx.update_window(workspace.into(), |_, window, cx| {
                        window.draw(cx).clear(cx);
                        let key = KeyDownEvent {
                            keystroke: Keystroke::parse("escape").unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        };
                        assert!(!window.dispatch_event(PlatformInput::KeyDown(key), cx).propagate);
                    })
                    .unwrap();
                };
                escape(cx);
                let ws = workspace.read(cx).unwrap();
                assert!(ws.switcher_is_open(), "the first Escape only clears the filter");
                assert_eq!(ws.switcher_query(cx), "");
                escape(cx);
                assert!(!workspace.read(cx).unwrap().switcher_is_open(), "Escape on an empty filter closes");
            },
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn qualified_create_status_ignores_hover_and_down_before_enter() {
        crate::workspace::tests::with_test_native_input_workspace(
            module_path!(),
            "qualified_create_status_ignores_hover_and_down_before_enter",
            |workspace, cx| {
                let address = "https://build.example.invalid";
                crate::host_link::disconnect(address);
                cx.update(|_, cx| crate::workspace::bind_keys(cx));
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.motion = crate::motion::Style::Off;
                        ws.settings.remote_hosts.push(crate::settings::RemoteHost {
                            id: "build".into(),
                            name: "Build".into(),
                            address: address.into(),
                            icon: crate::settings::HostIcon::Server,
                            paused: false,
                            home_key: None,
                            allow_script_questions: false,
                            script_questions_identity: None,
                        });
                        ws.open_switcher(window, cx);
                        let input = ws.switcher.as_ref().unwrap().input.clone();
                        input.update(cx, |i, cx| i.replace_all("Build: deploy", window, cx));
                    })
                    .unwrap();
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = cx.debug_bounds("switcher-list").unwrap().center();
                for hover in [true, false] {
                    if hover {
                        cx.simulate_mouse_move(position, None, Default::default());
                    } else {
                        cx.simulate_keystrokes("down");
                    }
                    workspace
                        .update(cx, |ws, _, _| assert!(ws.switcher.as_ref().unwrap().selected_key.is_none()))
                        .unwrap();
                    cx.simulate_keystrokes("enter");
                    workspace.update(cx, |ws, _, _| assert!(ws.switcher_is_open())).unwrap();
                    assert!(crate::host_link::is_disconnected(address));
                }
            },
        );
    }

    use super::{Entry, HostSnapshot, HostState, SessionEntry};
    use crate::icons::IconName;

    pub(super) fn entry(id: &str, label: &str) -> SessionEntry {
        SessionEntry { id: id.into(), label: label.into() }
    }
    pub(super) fn host<'a>(canonical: &str, name: &str, current: bool, state: HostState<'a>) -> HostSnapshot<'a> {
        HostSnapshot {
            canonical: canonical.into(),
            address: canonical.into(),
            name: name.into(),
            icon: if canonical == "local" { IconName::Monitor } else { IconName::Server },
            is_current: current,
            is_local: canonical == "local",
            disconnected: false,
            settings_index: None,
            current_session: None,
            state,
        }
    }

    pub(super) fn summary(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                Entry::HostHeader { host_name, status: Some(st), .. } => format!("== {host_name} ({st}) =="),
                Entry::HostHeader { host_name, .. } => format!("== {host_name} =="),
                Entry::Separator => "---".into(),
                Entry::Notice { text } => format!("[{text}]"),
                Entry::Session { label, .. } => label.clone(),
                Entry::RetryHost { host_name, reason, show_host, .. } => {
                    if *show_host {
                        format!("RETRY {host_name}: {reason}")
                    } else {
                        format!("RETRY: {reason}")
                    }
                }
                Entry::ResumeHost { .. } => "RESUME".into(),
                Entry::Create { query, host_name, multi_host, .. } => {
                    if *multi_host {
                        format!("+{query}@{host_name}")
                    } else {
                        format!("+{query}")
                    }
                }
                Entry::NewSession { host_name, is_current_host, query, .. } => {
                    match (is_current_host, query.as_deref()) {
                        (true, Some(name)) => format!("New Session “{name}”"),
                        (true, None) => "New Session".into(),
                        (false, _) => format!("New@{host_name}"),
                    }
                }
                Entry::AddRemoteHost => "Add Remote Host…".into(),
            })
            .collect()
    }
}
