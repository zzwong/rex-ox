use gpui_kit::{Context, KeyDownEvent, Window};
use rex_core::pane::Pane;

use super::{KeyRepeat, Workspace};
use crate::keys::Physical;

impl Workspace {
    pub(super) fn copy_mode_key(
        &mut self,
        ev: &KeyDownEvent,
        physical: Option<Physical>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::copy_keys::{self, Route};
        let k = &ev.keystroke;
        let Some(copy) = self.copy.as_mut() else { return false };
        if ev.is_held {
            match self.repeat_for(&k.key, physical) {
                Some(KeyRepeat::CopyBinding { command, repeats }) => {
                    if *repeats {
                        self.command_in(command.clone(), window, cx);
                    }
                }
                Some(KeyRepeat::CopyKey) => self.in_copy_mode(cx, |copy, pane| {
                    copy.key_typed(&copy_keys::key_name(k), k.modifiers.control, k.key_char.as_deref(), pane)
                }),
                _ => return false,
            }
            return true;
        }
        match copy_keys::route(
            copy,
            k,
            physical,
            self.leader.is_some(),
            &self.key_state,
            self.server_keymap.as_ref(),
            &self.actions,
            &self.keys,
        ) {
            Route::Outside => {
                if copy.clear_count() {
                    cx.notify();
                }
                return false;
            }
            Route::Binding(cmd, mode, repeats) => {
                self.remember_key(k, physical, KeyRepeat::CopyBinding { command: cmd.clone(), repeats });
                self.command_in(cmd, window, cx);
                self.key_state.finish_binding(mode);
            }
            Route::Default(crate::copymode::Act::Search { back }) => {
                self.remember_key(k, physical, KeyRepeat::CopyKey);
                self.open_copy_find(back, window, cx);
            }
            Route::Character | Route::Default(_) => {
                self.remember_key(k, physical, KeyRepeat::CopyKey);
                self.in_copy_mode(cx, |copy, pane| {
                    copy.key_typed(&copy_keys::key_name(k), k.modifiers.control, k.key_char.as_deref(), pane)
                });
            }
        }
        true
    }

    /// Runs `f` on copy mode and its pane, then copies or leaves as it says.
    pub(crate) fn in_copy_mode(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut crate::copymode::CopyMode, &mut Pane) -> crate::copymode::Outcome,
    ) {
        use crate::copymode::Outcome;
        let Some(mut copy) = self.copy.take() else { return };
        let Some(t) = self.terms.get_mut(&copy.block) else { return };
        match f(&mut copy, &mut t.pane) {
            Outcome::Stay => self.copy = Some(copy),
            Outcome::Copy(text) => {
                t.refresh();
                self.copied(&copy.block, text, None, cx);
                self.leave_copy_mode(copy, cx);
            }
            Outcome::Leave => self.leave_copy_mode(copy, cx),
        }
        cx.notify();
    }

    pub fn leave_copy_mode(&mut self, copy: crate::copymode::CopyMode, cx: &mut Context<Self>) {
        self.cancel_copy_find(&copy.block, cx);
        self.scroll_rows.remove(&copy.block);
        if let Some(t) = self.terms.get_mut(&copy.block) {
            t.clear_fraction();
            copy.restore(&mut t.pane);
        }
    }
}
