use unicode_segmentation::UnicodeSegmentation;

use super::*;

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
        for key in keys {
            match key.key.as_str() {
                "escape" => return self.dismiss_palette(window, cx),
                "enter" | "numpad_enter" => {
                    if let Some(crate::palette::Action::Answer(answer)) = card.chosen() {
                        self.answer_prompt(&answer, cx);
                    }
                    return;
                }
                "arrow_down" | "arrow_up" => {
                    card.move_selection(if key.key == "arrow_down" { 1 } else { -1 });
                    continue;
                }
                _ => {}
            }
            card.input.update(cx, |input, cx| {
                let selection = input.selected_range();
                let text = input.value();
                let left = || text[..selection.start].grapheme_indices(true).next_back().map_or(0, |(i, _)| i);
                let right = || selection.end + text[selection.end..].graphemes(true).next().map_or(0, str::len);
                match key.key.as_str() {
                    "key_a" if key.ctrl => input.select_all(window, cx),
                    "backspace" | "delete" => {
                        if selection.is_empty() {
                            let range =
                                if key.key == "backspace" { left()..selection.end } else { selection.start..right() };
                            input.set_selected_range(range, cx);
                        }
                        input.replace("", window, cx);
                    }
                    "home" | "end" | "arrow_left" | "arrow_right" => {
                        let pos = match key.key.as_str() {
                            "home" => 0,
                            "end" => text.len(),
                            "arrow_left" if selection.is_empty() => left(),
                            "arrow_left" => selection.start,
                            _ if selection.is_empty() => right(),
                            _ => selection.end,
                        };
                        input.set_selected_range(pos..pos, cx);
                    }
                    _ if !key.text.is_empty() && !key.ctrl && !key.alt && !key.sup => {
                        input.replace(key.text, window, cx)
                    }
                    _ => {}
                }
            });
            card.refilter(cx);
        }
    }
}
