use gpui_kit::{Context, KeyDownEvent, Window};

use super::{KeyRepeat, Workspace};
use crate::{keys::Physical, term::CopyStep};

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
        let Some(copy) = self.surface.copy.as_mut() else { return false };
        if ev.is_held {
            match self.repeat_for(&k.key, physical) {
                Some(KeyRepeat::CopyBinding { command, repeats }) => {
                    if *repeats {
                        self.command_in(command.clone(), window, cx);
                    }
                }
                Some(KeyRepeat::CopyKey) => self.in_copy_mode(cx, CopyStep::Key(k)),
                Some(KeyRepeat::CopyScoped) => {}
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
                self.in_copy_mode(cx, CopyStep::Key(k));
            }
        }
        true
    }

    pub(crate) fn in_copy_mode(&mut self, cx: &mut Context<Self>, step: CopyStep<'_>) {
        use crate::copymode::Outcome;
        let Some(mut copy) = self.surface.copy.take() else { return };
        let Some(mut t) = self.terminals.present(&copy.block) else { return };
        match t.copy_mode_step(&mut copy, step) {
            Outcome::Stay => self.surface.copy = Some(copy),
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
        self.surface.scroll_rows.remove(&copy.block);
        if let Some(mut t) = self.terminals.present(&copy.block) {
            t.leave_copy_mode(copy);
        }
    }
}
