//! The capsule at a pane's top right that says how its program ended, or
//! why its terminal stopped showing.

use gpui_kit::*;

use super::geometry::INSET;
use crate::{
    header::ui_run,
    icons::{self, IconName},
    theme::{Theme, alpha, color},
};

const TEXT: f32 = 12.0;
const HEIGHT: f32 = 22.0;
const ICON: f32 = 14.0;
const PAD_START: f32 = 6.0;
const GAP: f32 = 5.0;
const PAD_END: f32 = 10.0;

/// The icon at the start of a note, which carries its tone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Exited,
    Failed,
    Alert,
}

impl Mark {
    pub(crate) fn icon(self) -> IconName {
        match self {
            Self::Exited => IconName::CircleCheck,
            Self::Failed => IconName::CircleX,
            Self::Alert => IconName::CircleAlert,
        }
    }

    /// Only a failure takes the danger tone, and only in its icon, so the
    /// capsule stays neutral in every theme.
    pub(crate) fn ink(self, theme: &Theme) -> u32 {
        match self {
            Self::Exited => theme.muted,
            Self::Failed | Self::Alert => theme.legible(theme.danger, [theme.raised]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Note {
    pub(crate) text: String,
    pub(crate) mark: Mark,
}

/// What a pane says when its program ended with `code`. Rex reports a
/// signal as code -1 with an error such as "signal: terminated", and a
/// record without a code also reads as -1, so only the error tells a signal
/// apart from a program that returned -1. Any other code is the program's
/// own, whatever error was kept.
pub(crate) fn exit_note(code: i64, error: Option<&str>) -> Note {
    if code == -1 && error.is_some_and(|e| e.starts_with("signal: ")) {
        Note { text: "Terminated".into(), mark: Mark::Failed }
    } else if code == 0 {
        Note { text: "Exited".into(), mark: Mark::Exited }
    } else {
        Note { text: format!("Exited {code}"), mark: Mark::Failed }
    }
}

/// Why the pane's terminal stopped, in its own words.
pub(crate) fn error_note(why: &str) -> Note {
    Note { text: why.to_owned(), mark: Mark::Alert }
}

/// How far below the pane's top the note sits, given the space reserved
/// above the grid and where a bar painted over the text ends (0 for none).
pub(crate) fn note_top(top_inset: f32, bar_bottom: f32) -> f32 {
    top_inset.max(bar_bottom) + INSET
}

fn shape(note: &Note, ink: Hsla, window: &Window) -> ShapedLine {
    let run = ui_run(&note.text, ink, FontWeight::MEDIUM);
    window.text_system().shape_line(note.text.clone().into(), px(TEXT), &[run], None)
}

/// Where `note` goes in `pane`, `top` below its top edge and against its
/// right edge.
pub(crate) fn note_bounds(note: &Note, pane: Bounds<Pixels>, top: f32, window: &Window) -> Bounds<Pixels> {
    let width = shape(note, color(0), window).width + px(PAD_START + ICON + GAP + PAD_END);
    Bounds { origin: point(pane.right() - px(INSET) - width, pane.origin.y + px(top)), size: size(width, px(HEIGHT)) }
}

pub(crate) fn paint_note(note: &Note, b: Bounds<Pixels>, theme: &Theme, window: &mut Window, cx: &mut App) {
    window.paint_quad(quad(
        b,
        px(HEIGHT / 2.0),
        color(theme.raised),
        px(1.0),
        alpha(theme.faint, 0.4),
        BorderStyle::Solid,
    ));
    let slot = Bounds { origin: point(b.origin.x + px(PAD_START), b.origin.y), size: size(px(ICON), b.size.height) };
    icons::paint(note.mark.icon(), slot, ICON, color(note.mark.ink(theme)), window, cx);
    let line = shape(note, color(theme.text), window);
    let at = point(slot.right() + px(GAP), b.origin.y);
    let _ = line.paint(at, b.size.height, TextAlign::Left, None, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::HEADER;

    #[::core::prelude::v1::test]
    fn a_clean_exit_reads_exited_with_a_neutral_check() {
        let note = exit_note(0, None);
        assert_eq!(note.text, "Exited");
        assert_eq!(note.mark.icon(), IconName::CircleCheck);
        for theme in [Theme::kiln(), Theme::paper()] {
            assert_eq!(note.mark.ink(&theme), theme.muted);
        }
    }

    #[::core::prelude::v1::test]
    fn a_failed_exit_reads_its_code_with_a_danger_x() {
        for (code, error, text) in
            [(3, Some("exit status 3"), "Exited 3"), (1, None, "Exited 1"), (255, None, "Exited 255")]
        {
            let note = exit_note(code, error);
            assert_eq!(note.text, text);
            assert_eq!(note.mark, Mark::Failed);
            assert_eq!(note.mark.icon(), IconName::CircleX);
            for theme in [Theme::kiln(), Theme::paper()] {
                assert_eq!(note.mark.ink(&theme), theme.legible(theme.danger, [theme.raised]));
            }
        }
    }

    #[::core::prelude::v1::test]
    fn a_signal_reads_terminated_without_a_number() {
        for error in ["signal: terminated", "signal: killed", "signal: hangup"] {
            let note = exit_note(-1, Some(error));
            assert_eq!(note, Note { text: "Terminated".into(), mark: Mark::Failed }, "{error}");
            assert_eq!(note.mark.icon(), IconName::CircleX);
        }
    }

    #[::core::prelude::v1::test]
    fn a_signal_error_counts_only_with_the_minus_one_code() {
        // An error kept from an earlier program can't relabel a later exit.
        for (code, text) in [(0, "Exited"), (3, "Exited 3")] {
            assert_eq!(exit_note(code, Some("signal: terminated")).text, text);
        }
    }

    #[::core::prelude::v1::test]
    fn only_a_signal_error_makes_minus_one_a_signal() {
        // A program can return -1 itself, and a record without a code
        // arrives as -1 too; neither says a signal ended it.
        for error in [None, Some("exit status 255"), Some("")] {
            assert_eq!(exit_note(-1, error), Note { text: "Exited -1".into(), mark: Mark::Failed }, "{error:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn a_record_without_a_code_is_a_signal_only_with_its_error() {
        let t =
            ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 10, rows: 2, max_scrollback: 0 }).unwrap();
        let mut pane = rex_core::pane::Pane::new(7).unwrap();
        pane.feed(&ghostty_vt::snapshot::encode(&t).unwrap());
        pane.feed(b"\x1b_rex1;7;{\"type\":\"child_exited\"}\x1b\\");
        let code = pane.exit_code.expect("the record says the program exited");
        assert_eq!(exit_note(code, None).text, "Exited -1");
        assert_eq!(exit_note(code, Some("signal: terminated")).text, "Terminated");
    }

    #[::core::prelude::v1::test]
    fn a_terminal_error_keeps_its_own_text_in_the_same_capsule() {
        let note = error_note("live stream ended");
        assert_eq!(note.text, "live stream ended");
        assert_eq!(note.mark.icon(), IconName::CircleAlert);
    }

    #[::core::prelude::v1::test]
    fn the_note_sits_below_whatever_bar_is_painted() {
        assert_eq!(note_top(0.0, 0.0), INSET, "with no bar it sits at the pane's corner");
        assert_eq!(note_top(HEADER, HEADER), HEADER + INSET, "a reserved header keeps it below the bar");
        for bottom in [0.5, 14.0, 17.5, 21.0, HEADER] {
            assert_eq!(note_top(0.0, bottom), bottom + INSET, "a bar ending at {bottom}");
        }
        assert_eq!(note_top(HEADER, 17.5), HEADER + INSET);
    }

    #[::core::prelude::v1::test]
    fn a_failure_icon_reads_on_the_note() {
        use crate::marks::test_tones::{ToneProbe, faint_tones};
        for theme in [false, true].map(faint_tones) {
            let seen = ToneProbe::new().swatches(theme.bg, move |_, _| {
                let theme = theme.clone();
                let note = exit_note(1, None);
                let painted = canvas(
                    |_, _, _| {},
                    move |b, (), window, cx| {
                        let b = Bounds { origin: b.origin, size: size(b.size.width, px(HEIGHT)) };
                        paint_note(&note, b, &theme, window, cx);
                    },
                );
                vec![painted.w(px(120.0)).h(px(HEIGHT)).into_any_element()]
            });
            assert_eq!(seen, 1);
        }
    }
}
