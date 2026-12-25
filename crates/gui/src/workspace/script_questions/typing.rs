use super::*;
use unicode_segmentation::UnicodeSegmentation;

impl Workspace {
    pub(super) fn open_question_card(
        &mut self,
        prompt: Prompt,
        early: Option<Vec<RexKey>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_script_question(prompt, self.question_host_name(), window, cx);
        let Some(keys) = early else { return };
        let Some(card) = self.palette.as_mut() else { return };
        card.from_pane_shortcut = true;
        let mut text = card.query(cx);
        let mut selected = false;
        for key in keys {
            match key.key.as_str() {
                "escape" => return self.dismiss_palette(window, cx),
                "enter" | "numpad_enter" => {
                    if let Some(crate::palette::Action::Answer(answer)) = card.chosen() {
                        self.answer_prompt(&answer, cx);
                    }
                    return;
                }
                "key_a" if key.ctrl => selected = true,
                "backspace" => {
                    let end = if selected { 0 } else { text.grapheme_indices(true).next_back().map_or(0, |(i, _)| i) };
                    text.truncate(end);
                    selected = false;
                }
                "arrow_down" | "arrow_up" => {
                    card.move_selection(if key.key == "arrow_down" { 1 } else { -1 });
                    continue;
                }
                _ if !key.text.is_empty() && !key.ctrl && !key.alt && !key.sup => {
                    if selected {
                        text.clear();
                    }
                    text.push_str(&key.text);
                    selected = false;
                }
                _ => continue,
            }
            card.input.update(cx, |input, cx| {
                if selected {
                    input.select_all(window, cx);
                } else {
                    input.set_value(text.clone(), window, cx);
                }
            });
            card.refilter(cx);
        }
    }
}
