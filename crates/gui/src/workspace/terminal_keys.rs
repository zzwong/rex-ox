use std::{collections::HashMap, time::Instant};

use ghostty_vt::key::KittyKeyFlags;
use gpui_kit::{Context, Modifiers};
use rex_core::{
    input::{DeferredFocusKey, KeyHold, PhysicalKey},
    keys::RexKey,
};

use super::{Ordered, Workspace, switching::ReconnectInput};

pub(super) struct HeldKey {
    input: KeyHold,
    name: String,
    unshifted: u32,
}

impl HeldKey {
    pub(super) fn repeat(&self, key: &RexKey, prefix: &[String], ordered: bool) -> Option<DeferredFocusKey> {
        if ordered {
            self.input.repeat_ordered(key.to_json(), prefix)
        } else {
            self.input.repeat(key.to_json(), prefix);
            None
        }
    }
}

pub(super) type HeldKeys = HashMap<u32, HeldKey>;

impl Workspace {
    fn terminal_key_connection(&self) -> u64 {
        // A resumed client keeps its attachment even before the workspace handles Back.
        let attached = self.attachment_connection;
        self.ctl.as_ref().map_or(attached, |ctl| {
            let current = ctl.connection();
            if !ctl.same_client_on_connection(attached, current) {
                return attached;
            }
            // An earlier choice can still be queued on the old socket. Keep the key
            // there so TerminalInput refuses it instead of sending to the old focus.
            if current != self.control_connection
                && (self.focus_order.pending(self.control_connection) || self.pending_pane_focus().is_some())
            {
                return self.control_connection;
            }
            current
        })
    }

    pub fn send_key(&mut self, key: rex_core::keys::RexKey, cx: &mut Context<Self>) {
        self.send_key_with_prefix(key, &[], None, cx);
    }

    pub(super) fn send_key_with_prefix(
        &mut self,
        key: rex_core::keys::RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        if self.switch_input_waiting() {
            self.hold_switch_input(ReconnectInput::Key(key, prefix.to_vec(), physical));
            self.note_pane_key();
            return;
        }
        let connection = self.terminal_key_connection();
        let focus = self.pending_pane_focus();
        let focus_queued = self.focus_order.pending(self.control_connection);
        if focus.is_some_and(|focus| focus.block.is_none())
            || self.focus_order.pane_input_pending(self.control_connection)
        {
            self.send_key_after_focus_on(connection, key, prefix, physical);
            self.note_pane_key();
            return;
        }
        let pin = focus.is_some() && focus_queued;
        let Some(block) = self.chosen_pane().filter(|b| self.is_terminal_block(b)).map(str::to_owned) else { return };
        self.prepare_terminal_input(&block, cx);
        if let Some(input) = &self.input {
            if let Some(mut physical) = physical {
                let code = physical.code;
                if key.action == "repeat"
                    && let Some(held) = self.held_terminal_keys.get(&code)
                {
                    held.repeat(&key, prefix, false);
                } else {
                    physical.pair_release &=
                        key.action == "press" && prefix.is_empty() && self.reports_key_releases(&block);
                    if let Some(hold) = input.physical_key_on_connection(
                        &self.session_id,
                        (connection, &block),
                        key.to_json(),
                        prefix,
                        physical,
                        pin,
                    ) {
                        self.hold_terminal_key(code, key, hold);
                    }
                }
            } else if pin {
                input.key_to_block_on_connection(connection, &self.session_id, &block, key.to_json(), prefix);
            } else {
                input.focused_key_on_connection(connection, &self.session_id, &block, key.to_json(), prefix);
            }
            self.note_pane_key();
            self.ends.typed(&block, Instant::now());
        }
    }

    pub(super) fn send_key_after_relative_focus(
        &mut self,
        key: rex_core::keys::RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
    ) {
        self.send_key_after_focus_on(self.terminal_key_connection(), key, prefix, physical);
    }

    fn send_key_after_focus_on(
        &mut self,
        connection: u64,
        key: RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
    ) {
        if key.action == "repeat"
            && let Some(held) = physical.and_then(|physical| self.held_terminal_keys.get(&physical.code))
        {
            let deferred = held.repeat(&key, prefix, self.focus_order.pane_input_pending(self.control_connection));
            self.queue_ordered_key(deferred);
            return;
        }
        let Some(input) = &self.input else { return };
        let defer =
            self.ordered_tx.is_some() && connection == self.control_connection && self.focus_order.pending(connection);
        let physical = physical.map(|mut physical| {
            // We don't know which pane will receive the press. Keep the pair if a possible receiver reports releases.
            physical.pair_release &= key.action == "press"
                && prefix.is_empty()
                && self.terms.keys().any(|block| self.reports_key_releases(block));
            physical
        });
        let (deferred, hold) =
            input.key_after_focus(connection, &self.session_id, key.to_json(), prefix, physical, defer);
        self.queue_ordered_key(deferred);
        if let Some((hold, physical)) = hold.zip(physical) {
            self.hold_terminal_key(physical.code, key, hold);
        }
    }

    pub(super) fn queue_ordered_key(&mut self, key: Option<rex_core::input::DeferredFocusKey>) {
        if let Some((key, worker)) = key.zip(self.ordered_tx.as_ref()) {
            let _queued = worker.send(Ordered::KeyAfterFocus {
                key,
                sent: self.focus_order.track(self.control_connection),
                discard: Default::default(),
            });
            #[cfg(feature = "terminal-bench")]
            if _queued.is_ok() {
                crate::terminal_bench::handoff_input("ordered", "key");
            }
        }
    }

    pub(super) fn retain_key_releases(&mut self, connection: Option<u64>) {
        self.held_terminal_keys.retain(|_, held| Some(held.input.connection()) == connection);
    }

    pub(crate) fn forget_held_terminal_key(&mut self) {
        if let Some(code) = down_code() {
            self.held_terminal_keys.remove(&code);
        }
    }

    pub(crate) fn release_terminal_key(&mut self) {
        let Some((code, mods)) = up_info() else { return };
        if !self.held_terminal_keys.contains_key(&code) && self.switches.reconnect_input.is_some() {
            self.hold_switch_input(super::switching::ReconnectInput::Release(code, mods));
            return;
        }
        self.release_terminal_key_code(code, mods);
    }

    pub(super) fn release_terminal_key_code(&mut self, code: u32, mods: Modifiers) {
        let Some(held) = self.held_terminal_keys.remove(&code) else { return };
        let release = RexKey {
            key: held.name,
            unshifted: held.unshifted,
            shift: mods.shift,
            ctrl: mods.control,
            alt: mods.alt,
            sup: mods.platform,
            action: "release",
            ..RexKey::default()
        };
        if self.focus_order.pane_input_pending(self.control_connection) {
            let release = held.input.release_ordered(release.to_json());
            self.queue_ordered_key(release);
        } else {
            held.input.release(release.to_json());
        }
    }

    pub(super) fn reports_key_releases(&self, block: &str) -> bool {
        self.terms.get(block).and_then(|term| term.pane.terminal()).is_some_and(|terminal| {
            terminal.kitty_keyboard_flags().is_ok_and(|flags| flags.contains(KittyKeyFlags::REPORT_EVENTS))
        })
    }

    pub(super) fn hold_terminal_key(&mut self, code: u32, key: RexKey, input: KeyHold) {
        self.held_terminal_keys.insert(code, HeldKey { input, name: key.key, unshifted: key.unshifted });
    }
}

pub(super) fn down_code() -> Option<u32> {
    #[cfg(test)]
    if let Some(code) = TEST_DOWN.get() {
        return Some(code);
    }
    gpui_linux::last_key_code()
}

fn up_info() -> Option<(u32, Modifiers)> {
    #[cfg(test)]
    if let Some(up) = TEST_UP.get() {
        return Some(up);
    }
    gpui_linux::key_up_info()
}

// Headless dispatch has GPUI key events but no XKB metadata from a compositor.
#[cfg(test)]
thread_local! {
    pub(super) static TEST_DOWN: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    pub(super) static TEST_UP: std::cell::Cell<Option<(u32, Modifiers)>> = const { std::cell::Cell::new(None) };
}
