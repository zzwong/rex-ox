//! Keep the ordinary key path independent of presenter binding detection.

use super::*;

impl Workspace {
    /// Try an app action before terminal input; repeats cannot look up a new binding.
    pub(super) fn handle_shortcut_ordinary(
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
                    self.send_key_with_prefix(key, &prefix, KeyDispatch::Unpaired.physical_key(ev), cx);
                    cx.stop_propagation();
                    return KeyDispatch::Taken;
                }
                Some(KeyRepeat::Terminal { .. }) => return KeyDispatch::Unpaired,
                Some(KeyRepeat::Server) => {}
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
                cx.notify();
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
                self.send_key_with_prefix(key, &prefix, KeyDispatch::Unpaired.physical_key(ev), cx);
                cx.stop_propagation();
                cx.notify();
                return KeyDispatch::Taken;
            }
            ServerKey::CommitText(by) => {
                // GPUI must still deliver the input method's actual text.
                self.remember_typed_key(by, ev, KeyDispatch::Unpaired.physical_key(ev), cx);
                return KeyDispatch::Taken;
            }
            ServerKey::Terminal => KeyDispatch::Terminal,
            ServerKey::ForwardAsInput => KeyDispatch::Unpaired,
        };
        if !ev.is_held {
            // Wayland repeats the press's text but reports live raw Shift; X11 supplies fresh text.
            let alt_press_shift = (k.modifiers.alt && cx.compositor_name() == "Wayland")
                .then(|| physical.map_or(k.modifiers.shift, |p| p.shift));
            self.remember_key(k, physical, KeyRepeat::Terminal { alt_press_shift });
        }
        dispatch
    }

    pub(super) fn on_key_down_ordinary(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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
        // Even an invisible preedit can hide the tab shortcut hints.
        if self.surface.empty_preedit != EmptyPreedit::Idle {
            cx.notify();
        }
        let composing = self.composition_owns_key(&ev.keystroke);
        if composing {
            self.surface.typed_by = composing_target;
            if self.surface.typed_by.is_none() && self.has_presenter_windows() {
                let mut by = TypedBy::new(None, false);
                by.composition = Some(self.main_surface_target(cx));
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
            cx.notify();
        }
        let k = &ev.keystroke;
        let physical = keys::current_physical();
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
        let dispatch = self.handle_shortcut_ordinary(ev, physical, composing, window, cx);
        if dispatch == KeyDispatch::Taken {
            return;
        }
        if !composing
            && !k.modifiers.modified()
            && matches!(k.key.as_str(), "enter" | "space")
            && self.onboarding_footer_has_focus(window)
        {
            // The focused GPUI button owns this press and synthesizes its click on key-up.
            return;
        }
        let physical_key = dispatch.physical_key(ev);
        let alt_press_shift = if ev.is_held
            && let Some(KeyRepeat::Terminal { alt_press_shift }) = self.repeat_for(&k.key, physical)
        {
            *alt_press_shift
        } else {
            None
        };
        let pane_has_focus =
            self.surface.focus.is_focused(window) || (self.activity_sidebar && self.activity_focus.is_focused(window));
        let route = keys::route_key_down(ev, physical, alt_press_shift);
        if self.refuse_key_during_file_paste(&route, &k.key, cx) {
            return;
        }
        match route {
            Route::LiteralText(key) => {
                let target = self.surface.typed_by.take().and_then(|by| by.composition);
                // Use the same focus as the stage's input handler. XKB leaves
                // key_char empty while composing; a completed stroke commits
                // its text in place of the mark, just like an IME commit.
                if pane_has_focus {
                    self.surface.marked_text = None;
                    self.surface.empty_preedit = EmptyPreedit::Idle;
                    if let Some(target) = target {
                        self.send_main_surface_key(target, key, &[], None, cx);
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
                self.send_key_with_prefix(key, &[], physical_key, cx);
                cx.stop_propagation();
            }
            Route::Text => self.remember_typed_key(TypedBy::new(physical, ev.is_held), ev, physical_key, cx),
            Route::Ignore => {}
        }
    }

    pub(super) fn replace_text_in_range_ordinary(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.accepts_text_input(window, cx) {
            return;
        }
        if !text.is_empty() {
            self.note_pane_key();
        }
        // XIM can send the empty preedit update after the commit.
        let had_mark = self.surface.marked_text.take().is_some();
        let had_preedit = had_mark || self.surface.empty_preedit != EmptyPreedit::Idle;
        self.surface.empty_preedit = if had_mark { EmptyPreedit::AfterVisibleCommit } else { EmptyPreedit::Idle };
        let mut by = self.surface.typed_by.take();
        let physical =
            by.as_ref().filter(|_| !had_mark).and_then(|by| by.physical_key(text, terminal_keys::down_code()));
        let target = by.as_mut().and_then(|by| by.composition.take().or_else(|| by.target.take())).or_else(|| {
            self.has_presenter_windows().then(|| {
                // Losing activation clears TypedBy, including an unfinished marked commit.
                (!had_mark).then(|| self.main_surface_target(cx)).flatten()
            })
        });
        let (keys, prefix) = TypedBy::commit(by, text);
        for key in keys {
            if let Some(target) = &target {
                if window.is_window_active() && self.chosen_pane().is_some() {
                    self.send_main_surface_key(target.clone(), key, &prefix, physical, cx);
                }
            } else {
                self.send_key_with_prefix(key, &prefix, physical, cx);
            }
        }
        if had_preedit || target.is_some() {
            cx.notify();
        }
    }

    pub(super) fn replace_and_mark_text_in_range_ordinary(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.accepts_text_input(window, cx) {
            return;
        }
        if self.session_input_paused() {
            let mut by = TypedBy::new(None, false);
            by.composition = Some(None);
            self.surface.typed_by = Some(by);
        } else if self.has_presenter_windows() {
            let mut by = self
                .surface
                .typed_by
                .take()
                .filter(|by| by.composition.is_some())
                .unwrap_or_else(|| TypedBy::new(None, false));
            if by.composition.is_none() {
                by.composition = Some(self.main_surface_target(cx));
            }
            self.surface.typed_by = Some(by);
        } else if self.surface.typed_by.as_ref().is_none_or(|by| by.composition.is_none()) {
            self.surface.typed_by = None;
        }
        let had_preedit = self.surface.marked_text.is_some();
        self.surface.empty_preedit.mark(had_preedit, text.is_empty());
        if !text.is_empty() || self.surface.empty_preedit == EmptyPreedit::ComposingKey {
            self.note_pane_key();
        }
        if had_preedit == text.is_empty() {
            self.reset_scrolling();
        }
        self.surface.marked_text = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }
}
