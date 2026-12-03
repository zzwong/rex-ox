//! The active screen and encoder a recovered mouse release must match.

use ghostty_vt::{
    key::Mods,
    mouse::{self, Format},
    screen::Screen,
    terminal::{Mode, Terminal},
};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MouseMode {
    dec: DecMouseMode,
    format: Format,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DecMouseMode {
    screen: Screen,
    flags: u8,
}

impl MouseMode {
    pub const DEC_MODES: [Mode; 8] = [
        Mode::X10_MOUSE,
        Mode::NORMAL_MOUSE,
        Mode::BUTTON_MOUSE,
        Mode::ANY_MOUSE,
        Mode::UTF8_MOUSE,
        Mode::SGR_MOUSE,
        Mode::URXVT_MOUSE,
        Mode::SGR_PIXELS_MOUSE,
    ];

    pub fn of_terminal(term: &Terminal) -> Option<Self> {
        if !term.is_mouse_tracking().ok()? {
            return None;
        }
        let dec = DecMouseMode::read(term.active_screen().ok()?, |mode| term.mode(mode).ok())?;
        Some(Self { dec, format: effective_format(term)? })
    }

    /// A live gesture can keep using the same screen and wire format when the
    /// program changes which motion events it wants to receive.
    pub fn same_encoding(self, other: Self) -> bool {
        self.dec.screen == other.dec.screen && self.format == other.format
    }

    pub fn of_response(reply: &Value) -> Option<Self> {
        let screen = match reply["screen"].as_str()? {
            "primary" => Screen::Primary,
            "alternate" => Screen::Alternate,
            _ => return None,
        };
        let modes = reply["modes"].as_array()?;
        let dec = DecMouseMode::read(screen, |mode| {
            modes.iter().find(|row| row["number"].as_u64() == Some(u64::from(mode.value())) && row["ansi"] != true)?["set"].as_bool()
        })?;
        // Rex returns DEC flags, not the order in which formats were selected.
        // Do not guess when several tracking modes or formats are set.
        if (dec.flags & 0x0f).count_ones() != 1 {
            return None;
        }
        let format = match dec.flags >> 4 {
            0 => Format::X10,
            1 => Format::Utf8,
            2 => Format::Sgr,
            4 => Format::Urxvt,
            8 => Format::SgrPixels,
            _ => return None,
        };
        Some(Self { dec, format })
    }
}

// Probe a synthetic press outside the shared ASCII range of X10 and UTF-8.
// A separate encoder leaves the pane's motion deduplication untouched.
fn effective_format(term: &Terminal) -> Option<Format> {
    let mut encoder = mouse::Encoder::new().ok()?;
    encoder.set_options_from_terminal(term).set_tracking_mode(mouse::TrackingMode::Normal).set_size(
        mouse::EncoderSize {
            screen_width: 1280,
            screen_height: 10,
            cell_width: 10,
            cell_height: 10,
            padding_top: 0,
            padding_bottom: 0,
            padding_left: 0,
            padding_right: 0,
        },
    );
    let mut event = mouse::Event::new().ok()?;
    event
        .set_action(mouse::Action::Press)
        .set_button(Some(mouse::Button::Left))
        .set_mods(Mods::empty())
        .set_position(mouse::Position { x: 1005.0, y: 5.0 });
    let mut actual = [0; 32];
    let len = encoder.encode(&event, &mut actual).ok()?;
    if len == 0 {
        return None;
    }
    [Format::X10, Format::Utf8, Format::Sgr, Format::Urxvt, Format::SgrPixels].into_iter().find(|&format| {
        let mut expected = [0; 32];
        encoder
            .set_format(format)
            .encode(&event, &mut expected)
            .is_ok_and(|n| n == len && expected[..n] == actual[..len])
    })
}

impl DecMouseMode {
    fn read(screen: Screen, mut is_set: impl FnMut(Mode) -> Option<bool>) -> Option<Self> {
        let mut flags = 0;
        for (bit, mode) in MouseMode::DEC_MODES.into_iter().enumerate() {
            if is_set(mode)? {
                flags |= 1 << bit;
            }
        }
        Some(Self { screen, flags })
    }
}
