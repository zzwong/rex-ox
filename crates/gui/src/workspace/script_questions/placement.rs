//! A question follows the displayed pane until a window takes the editor.

use super::*;
use crate::workspace::presenters::Presenter;

impl Workspace {
    pub(super) fn asking_surface(&self, prompt: &Prompt) -> Option<SurfaceKey> {
        let Some(pane) = &prompt.pane else { return Some(SurfaceKey::Main) };
        if pane.session != self.shown_id() || self.was_destroyed() {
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

    pub(in crate::workspace) fn waiting_surface(&self) -> Option<SurfaceKey> {
        let head = self.script_questions.queue.waiting.front()?;
        Some(self.asking_surface(&head.prompt).unwrap_or(SurfaceKey::Main))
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

    pub(in crate::workspace) fn note_presenter_typing(&mut self) {
        if self.current_control_revision().is_some_and(|r| r >= 74) {
            self.surface.last_presenter_key = Some(Instant::now());
        }
    }

    // Only the card is local to a presenter. The queue and permission checks stay on the connection.
    pub(crate) fn with_question_palette<R>(
        &mut self,
        cx: &mut Context<Self>,
        use_card: impl FnOnce(&mut Self, &mut Context<Self>) -> R,
    ) -> R {
        use crate::palette::{Action, PendingAction};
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
            || self.surface.last_presenter_key.is_some_and(|key| key.elapsed() < TYPING_WINDOW)
    }
}
