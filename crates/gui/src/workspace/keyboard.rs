use std::{
    collections::HashSet,
    ops::Range,
    time::{Duration, Instant},
};

use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};
use rex_core::input::PhysicalKey;
use serde_json::Value;

use super::{
    ActionOrigin, Command, Msg, SwitchIntent, Workspace, directional_hold,
    presenter_window::surface_target::SurfaceTarget, terminal_keys,
};
use crate::{
    find::FindDirection,
    keybind::{KeyPress, Keymap, PressBinding},
    keys::{self, Physical, Route},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum EmptyPreedit {
    #[default]
    Idle,
    AfterVisibleCommit,
    ClearedVisible,
    ComposingKey,
    NextKey,
}

pub const LEADER_WAIT: Duration = Duration::from_secs(4);
/// How soon after its key press text still counts as typed by that key.
const TYPED_BY_WINDOW: Duration = Duration::from_millis(250);

impl EmptyPreedit {
    pub(super) fn owns_key(&mut self, key: &Keystroke, has_mark: bool) -> bool {
        let compose = key.key == "multi_key";
        let state = std::mem::take(self);
        // XKB withholds text on the key that changes visible preedit to
        // invisible. An actual IME clear instead lets ordinary keys through.
        let continues = state == Self::ClearedVisible
            && (compose
                || (key.key_char.is_none()
                    && (key.key.starts_with("dead_") || matches!(keys::route(key, None), Route::Text))));
        if state == Self::ComposingKey || continues {
            *self = Self::NextKey;
            return true;
        }
        state == Self::NextKey || compose || has_mark
    }

    pub(super) fn mark(&mut self, has_mark: bool, text_empty: bool) {
        *self = if !text_empty {
            Self::Idle
        } else if has_mark || matches!(self, Self::AfterVisibleCommit | Self::ClearedVisible) {
            Self::ClearedVisible
        } else {
            // Protect an invisible XKB mark and the key that completes or cancels it.
            Self::ComposingKey
        };
    }
}

impl Workspace {
    // A presenter can draw the shared workspace last. Subscribe through the field's own window instead.
    pub(crate) fn subscribe_field(
        field: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
        handle: impl Fn(&mut Self, &Entity<InputState>, &InputEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> Subscription {
        let owner = cx.weak_entity();
        window.subscribe(field, cx, move |field, event, window, cx| {
            let _ = owner.update(cx, |ws, cx| handle(ws, &field, event, window, cx));
        })
    }

    /// Field bindings such as Enter run before key listeners, so list row keys and Shift+Delete in **Filter Tabs** go here.
    pub(super) fn intercept_list_row_keys(window: &Window, cx: &mut Context<Self>) -> Subscription {
        let id = window.window_handle().window_id();
        let this = cx.entity().downgrade();
        cx.intercept_keystrokes(move |ev, window, cx| {
            if window.window_handle().window_id() != id {
                return;
            }
            let _ = this.update(cx, |ws, cx| {
                if ws.switcher_is_open() {
                    return;
                }
                let key = &ev.keystroke;
                // The field binds Shift+Delete to deleting forward, and bindings run before key listeners.
                if key.key == "delete" && key.modifiers == Modifiers::shift() && ws.sidebar_filter_focused(window, cx) {
                    window.prevent_default();
                    cx.stop_propagation();
                    // A held key must not close another tab on repeat.
                    if !gpui_linux::last_key_held() {
                        ws.close_selected_sidebar_tab(window, cx);
                    }
                    return;
                }
                let field = match (&ws.palette, &ws.activity_panel) {
                    // The Change Keybinding step records the key instead.
                    (Some(p), _) if !matches!(p.mode, crate::palette::Mode::Keybinding { .. }) => {
                        Some(p.input.read(cx).focus_handle(cx))
                    }
                    (None, Some(a)) if !a.reveal.closing => Some(a.filter.read(cx).focus_handle(cx)),
                    _ => None,
                };
                if !field.is_some_and(|field| field.is_focused(window)) {
                    return;
                }
                let command = shortcut_with_physical(key, keys::current_physical(), &ws.keys);
                let direction = match &command {
                    Some(cmd) if ws.palette.is_none() => crate::activity_panel::popover_row_direction(cmd),
                    Some(Command::HighlightListRow(down)) => Some(*down),
                    _ => None,
                };
                if let Some(down) = direction {
                    window.prevent_default();
                    cx.stop_propagation();
                    ws.highlight_list_row(down, window, cx);
                } else if command.is_none()
                    && key.modifiers == Modifiers::control()
                    && matches!(key.key.as_str(), "home" | "end")
                    && ws.palette.as_ref().is_some_and(|p| p.has_list_navigation())
                {
                    // The input binds these to MoveToStart and MoveToEnd
                    // before the palette's key-down listener sees them.
                    window.prevent_default();
                    cx.stop_propagation();
                    ws.palette_list_key(key, window, cx);
                }
            });
        })
    }

    pub(super) fn intercept_tab_menu_keys(window: &Window, cx: &mut Context<Self>) -> Subscription {
        let id = window.window_handle().window_id();
        let this = cx.entity().downgrade();
        let mut held_by_menu = HashSet::new();
        cx.intercept_keystrokes(move |ev, window, cx| {
            if window.window_handle().window_id() != id {
                return;
            }
            let _ = this.update(cx, |ws, cx| {
                let open = ws.tab_menu_has_keys();
                let held = gpui_linux::last_key_held();
                if let Some(code) = terminal_keys::down_code().filter(|_| !is_modifier(&ev.keystroke.key)) {
                    if !held {
                        held_by_menu.remove(&code);
                        if open {
                            // Don't pair the menu press with a stale terminal press of this key.
                            ws.forget_held_terminal_key();
                        }
                    }
                    if open {
                        held_by_menu.insert(code);
                    } else if !held || !held_by_menu.contains(&code) {
                        return;
                    }
                } else if !open {
                    return;
                }
                // Repeats stay out of the field or pane revealed on dismissal. Key-up can
                // still pair with a terminal press from before the menu opened, if any.
                // GPUI dispatches field bindings such as Enter and Tab before raw keys.
                window.prevent_default();
                cx.stop_propagation();
                if open {
                    ws.tab_menu_key(&ev.keystroke, held, window, cx);
                }
            });
        })
    }

    pub(crate) fn prepare_tab_menu_keys(&mut self) {
        self.surface.typed_by = None;
        self.surface.marked_text = None;
        self.surface.empty_preedit = EmptyPreedit::Idle;
        self.clear_key_repeat();
    }

    /// Asks the server for this client's keymap: the built-in shortcuts and
    /// the Settings ones, layered with `init.lua`.
    pub fn fetch_keymap(&mut self) {
        self.fetch_keymap_with_pending(None, None);
    }

    pub(super) fn fetch_keymap_with_completion(&mut self, ready: Option<tokio::sync::oneshot::Sender<()>>) {
        self.fetch_keymap_with_pending(ready, None);
    }

    fn fetch_keymap_with_pending(
        &mut self,
        ready: Option<tokio::sync::oneshot::Sender<()>>,
        pending: Option<(String, Option<String>)>,
    ) {
        let (Some(ctl), Some(revision)) = (self.installed_control().cloned(), self.current_control_revision()) else {
            self.keymap_in_flight = None;
            self.keymap_changed_pending = pending;
            return;
        };
        let epoch = self.accepted_epoch();
        if ctl.is_unidentified_connection(epoch) {
            // With no client to register, keep the local shortcuts.
            self.keymap_in_flight = None;
            if let Some(ready) = ready {
                let _ = ready.send(());
            }
            return;
        }
        self.keymap_request += 1;
        let request = self.keymap_request;
        self.keymap_in_flight = Some(request);
        self.keymap_changed_pending = pending;
        let req = self.keymap_registration(revision);
        let tx = self.msg_tx.clone();
        let incarnation = self.incarnation();
        self.rt.spawn(async move {
            // A failed lookup still clears readiness and may start one follow-up read.
            let value = ctl.call_on_connection(epoch, "client.keymap", req).await.ok();
            let _ = tx.send(Msg::Keymap {
                client: ctl.client_id.clone(),
                incarnation,
                connection: epoch,
                request,
                value,
                ready,
            });
        });
    }

    pub(super) fn keymap_registration(&self, revision: u64) -> Value {
        let mut req = crate::actions::keymap_request(&self.actions, &self.settings.shortcuts);
        if revision < rex_core::open_request::MIN_REVISION
            && let Some(actions) = req["actions"].as_array_mut()
        {
            actions.retain(|action| action["name"] != rex_core::open_request::ACTION);
        }
        req
    }

    /// Puts changed shortcuts to use before Rex answers. A key given up here is at once free for what the host binds to it.
    pub(super) fn use_recorded_shortcuts(&mut self) {
        self.clear_shortcut_prefix();
        self.presenter_windows.keymap_generation += 1;
        self.keys = crate::keybind::Keymap::new(&self.settings.shortcuts);
        if let Some(map) = &mut self.server_keymap {
            map.set_local(&self.settings.shortcuts);
        }
    }

    pub(super) fn take_keymap(&mut self, v: &Value) {
        let mut map = crate::server_keymap::ServerKeymap::parse(v);
        map.set_local(&self.settings.shortcuts);
        let new_problems = self.server_keymap.as_ref().is_none_or(|m| m.problems != map.problems);
        if new_problems && let Some(first) = map.problems.first() {
            let more = map.problems.len() - 1;
            let text = if more == 0 { first.clone() } else { format!("{first} (and {more} more)") };
            self.toast(text, true);
        }
        self.keys = crate::keybind::Keymap::from_server(&map, &self.actions);
        self.presenter_windows.keymap_generation += 1;
        self.key_state.reload(&map);
        self.clear_shortcut_prefix();
        self.key_repeat = None;
        self.server_keymap = Some(map);
    }

    pub(super) fn matches_focused_block<'a>(
        &'a self,
        map: &crate::server_keymap::ServerKeymap,
        ev: &KeyDownEvent,
        physical: Option<Physical>,
        pane: impl FnOnce() -> Option<&'a str>,
    ) -> bool {
        map.has_block_bindings()
            && pane()
                .and_then(|id| self.displayed.snapshot().block(id)?.creator())
                .is_some_and(|creator| map.matches_block(creator, || keys::block_stroke(&ev.keystroke, physical)))
    }

    /// Lets the server's keymap decide what a key does before app shortcuts.
    fn server_key(
        &mut self,
        ev: &KeyDownEvent,
        physical: Option<Physical>,
        press: Option<&KeyPress>,
        composing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ServerKey {
        use crate::server_keymap::{Outcome, ServerKeymap};
        let empty;
        let map = match &self.server_keymap {
            Some(map) => map,
            None if self.key_state.modes.is_empty() => return ServerKey::Unbound,
            // A remote action can enter a mode before the keymap arrives.
            None => {
                empty = ServerKeymap::default();
                &empty
            }
        };
        let actions = &self.actions;
        let typed = self.key_state.pending.clone();
        let outcome = if ev.is_held {
            map.held(&self.key_state, |name| actions.repeats(name))
        } else if let Some(press) = press {
            let scoped = !composing
                && self.matches_focused_block(map, ev, physical, || {
                    let focused = self.surface.focus.is_focused(window)
                        || (self.activity_sidebar && self.activity_focus.is_focused(window));
                    if !focused
                        || self.session_input_paused()
                        || self.pending_pane_focus().is_some_and(|f| f.block.is_none())
                    {
                        return None;
                    }
                    self.chosen_pane()
                });
            map.resolve_with_scope(&mut self.key_state, press, scoped, |name| actions.performs(name))
        } else {
            return ServerKey::Unbound;
        };
        // The mode chip also disappears when the last press goes to the terminal.
        if !typed.is_empty() && self.key_state.pending.is_empty() {
            cx.notify();
        }
        match outcome {
            Outcome::Pass => ServerKey::Unbound,
            Outcome::Scoped
                if self.surface.copy.as_ref().is_some_and(|copy| self.chosen_pane() == Some(&copy.block)) =>
            {
                self.remember_key(&ev.keystroke, physical, KeyRepeat::CopyScoped);
                ServerKey::Taken
            }
            Outcome::Scoped | Outcome::Blocked => ServerKey::Terminal,
            Outcome::Wait { .. } | Outcome::Swallow => ServerKey::Taken,
            Outcome::Run { action, args, mode } if map.block_actions.contains(&action) => {
                self.run_pane_shortcut(&action, args.as_ref(), ev.is_held, window, cx);
                self.key_state.finish_binding(mode);
                ServerKey::Taken
            }
            Outcome::Run { action, args, mode } => {
                if action == "pane.send_key" && self.pause_pane_key(ev, window, cx) {
                    self.key_state.finish_binding(mode);
                    return ServerKey::Taken;
                }
                // The hints are for the sequence and the one-shot mode the key
                // is bound in, so both go on waiting for a key they list.
                if action == crate::hints::SHOW_KEY_HINTS {
                    self.key_state.pending = typed;
                    self.run_action(&action, args, ActionOrigin::Key(press), ev.is_held, window, cx);
                    return ServerKey::Taken;
                }
                self.run_action(&action, args, ActionOrigin::Key(press), ev.is_held, window, cx);
                self.key_state.finish_binding(mode);
                ServerKey::Taken
            }
            Outcome::Forward { .. } if self.pause_pane_key(ev, window, cx) => ServerKey::Taken,
            Outcome::Forward { prefix, key, .. } => ServerKey::forward(ev, physical, &key, &prefix, composing),
        }
    }

    pub(super) fn finish_keymap_read(&mut self, request: u64) {
        if self.keymap_in_flight == Some(request) {
            self.keymap_in_flight = None;
        }
    }

    pub(super) fn apply_current_keymap(&mut self, request: u64, value: Value, cx: &mut Context<Self>) {
        self.take_keymap(&value);
        self.keymap_stamp = Some((self.accepted_epoch(), request));
        self.finish_keymap_read(request);
        if let Some(palette) = &mut self.palette {
            palette.refresh_key_hints(&self.keys);
        }
        self.refresh_mode_step(cx);
    }

    /// Asks once more when a notice arrived mid-read and the reply did not carry that keymap.
    pub(super) fn finish_keymap_pending(&mut self, pending: Option<(String, Option<String>)>, connection: u64) {
        let Some((hash, instance_id)) = pending else { return };
        let covered = connection == self.accepted_epoch()
            && self.keymap_stamp == Some((self.accepted_epoch(), self.keymap_request))
            && self.server_keymap.as_ref().is_some_and(|map| map.identifies(&hash, instance_id.as_deref()));
        if !covered {
            self.fetch_keymap_with_pending(None, None);
        }
    }

    // A failed or delayed refresh leaves server_key dispatching the
    // installed map first, even after Settings changed the local fallback.
    pub(crate) fn shortcut_inspection_stamp(&self) -> Option<(u64, u64, bool)> {
        let (connection, installed) = self.keymap_stamp?;
        let current = self.keys.is_resolved() && self.current_control(connection) && self.keymap_request == installed;
        Some((installed, self.keymap_request, current))
    }

    pub(super) fn on_keymap_changed(&mut self, ev: &Value) {
        let payload = &ev["payload"];
        let hash = payload["hash"].as_str().unwrap_or_default().to_owned();
        let instance_id = payload["instance_id"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
        if self.repairing_keymap() {
            self.keymap_changed_pending = Some((hash, instance_id));
            return;
        }
        let current = self.keymap_stamp == Some((self.accepted_epoch(), self.keymap_request))
            && self.server_keymap.as_ref().is_some_and(|map| map.identifies(&hash, instance_id.as_deref()));
        if current {
            return;
        }
        let pending = (hash, instance_id);
        if self.keymap_in_flight.is_some() {
            self.keymap_changed_pending = Some(pending);
            return;
        }
        self.fetch_keymap_with_pending(None, Some(pending));
    }

    pub(crate) fn cancel_pending_keys(&mut self, cx: &mut Context<Self>) {
        if self.leader.is_some() || self.key_hints.is_some() || !self.key_state.pending.is_empty() {
            self.clear_shortcut_prefix();
            cx.notify();
        }
    }

    fn clear_shortcut_prefix(&mut self) {
        self.leader = None;
        self.key_hints = None;
        self.key_state.pending.clear();
    }

    pub(super) fn clear_shortcut_sequence(&mut self) {
        self.clear_shortcut_prefix();
        self.clear_key_repeat();
    }

    pub(super) fn finish_session_shortcuts(&mut self) {
        // A pending prefix belongs to the window, but only session shortcuts can repeat across attachments.
        if !matches!(
            self.key_repeat.as_ref().and_then(|(_, repeat)| self.repeated_command(repeat)),
            Some(Command::MoveTabToSession(_) | Command::CycleSession(_))
        ) {
            self.clear_key_repeat();
        }
    }

    fn repeated_command(&self, repeat: &KeyRepeat) -> Option<Command> {
        match repeat {
            KeyRepeat::Shortcut(cmd) => Some(cmd.clone()),
            KeyRepeat::Server => {
                let map = self.server_keymap.as_ref()?;
                let crate::server_keymap::Outcome::Run { action, args, .. } =
                    map.held(&self.key_state, |name| self.actions.repeats(name))
                else {
                    return None;
                };
                self.actions.command(&action, args.as_ref())
            }
            _ => None,
        }
    }

    pub(crate) fn clear_key_repeat(&mut self) {
        self.key_repeat = None;
        self.key_state.clear_repeat();
    }

    pub(super) fn remember_key(&mut self, k: &Keystroke, physical: Option<Physical>, repeat: KeyRepeat) {
        self.key_press_generation += 1;
        let press = PressId(self.key_press_generation);
        self.key_repeat = Some((RepeatKey::new(press, k, physical), repeat));
    }

    pub(super) fn repeat_press(
        &self,
        key: &rex_core::keys::RexKey,
        physical: Option<PhysicalKey>,
    ) -> Option<(PressId, &KeyRepeat)> {
        let (record, repeat) = self.key_repeat.as_ref()?;
        let physical = physical?;
        (key.action == "press" && record.code == Some(physical.code)).then_some((record.press, repeat))
    }

    pub(super) fn clear_repeat_for_press(&mut self, press: Option<PressId>) {
        if let Some(press) = press
            && self.key_repeat.as_ref().is_some_and(|(record, _)| record.press == press)
        {
            self.clear_key_repeat();
        }
    }

    pub(super) fn repeat_for(&self, logical: &str, physical: Option<Physical>) -> Option<&KeyRepeat> {
        let (key, repeat) = self.key_repeat.as_ref()?;
        key.matches(logical, physical).then_some(repeat)
    }

    /// GPUI actions dispatch before raw key-down listeners have a chance to claim the key.
    pub(crate) fn overlay_action_takes_key(&mut self, logical: &str) -> bool {
        if gpui_linux::last_key_held() {
            self.repeat_for(logical, keys::current_physical()).is_none()
        } else {
            self.clear_key_repeat();
            true
        }
    }

    pub(crate) fn remember_shortcut(&mut self, k: &Keystroke, physical: Option<Physical>, cmd: &Command) {
        self.remember_key(k, physical, KeyRepeat::Shortcut(cmd.clone()));
    }

    pub(crate) fn overlay_has_keys(&self, window: &Window, cx: &App) -> bool {
        self.palette.is_some()
            || self.rename.is_some()
            || self.surface.find.is_some()
            || self.popover_has_keys()
            || self.sidebar_filter_focused(window, cx)
            || self.sidebar_filter_button.is_focused(window)
            || self.ssh_ask.is_some()
    }

    pub(crate) fn key_repeat_precedes_overlay(
        &mut self,
        ev: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.overlay_has_keys(window, cx) {
            return false;
        }
        let Some(repeat) = self.repeat_for(&ev.keystroke.key, keys::current_physical()) else { return false };
        if self.surface.find.is_some() {
            // Find Next and Previous can open the field themselves on the first press.
            if let Some(Command::FindNext(next)) = self.repeated_command(repeat) {
                self.find_step(FindDirection::from_next(next), cx);
            }
        }
        true
    }

    pub(super) fn command_from_key(
        &mut self,
        cmd: Command,
        intent: SwitchIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cmd == Command::OpenPalette && self.has_waiting_question() && self.open_waiting_question(window, cx) {
            return;
        }
        if matches!(cmd, Command::MoveTabToSession(_)) {
            return self.move_tab_from_key(|ws| ws.command_from_action(cmd, intent, window, cx));
        }
        self.command_from_action(cmd, intent, window, cx);
    }

    fn handle_shortcut(
        &mut self,
        ev: &KeyDownEvent,
        physical: Option<Physical>,
        composing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> KeyDispatch {
        if !self.main_stage_requires_address() {
            return self.handle_shortcut_ordinary(ev, physical, composing, window, cx);
        }
        self.handle_presenter_shortcut(ev, physical, composing, window, cx)
    }

    /// The dedicated Menu key is a fallback after Rex and local bindings.
    /// A terminal may already use Shift+F10 for its own menu.
    pub(super) fn pane_menu_shortcut(&mut self, ev: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) -> bool {
        if ev.keystroke.key != "menu"
            || ev.keystroke.modifiers != Modifiers::default()
            || ev.is_held
            || !self.surface.focus.is_focused(window)
            || self.surface.drag.is_some()
        {
            return false;
        }
        // A menu pins its actions to one pane. Relative focus may still be
        // waiting for Rex to name that pane.
        let target = match self.surface.key {
            super::SurfaceKey::Main if !self.session_input_paused() && !self.displayed.awaiting_view_paint() => {
                self.main_surface_target(cx)
            }
            super::SurfaceKey::Presenter(token) if self.is_layer_stage() => {
                self.presenter_input_block(token).and_then(|block| self.surface_target(self.entered_presenter(), block))
            }
            _ => None,
        };
        target.is_some_and(|target| self.open_terminal_menu(&target.block, None, cx))
    }

    fn handle_presenter_shortcut(
        &mut self,
        ev: &KeyDownEvent,
        physical: Option<Physical>,
        composing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> KeyDispatch {
        let k = &ev.keystroke;
        if ev.is_held {
            match self.repeat_for(&k.key, physical) {
                Some(KeyRepeat::Shortcut(cmd)) if crate::commands::repeats(cmd) => {
                    let cmd = cmd.clone();
                    self.surface.typed_by = None;
                    self.command_from_key(cmd, SwitchIntent::Chosen, window, cx);
                    cx.stop_propagation();
                    return KeyDispatch::Taken;
                }
                Some(KeyRepeat::Forward { key, prefix }) => {
                    // X11 can change modifiers mid-hold; the script still owns the original chord.
                    let mut key = key.clone();
                    let prefix = prefix.clone();
                    key.action = "repeat";
                    self.send_forwarded_binding(key, &prefix, KeyDispatch::Unpaired.physical_key(ev), None, cx);
                    cx.stop_propagation();
                    return KeyDispatch::Taken;
                }
                Some(KeyRepeat::Terminal { .. }) => return KeyDispatch::Unpaired,
                Some(KeyRepeat::Server) => {}
                // A held terminal press still owns its repeats after painting clears its record.
                None if self.main_directional_terminal_repeat().is_some() => return KeyDispatch::Unpaired,
                _ => {
                    self.surface.typed_by = None;
                    cx.stop_propagation();
                    return KeyDispatch::Taken;
                }
            }
        }

        let press = (!ev.is_held).then(|| KeyPress::new(k, physical)).flatten();
        if !ev.is_held {
            self.remember_key(k, physical, KeyRepeat::Server);
        }
        let dispatch = match self.server_key(ev, physical, press.as_ref(), composing, window, cx) {
            ServerKey::Taken => {
                cx.stop_propagation();
                self.redraw_entered_stage(cx);
                return KeyDispatch::Taken;
            }
            ServerKey::Unbound => {
                if let Some(cmd) = press.as_ref().and_then(|press| shortcut_for_press(press, &self.keys)) {
                    self.remember_shortcut(k, physical, &cmd);
                    let intent = if cmd == Command::Paste {
                        self.paste_key_intent(press.as_ref())
                    } else {
                        SwitchIntent::Chosen
                    };
                    self.command_from_key(cmd, intent, window, cx);
                    cx.stop_propagation();
                    return KeyDispatch::Taken;
                }
                if !composing && self.pane_menu_shortcut(ev, window, cx) {
                    cx.stop_propagation();
                    return KeyDispatch::Taken;
                }
                KeyDispatch::Terminal
            }
            ServerKey::Forward(key, prefix) => {
                if !ev.is_held {
                    self.remember_key(k, physical, KeyRepeat::Forward { key: key.clone(), prefix: prefix.clone() });
                }
                self.send_forwarded_binding(key, &prefix, KeyDispatch::Unpaired.physical_key(ev), None, cx);
                cx.stop_propagation();
                cx.notify();
                return KeyDispatch::Taken;
            }
            ServerKey::CommitText(mut by) => {
                // GPUI must still deliver the input method's actual text.
                by.server_binding = true;
                self.remember_presenter_typed_key(by, ev, KeyDispatch::Unpaired.physical_key(ev), cx);
                return KeyDispatch::Taken;
            }
            ServerKey::Terminal => KeyDispatch::Terminal,
            ServerKey::ForwardAsInput if composing => KeyDispatch::Unpaired,
            ServerKey::ForwardAsInput => KeyDispatch::Forwarded,
        };
        if !ev.is_held {
            // Wayland repeats the press's text but reports live raw Shift; X11 supplies fresh text.
            let alt_press_shift = (k.modifiers.alt && cx.compositor_name() == "Wayland")
                .then(|| physical.map_or(k.modifiers.shift, |p| p.shift));
            self.remember_key(k, physical, KeyRepeat::Terminal { alt_press_shift });
        }
        dispatch
    }

    pub(super) fn retire_session_composition(&mut self) {
        // A platform can deliver the commit after the handoff. Keep the
        // composition without a send target until that commit or a new key.
        let composing = self.surface.marked_text.take().is_some()
            || self.surface.typed_by.as_ref().is_some_and(|by| matches!(by.composition, Some(None)))
            || !matches!(self.surface.empty_preedit, EmptyPreedit::Idle | EmptyPreedit::AfterVisibleCommit);
        // Only the main stage registers a native input method handler.
        self.surface.typed_by = (composing && self.surface.key.allows_stage_input()).then(|| {
            let mut by = TypedBy::new(None, false);
            by.composition = Some(None);
            by
        });
        self.surface.empty_preedit = EmptyPreedit::Idle;
    }

    pub(super) fn composition_owns_key(&mut self, key: &Keystroke) -> bool {
        let composing = self.surface.empty_preedit.owns_key(key, self.surface.marked_text.is_some());
        if composing {
            self.clear_shortcut_prefix();
        }
        composing
    }

    /// Any fresh press closes Show Key Hints. A repeat doesn't, so holding
    /// the key that opened the card leaves it up.
    pub(crate) fn dismiss_key_hints(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if !ev.is_held && !is_modifier(&ev.keystroke.key) && self.key_hints.take().is_some() {
            cx.notify();
        }
    }

    pub fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if crate::quick_terminal::opening_from(window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        // Do not start another host’s sequence or queue typing while a
        // keyboard session choice is waiting for a new attachment.
        if self.switches.cycling_host() && !self.overlay_has_keys(window, cx) {
            let key = &ev.keystroke;
            if !ev.is_held && key.key == "escape" && !key.modifiers.modified() {
                self.escape_session_switch(cx);
            } else if !is_modifier(&key.key) {
                self.reject_pending_session_input(cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if !self.main_stage_requires_address() {
            return self.on_key_down_ordinary(ev, window, cx);
        }
        self.on_key_down_presenter(ev, keys::current_physical(), window, cx);
    }

    pub(super) fn on_key_down_presenter(
        &mut self,
        ev: &KeyDownEvent,
        physical: Option<Physical>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.stage_input_in(window) {
            return;
        }
        #[cfg(feature = "terminal-bench")]
        if self.presenter_lab_key(ev, window, cx) {
            return;
        }
        // Keep the target of an ongoing composition through its later key events.
        let composing_target = self.surface.typed_by.take().filter(|by| by.composition.is_some());
        if self.tab_menu_has_keys() {
            // Pending bindings can replay a raw key without the interceptor.
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let composing = self.composition_owns_key(&ev.keystroke);
        if composing {
            self.surface.typed_by = composing_target;
            if self.surface.typed_by.is_none() {
                let mut by = TypedBy::new(None, false);
                by.composition = Some(self.main_composition_target(cx));
                self.surface.typed_by = Some(by);
            }
        }
        #[cfg(feature = "terminal-bench")]
        crate::terminal_bench::key(&ev.keystroke.key, window.window_handle().window_id());
        // A key takes a tab's card down, wherever the keys go.
        if self.dismiss_card() {
            cx.notify();
        }
        if ev.keystroke.key == "escape" && self.cancel_shelf_press() {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.context_menu_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.overlay_has_keys(window, cx) {
            self.surface.typed_by = None;
            return;
        }
        if self.leader.is_some_and(|at| at.elapsed() > LEADER_WAIT) {
            self.leader = None;
        }
        let k = &ev.keystroke;
        if self.copy_mode_key(ev, physical, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.leader.is_some() {
            self.surface.typed_by = None;
            if ev.is_held {
                cx.stop_propagation();
                return;
            }
            if let Some(cmd) = crate::hints::follow(k, self.snapshot().raw()) {
                self.leader = None;
                self.command_from_key(cmd, SwitchIntent::Chosen, window, cx);
            } else if !is_modifier(&k.key) {
                self.leader = None;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if !composing && !ev.is_held && k.key == "escape" && !k.modifiers.modified() && self.escape_session_switch(cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let dispatch = self.handle_presenter_shortcut(ev, physical, composing, window, cx);
        if dispatch == KeyDispatch::Taken || self.pause_pane_key(ev, window, cx) {
            return;
        }
        if !composing
            && !k.modifiers.modified()
            && matches!(k.key.as_str(), "enter" | "space")
            && self.onboarding_has_focus(window)
        {
            // The focused GPUI button owns this press and synthesizes its click on key-up.
            return;
        }
        let physical_key = dispatch.physical_key(ev);
        let alt_press_shift = if ev.is_held {
            match self.repeat_for(&k.key, physical) {
                Some(KeyRepeat::Terminal { alt_press_shift }) => *alt_press_shift,
                None => self.main_directional_terminal_repeat().and_then(|repeat| repeat.alt_press_shift),
                _ => None,
            }
        } else {
            None
        };
        let pane_has_focus =
            self.surface.focus.is_focused(window) || (self.activity_sidebar && self.activity_focus.is_focused(window));
        match keys::route_key_down(ev, physical, alt_press_shift) {
            Route::LiteralText(key) => {
                let target = self.surface.typed_by.take().and_then(|by| by.composition);
                // Use the same focus as the stage's input handler. XKB leaves
                // key_char empty while composing; a completed stroke commits
                // its text in place of the mark, just like an IME commit.
                if pane_has_focus {
                    self.surface.marked_text = None;
                    self.surface.empty_preedit = EmptyPreedit::Idle;
                    if dispatch == KeyDispatch::Forwarded {
                        self.send_forwarded_binding(key, &[], physical_key, target, cx);
                    } else if let Some(target) = target {
                        if !self.refuse_during_directional_hold(
                            super::SurfaceKey::Main,
                            directional_hold::TEXT_NOT_SENT,
                            cx,
                        ) {
                            self.send_main_surface_key(target, key, &[], None, cx);
                        }
                    } else {
                        self.send_key_with_prefix(key, &[], KeyDispatch::Unpaired.physical_key(ev), cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            _ if composing => {
                if pane_has_focus && !is_modifier(&k.key) {
                    self.note_pane_key();
                }
            }
            Route::Key(key) => {
                if dispatch == KeyDispatch::Forwarded {
                    self.send_forwarded_binding(key, &[], physical_key, None, cx);
                } else {
                    self.send_key_with_prefix(key, &[], physical_key, cx);
                }
                cx.stop_propagation();
            }
            Route::Text => {
                let mut by = TypedBy::new(physical, ev.is_held);
                by.server_binding = dispatch == KeyDispatch::Forwarded;
                self.remember_presenter_typed_key(by, ev, physical_key, cx);
            }
            Route::Ignore => {}
        }
    }

    pub(super) fn pause_pane_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if is_modifier(&ev.keystroke.key) || !self.swallow_question_input(window, cx) {
            return false;
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    fn remember_presenter_typed_key(
        &mut self,
        mut by: TypedBy,
        ev: &KeyDownEvent,
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        self.settle_directional_hold_now(super::SurfaceKey::Main, cx);
        if self.post_restore.is_some() {
            by.target = Some(None);
        }
        self.remember_typed_key(by, ev, physical, cx);
    }

    pub(super) fn remember_typed_key(
        &mut self,
        mut by: TypedBy,
        ev: &KeyDownEvent,
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        self.note_pane_key();
        if self.keeps_main_tab() {
            by.target = Some(self.main_surface_target(cx));
        }
        by.set_physical_commit(ev, physical);
        if by.physical_commit.is_some() {
            let at = by.at;
            let key = self.surface.key;
            // The ordinary text fallback runs before the platform returns to the event loop.
            // A later IME commit is not a physical key event.
            cx.spawn(async move |this, cx| {
                let _ = key.update(&this, cx, |ws, _| {
                    if let Some(by) = ws.surface.typed_by.as_mut().filter(|by| by.at == at) {
                        by.physical_commit = None;
                    }
                });
            })
            .detach();
        }
        self.surface.typed_by = Some(by);
    }

    /// A dropdown from the toolbar is open, with its field taking the keys.
    pub fn popover_has_keys(&self) -> bool {
        self.switcher.as_ref().is_some_and(|s| !s.reveal.closing)
            || self.activity_panel.as_ref().is_some_and(|p| !p.reveal.closing)
    }
}

pub(super) fn is_modifier(key: &str) -> bool {
    matches!(key, "shift" | "control" | "alt" | "platform" | "function" | "capslock")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct PressId(u64);

/// X11 can resume an older key's repeat after a newer key is released.
/// Match by position when possible so modifier changes cannot change the owner.
pub(super) struct RepeatKey {
    pub(super) press: PressId,
    identity: RepeatIdentity,
    code: Option<u32>,
    pub(super) focus: Option<super::pane_focus::FocusReply>,
    pub(super) undo: Option<std::sync::Arc<super::group_undo_input::UndoInput>>,
    /// The tab a move to another session started with, or an empty ID.
    pub(super) moving: Option<String>,
}

enum RepeatIdentity {
    Physical(&'static str),
    Logical(String),
}

impl RepeatKey {
    fn new(press: PressId, k: &Keystroke, physical: Option<Physical>) -> Self {
        let identity = physical
            .and_then(|p| p.name)
            .map_or_else(|| RepeatIdentity::Logical(k.key.clone()), RepeatIdentity::Physical);
        Self { press, identity, code: terminal_keys::down_code(), focus: None, undo: None, moving: None }
    }

    // A shell without release reports has no KeyHold. Until the press is accepted,
    // an OS repeat can only wait on the same choice, even if the user clicks again.
    pub(super) fn can_repeat_after(&self, reply: Option<&super::pane_focus::FocusReply>) -> bool {
        self.focus.as_ref().is_none_or(|press| {
            reply.is_some_and(|pending| pending.same_channel(press))
                || matches!(*press.borrow(), Some(super::FocusView::Confirmed(_)))
        })
    }

    fn matches(&self, logical: &str, physical: Option<Physical>) -> bool {
        match &self.identity {
            RepeatIdentity::Physical(name) => physical.is_some_and(|p| p.name == Some(*name)),
            RepeatIdentity::Logical(name) => logical == name,
        }
    }
}

pub(super) enum KeyRepeat {
    Server,
    Shortcut(Command),
    Forward { key: rex_core::keys::RexKey, prefix: Vec<String> },
    CopyBinding { command: Command, repeats: bool },
    CopyKey,
    CopyScoped,
    Terminal { alt_press_shift: Option<bool> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyDispatch {
    Taken,
    Terminal,
    Unpaired,
    Forwarded,
}

impl KeyDispatch {
    fn physical_key(self, ev: &KeyDownEvent) -> Option<PhysicalKey> {
        terminal_keys::down_code().map(|code| PhysicalKey { code, pair_release: self == Self::Terminal && !ev.is_held })
    }
}

enum ServerKey {
    Taken,
    Unbound,
    Terminal,
    /// Preserve the normal key encoding without arming a terminal release for Lua.
    ForwardAsInput,
    Forward(rex_core::keys::RexKey, Vec<String>),
    /// The input method supplies the last key of this server sequence.
    CommitText(TypedBy),
}

impl ServerKey {
    fn forward(
        ev: &KeyDownEvent,
        physical: Option<Physical>,
        key: &crate::keybind::Chord,
        prefix: &[crate::keybind::Chord],
        composing: bool,
    ) -> Self {
        let by_position = key.physical_key().is_some();
        // Even a physical binding must leave keys owned by a composition alone.
        // Outside composition a single-key forward normally uses terminal input.
        if composing || (prefix.is_empty() && !by_position) {
            return Self::ForwardAsInput;
        }
        let prefix = prefix.iter().map(crate::keybind::Chord::server_spelling).collect::<Vec<_>>();
        match keys::route_forward(&ev.keystroke, physical, by_position, ev.is_held) {
            Route::Key(key) => Self::Forward(key, prefix),
            Route::Text if !prefix.is_empty() => {
                let mut chars = ev.keystroke.key_char.as_deref().unwrap_or_default().chars();
                let (Some(c), None) = (chars.next(), chars.next()) else { return Self::ForwardAsInput };
                let mut by = TypedBy::new(physical, ev.is_held);
                by.forward = Some((c, prefix));
                Self::CommitText(by)
            }
            Route::Text | Route::LiteralText(_) | Route::Ignore => Self::ForwardAsInput,
        }
    }
}

pub(super) struct TypedBy {
    physical: Option<Physical>,
    is_held: bool,
    at: Instant,
    forward: Option<(char, Vec<String>)>,
    server_binding: bool,
    physical_commit: Option<(PhysicalKey, char)>,
    // Some(None) is an input event that arrived without authority to send.
    target: Option<Option<SurfaceTarget>>,
    composition: Option<Option<SurfaceTarget>>,
}

fn printable_scalar(text: &str) -> Option<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if !c.is_control() => Some(c),
        _ => None,
    }
}

impl TypedBy {
    pub(super) fn new(physical: Option<Physical>, is_held: bool) -> Self {
        Self {
            physical,
            is_held,
            at: Instant::now(),
            forward: None,
            server_binding: false,
            physical_commit: None,
            target: None,
            composition: None,
        }
    }

    pub(super) fn set_physical_commit(&mut self, ev: &KeyDownEvent, physical: Option<PhysicalKey>) {
        self.physical_commit = physical.zip(ev.keystroke.key_char.as_deref().and_then(printable_scalar));
    }

    pub(super) fn physical_key(&self, text: &str, down: Option<u32>) -> Option<PhysicalKey> {
        let (physical, expected) = self.physical_commit?;
        (down == Some(physical.code) && printable_scalar(text) == Some(expected) && self.at.elapsed() < TYPED_BY_WINDOW)
            .then_some(physical)
    }

    pub(super) fn commit(
        typed_by: Option<Self>,
        text: &str,
    ) -> (impl Iterator<Item = rex_core::keys::RexKey>, Vec<String>) {
        // A longer or delayed commit has no one key behind it. A different
        // character may be a compose fallback delivered before the next key-down.
        let (physical, is_held, prefix) = typed_by
            .filter(|by| {
                by.at.elapsed() < TYPED_BY_WINDOW
                    && text.chars().count() == 1
                    && by.forward.as_ref().is_none_or(|(expected, _)| text.starts_with(*expected))
            })
            .map_or((None, false, Vec::new()), |by| {
                (by.physical, by.is_held, by.forward.map_or_else(Vec::new, |(_, prefix)| prefix))
            });
        let keys = text.chars().map(move |c| {
            let mut key = keys::typed(c, physical);
            if is_held {
                key.action = "repeat";
            }
            key
        });
        (keys, prefix)
    }
}

/// The app's own keys. They hold ctrl and shift, which leaves plain ctrl
/// keys to the terminal, except the text size keys every terminal takes
/// (ctrl with =, - and 0) and ctrl with page up or down for tabs.
pub fn shortcut(k: &Keystroke, keys: &Keymap) -> Option<Command> {
    shortcut_with_physical(k, None, keys)
}

pub fn shortcut_with_physical(k: &Keystroke, physical: Option<Physical>, keys: &Keymap) -> Option<Command> {
    shortcut_for_press(&KeyPress::new(k, physical)?, keys)
}

pub(super) fn shortcut_for_press(press: &KeyPress, keys: &Keymap) -> Option<Command> {
    match keys.lookup_press(press) {
        PressBinding::Command(cmd) => Some(cmd),
        PressBinding::Reserved | PressBinding::Unbound => None,
    }
}

gpui_kit::actions!(rex, [SendTab, SendBackTab]);

/// Outside the terminal, Tab actions beat the window root's focus cycling.
/// The terminal suppresses both actions so it can read the raw key event.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", SendTab, Some("Rex")),
        KeyBinding::new("shift-tab", SendBackTab, Some("Rex")),
        KeyBinding::new("tab", NoAction, Some("RawTab")),
        KeyBinding::new("shift-tab", NoAction, Some("RawTab")),
        // The component library binds Inspector globally, including inside fields.
        KeyBinding::new("ctrl-shift-i", NoAction, None),
    ]);
}

impl Workspace {
    /// Which way a list row binding on this Tab press points, if Tab has one.
    fn tab_list_binding(&self, back: bool, ev: Option<&KeyDownEvent>) -> Option<bool> {
        let typed;
        let k = match ev {
            Some(ev) => &ev.keystroke,
            None => {
                typed = Keystroke::parse(if back { "shift-tab" } else { "tab" }).ok()?;
                &typed
            }
        };
        match shortcut_with_physical(k, keys::current_physical(), &self.keys) {
            Some(Command::HighlightListRow(down)) => Some(down),
            _ => None,
        }
    }

    pub fn tab_key(&mut self, back: bool, ev: Option<&KeyDownEvent>, window: &mut Window, cx: &mut Context<Self>) {
        // A bound action runs before any key listener sees the press.
        if ev.is_none() && self.key_hints.take().is_some() {
            cx.notify();
        }
        if !self.stage_keys_available(window, cx) || (ev.is_some_and(|ev| ev.is_held) && window.default_prevented()) {
            return;
        }
        if ev.is_none() && !self.overlay_action_takes_key("tab") {
            return;
        }
        // A bound Tab bypasses context_menu_key. Like other unhandled keys,
        // it dismisses the menu before reaching its normal destination.
        if self.surface.menu.is_some() {
            self.close_context_menu(cx);
        }
        let composing_target = self.surface.typed_by.take().filter(|by| by.composition.is_some());
        let composing = ev.is_some_and(|ev| self.composition_owns_key(&ev.keystroke));
        if composing {
            self.surface.typed_by = composing_target;
        }
        if self.resume_card_tab(window, cx) {
            return;
        }
        if (self.is_quick_terminal() || self.rename.is_none()) && self.toolbar.focus.contains_focused(window, cx) {
            if back {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            if !self.toolbar.focus.contains_focused(window, cx) {
                self.surface.focus.focus(window, cx);
            }
            return;
        }
        // Neither Find nor the folded filter button should send Tab to a pane.
        if self.surface.find.is_some() || self.sidebar_filter_button.is_focused(window) {
            return;
        }
        if self.sidebar_filter_focused(window, cx) {
            self.sidebar_filter_move(if back { -1 } else { 1 }, cx);
            return;
        }
        // Tab bound to a list row action moves the way the binding says,
        // ahead of Tab's own direction.
        let by = match self.tab_list_binding(back, ev) {
            Some(down) => {
                if down {
                    1
                } else {
                    -1
                }
            }
            None => {
                if back {
                    -1
                } else {
                    1
                }
            }
        };
        if self.palette.is_some() {
            if let Some(p) = self.palette_input(cx) {
                p.move_selection(by);
                self.preview_selected(cx);
                cx.notify();
            }
            return;
        }
        if self.switcher.as_ref().is_some_and(|s| !s.reveal.closing) {
            self.switcher_move(by, cx);
            return;
        }
        if self.activity_panel.as_ref().is_some_and(|p| !p.reveal.closing) {
            self.activity_move(by, cx);
            return;
        }
        if self.rename.is_some() || (ev.is_none() && self.surface.copy.is_some()) {
            return;
        }
        if let Some(ev) = ev
            && self.copy_mode_key(ev, keys::current_physical(), window, cx)
        {
            return;
        }
        if self.leader.take().is_some() {
            cx.notify();
            return;
        }
        let dispatch = ev.map_or(KeyDispatch::Unpaired, |ev| {
            self.handle_shortcut(ev, keys::current_physical(), composing, window, cx)
        });
        if dispatch == KeyDispatch::Taken {
            return;
        }
        if composing {
            self.note_pane_key();
            return;
        }
        if !self.overlay_has_keys(window, cx)
            && (self.onboarding_tab(back, window, cx) || self.presented_stage_tab_key(window, cx))
        {
            return;
        }
        if self.swallow_question_input(window, cx) {
            return;
        }
        let key = rex_core::keys::RexKey {
            text: if back { String::new() } else { "\t".into() },
            unshifted: 9,
            shift: back,
            action: if ev.is_some_and(|ev| ev.is_held) { "repeat" } else { "press" },
            ..rex_core::keys::RexKey::named("tab")
        };
        self.send_key_with_prefix(key, &[], ev.and_then(|ev| dispatch.physical_key(ev)), cx);
    }

    fn stage_keys_available(&self, window: &Window, cx: &App) -> bool {
        self.stage_input_in(window) && !self.tab_menu_has_keys() && !crate::quick_terminal::opening_from(window, cx)
    }
}

impl EntityInputHandler for Workspace {
    fn accepts_text_input(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.stage_keys_available(window, cx)
            && !(self.is_quick_terminal() && self.toolbar.focus.contains_focused(window, cx))
    }

    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _actual: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.stage_input_in(window).then_some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        if !self.stage_input_in(window) {
            return None;
        }
        self.surface.marked_text.as_ref().map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stage_input_in(window) {
            return;
        }
        self.surface.typed_by = None;
        self.surface.empty_preedit = EmptyPreedit::Idle;
        self.surface.marked_text = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !text.is_empty() && self.surface.typed_by.is_none() {
            self.cancel_pending_keys(cx);
        }
        if !text.is_empty() && self.swallow_question_input(window, cx) {
            self.unmark_text(window, cx);
            return;
        }
        if !text.is_empty() && self.accepts_text_input(window, cx) && self.input_during_file_drag(false, cx) {
            self.surface.typed_by = None;
            // XIM can send the empty preedit update after the commit.
            self.surface.empty_preedit = if self.surface.marked_text.take().is_some() {
                EmptyPreedit::AfterVisibleCommit
            } else {
                EmptyPreedit::Idle
            };
            return cx.notify();
        }
        if !self.main_stage_requires_address() {
            return self.replace_text_in_range_ordinary(_range, text, window, cx);
        }
        self.replace_presenter_text(text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_keys(cx);
        if !self.main_stage_requires_address() {
            return self.replace_and_mark_text_in_range_ordinary(_range, text, _selected, window, cx);
        }
        self.mark_presenter_text(text, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        _range: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if !self.stage_input_in(window) {
            return None;
        }
        crate::stage::cursor_bounds(self)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Workspace {
    fn mark_presenter_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_text_input(window, cx) {
            return;
        }
        let mut by = self
            .surface
            .typed_by
            .take()
            .filter(|by| by.composition.is_some())
            .unwrap_or_else(|| TypedBy::new(None, false));
        if by.composition.is_none() {
            by.composition = Some(self.main_composition_target(cx));
        }
        self.surface.typed_by = Some(by);
        let had_preedit = self.surface.marked_text.is_some();
        self.surface.empty_preedit.mark(had_preedit, text.is_empty());
        if !text.is_empty() || self.surface.empty_preedit == EmptyPreedit::ComposingKey {
            self.dismiss_title_card(cx);
            self.note_pane_key();
        }
        if had_preedit == text.is_empty() {
            self.reset_scrolling();
        }
        self.surface.marked_text = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn replace_presenter_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_text_input(window, cx) {
            return;
        }
        if !text.is_empty() {
            self.dismiss_title_card(cx);
            self.note_pane_key();
        }
        // XIM can send the empty preedit update after the commit.
        let had_mark = self.surface.marked_text.take().is_some();
        self.surface.empty_preedit = if had_mark { EmptyPreedit::AfterVisibleCommit } else { EmptyPreedit::Idle };
        let mut by = self.surface.typed_by.take();
        if !text.is_empty() && window.is_window_active() && self.reject_pending_tab_move_input(cx) {
            return;
        }
        let physical =
            by.as_ref().filter(|_| !had_mark).and_then(|by| by.physical_key(text, terminal_keys::down_code()));
        // Only a key's own commit can wait for a directional choice; other text has no key behind it.
        let composed = physical.is_none() || by.as_ref().is_some_and(|by| by.composition.is_some());
        if composed && self.refuse_during_directional_hold(super::SurfaceKey::Main, directional_hold::TEXT_NOT_SENT, cx)
        {
            cx.notify();
            return;
        }
        let target = by
            .as_mut()
            .and_then(|by| by.composition.take().or_else(|| by.target.take()))
            .unwrap_or_else(|| (!had_mark).then(|| self.main_surface_target(cx)).flatten());
        let server_binding = by.as_ref().is_some_and(|by| by.server_binding);
        let (keys, prefix) = TypedBy::commit(by, text);
        if window.is_window_active() {
            for key in keys {
                if server_binding {
                    self.send_forwarded_binding(key, &prefix, physical, Some(target.clone()), cx);
                } else {
                    let mut held = std::mem::take(&mut self.surface.held_terminal_keys);
                    let taken =
                        self.hold_directional_key(super::SurfaceKey::Main, &mut held, &key, &prefix, physical, cx);
                    self.surface.held_terminal_keys.extend(held);
                    if !taken {
                        self.send_main_surface_key(target.clone(), key, &prefix, physical, cx);
                    }
                }
            }
        }
        cx.notify();
    }
}

mod ordinary;
#[cfg(test)]
mod tests;
