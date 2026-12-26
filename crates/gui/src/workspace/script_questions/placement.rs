//! A question follows the displayed pane until a window takes the editor.

use super::*;
use crate::workspace::presenters::Presenter;

impl Workspace {
    pub(crate) fn question_view(&self) -> Option<rex_core::view::SessionView<'_>> {
        let view = self.snapshot();
        // A peer move or a local drop can put the displayed order ahead of the snapshot.
        if self.was_destroyed()
            || self.announced_after(self.shown_id(), view.revision())
            || !view.windows().filter_map(|w| w.id()).eq(self.shown_tab_order())
        {
            return None;
        }
        Some(view)
    }

    pub(super) fn asking_surface(&self, prompt: &Prompt) -> Option<SurfaceKey> {
        let Some(pane) = &prompt.pane else { return Some(SurfaceKey::Main) };
        if pane.session != self.shown_id() || self.question_view()?.session_id()? != pane.session {
            return None;
        }
        let owners = self.presenters.presented_blocks(&self.presenter_identity(), self.snapshot(), self.main_tab_id());
        match *owners.get(pane.block.as_str())? {
            Presenter::Main => Some(SurfaceKey::Main),
            Presenter::Window(token) => {
                let key = SurfaceKey::Presenter(token);
                self.has_surface(key).then_some(key)
            }
        }
    }

    pub(super) fn asking_pane_unfocused(&self, prompt: &Prompt, key: SurfaceKey) -> bool {
        let Some(pane) = &prompt.pane else { return false };
        match key {
            SurfaceKey::Main => !self.main_surface().window_active || self.should_focus_pane(&pane.block),
            SurfaceKey::Presenter(token) => {
                self.surface_for(key).is_none_or(|surface| !surface.window_active)
                    || self.presenter_input_block(token) != Some(pane.block.as_str())
            }
        }
    }

    pub(in crate::workspace) fn waiting_surface(&self) -> Option<SurfaceKey> {
        let head = self.script_questions.queue.waiting.front()?;
        Some(self.asking_surface(&head.prompt).unwrap_or(SurfaceKey::Main))
    }

    pub(crate) fn highlight_asking_pane(&self, block: &str) -> bool {
        let Some(pane) = self.script_questions.queue.shown.as_ref().and_then(|shown| shown.pane.as_ref()) else {
            return false;
        };
        pane.block == block
            && pane.session == self.shown_id()
            && self
                .question_view()
                .and_then(|view| view.window_of(block))
                .is_some_and(|tab| tab.blocks().nth(1).is_some())
    }

    pub(in crate::workspace) fn question_on(&self, key: SurfaceKey) -> bool {
        self.script_questions.queue.shown.as_ref().is_some_and(|shown| shown.surface == key)
    }

    pub(in crate::workspace) fn retire_question(&mut self, key: SurfaceKey) {
        let Some(shown) = self.script_questions.queue.shown.take_if(|shown| shown.surface == key) else { return };
        if shown.reply != ReplyState::Submitting {
            let payload = prompt::reply(&shown.call.id, &Answer::Cancelled);
            self.send_question_reply(Rc::unwrap_or_clone(shown.call), payload);
        }
    }

    // Only the card is local to a presenter. The queue and permission checks stay on the connection.
    pub(crate) fn with_question_palette<R>(
        &mut self,
        cx: &mut Context<Self>,
        use_card: impl FnOnce(&mut Self, &mut Context<Self>) -> R,
    ) -> R {
        use crate::palette::{Action, PendingAction};
        if self.surface.key == SurfaceKey::Main {
            return use_card(self, cx);
        }
        let main = std::mem::replace(&mut self.palette, self.surface.question_card.take().map(|p| *p));
        let pending = self.pending_action.take();
        let flash = self.palette_flash.take();
        let result = use_card(self, cx);
        if let Some(PendingAction::Run(Action::Answer(answer))) = self.pending_action.take() {
            self.answer_prompt(&answer, cx);
        }
        self.pending_action = pending;
        self.palette_flash = flash;
        self.surface.question_card = std::mem::replace(&mut self.palette, main).map(Box::new);
        result
    }

    pub(crate) fn palette_event(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        handle: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        if self.stage_input_in(window) {
            handle(self, window, cx);
        } else if let Some(shown) = &self.script_questions.queue.shown
            && let key @ SurfaceKey::Presenter(_) = shown.surface
        {
            self.with_surface_in(key, window, |ws, window| {
                ws.with_question_palette(cx, |ws, cx| handle(ws, window, cx));
            });
        }
    }

    pub(super) fn presenter_busy(&self, window: &Window) -> bool {
        !self.surface.focus.is_focused(window)
            || self.surface.find.is_some()
            || self.surface.menu.is_some()
            || self.surface.copy.is_some()
            || self.pane_drag_captures_pointer()
            || window.has_active_prompt()
    }
}
