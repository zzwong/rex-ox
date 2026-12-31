// Captured Mac values in schema order, alongside the shipped Linux names.
pub(super) const COPY_MOTIONS: [(&str, &str, crate::copymode::Motion); 27] = {
    use crate::copymode::Motion::*;
    [
        ("left", "left", Left),
        ("right", "right", Right),
        ("up", "up", Up),
        ("down", "down", Down),
        ("word_forward", "next_word", WordForward),
        ("word_backward", "previous_word", WordBackward),
        ("word_end", "next_word_end", WordEnd),
        ("big_word_forward", "next_big_word", BigWordForward),
        ("big_word_backward", "previous_big_word", BigWordBackward),
        ("big_word_end", "next_big_word_end", BigWordEnd),
        ("line_start", "start_of_line", LineStart),
        ("line_first_non_blank", "first_non_blank", FirstNonBlank),
        ("line_end", "end_of_line", LineEnd),
        ("screen_top", "top_of_screen", ScreenTop),
        ("screen_middle", "middle_of_screen", ScreenMiddle),
        ("screen_bottom", "bottom_of_screen", ScreenBottom),
        ("half_page_up", "half_page_up", HalfPageUp),
        ("half_page_down", "half_page_down", HalfPageDown),
        ("page_up", "page_up", PageUp),
        ("page_down", "page_down", PageDown),
        ("scroll_up", "scroll_up", ScrollUp),
        ("scroll_down", "scroll_down", ScrollDown),
        ("history_top", "top", Top),
        ("history_bottom", "bottom", Bottom),
        ("paragraph_backward", "previous_paragraph", ParagraphBackward),
        ("paragraph_forward", "next_paragraph", ParagraphForward),
        ("matching_bracket", "matching_bracket", MatchingBracket),
    ]
};
