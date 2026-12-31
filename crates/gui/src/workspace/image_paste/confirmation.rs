use gpui_kit::{prelude::*, *};
use rex_core::{input::PasteReservation, paste};

use super::{PasteTarget, Workspace};
use crate::{
    settings_window::kit::{self, ButtonStyle},
    theme::{Theme, color},
};

const DETAIL: &str = "Bracketed paste is off. A line break can run a command.";
const PASTE: usize = 1;

impl Workspace {
    pub(super) fn finish_pane_paste(
        &mut self,
        target: PasteTarget,
        reservation: PasteReservation,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let reservation = if self.settings.confirm_multiline_paste && reservation.recheck_brackets(&text) {
            let Some(term) = self.terminals.get(&target.block) else { return };
            let Some(slot) = reservation.with_current_mode(&term.pane) else { return };
            slot
        } else {
            reservation
        };
        let warning =
            self.settings.confirm_multiline_paste.then(|| paste::warning(&text, reservation.bracketed())).flatten();
        let Some(warning) = warning else {
            self.send_pane_paste(&target, reservation, &text, cx);
            return;
        };

        // Clipboard reads can finish outside the originating window's update.
        let key = self.surface.key;
        let owner = self.surface.window_handle;
        cx.spawn(async move |this, cx| {
            let Ok(Some(answer)) = owner.update(cx, |_, window, cx| {
                key.update(&this, cx, |ws, cx| {
                    if !target.is_current(ws) || ws.quick_dialog_open(window) {
                        return None;
                    }
                    let title = warning.question();
                    let prompt = cx.new(|cx| PastePrompt {
                        title: title.clone().into(),
                        focus: cx.focus_handle(),
                        theme: ws.theme.clone(),
                    });
                    cx.set_prompt_builder(move |_, _, _, _, handle, window, cx| {
                        handle.with_view(prompt.clone(), window, cx)
                    });
                    let answer = window.prompt(PromptLevel::Warning, &title, Some(DETAIL), &["Cancel", "Paste"], cx);
                    cx.reset_prompt_builder();
                    Some(answer)
                })
                .flatten()
            }) else {
                return;
            };
            if answer.await == Ok(PASTE) {
                key.update(&this, cx, |ws, cx| {
                    if ws.term_error(&target.block).is_none()
                        && let Some(term) = ws.terminals.get(&target.block)
                        && let Some(slot) = reservation.with_current_mode(&term.pane)
                    {
                        ws.send_pane_paste(&target, slot, &text, cx);
                    }
                });
            }
        })
        .detach();
    }
}

struct PastePrompt {
    title: SharedString,
    focus: FocusHandle,
    theme: Theme,
}

impl EventEmitter<PromptResponse> for PastePrompt {}

impl Focusable for PastePrompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PastePrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str, label, style, answer| {
            kit::dialog_button(
                id,
                label,
                style,
                true,
                &self.theme,
                cx.listener(move |_, _, _, cx| cx.emit(PromptResponse(answer))),
            )
            .map_element(|d| d.debug_selector(move || id.to_owned()))
        };
        div().size_full().occlude().bg(opaque_grey(0.0, 0.6)).flex().items_center().justify_center().px(px(16.0)).child(
            div()
                .id("paste-dialog")
                .role(Role::Dialog)
                .aria_label(self.title.clone())
                .aria_description(DETAIL)
                .track_focus(&self.focus)
                .capture_key_down(cx.listener(|prompt, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        cx.emit(PromptResponse(0));
                        cx.stop_propagation();
                    } else {
                        crate::a11y::dialog_tab(ev, &prompt.focus, window, cx);
                    }
                }))
                .w_full()
                .max_w(px(440.0))
                .rounded_lg()
                .bg(color(self.theme.bg))
                .text_color(color(self.theme.text))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
                .child(div().text_sm().child(DETAIL))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(button("cancel-paste", "Cancel", ButtonStyle::Neutral, 0))
                        .child(button("confirm-paste", "Paste", ButtonStyle::Primary, PASTE)),
                ),
        )
    }
}
