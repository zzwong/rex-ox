//! Physical keys by their Linux key codes, named as Rex names them.
//!
//! X11 and Wayland report an xkb keycode, which is the kernel's evdev code
//! (`linux/input-event-codes.h`) plus 8. Rex names a physical key after its
//! W3C `KeyboardEvent.code` in snake_case, such as `key_a` for `KeyA`.

use std::{collections::HashMap, sync::LazyLock};

const XKB_OFFSET: u32 = 8;
const MAX_EVDEV_CODE: u32 = 0x2ff; // KEY_MAX

/// The Rex name of the physical key with this xkb keycode, as the `key`
/// field of `client.key` takes it, or `None` for a key Rex has no name for.
pub fn code_name(xkb_keycode: u32) -> Option<&'static str> {
    Some(match xkb_keycode.checked_sub(XKB_OFFSET)? {
        1 => "escape",                 // KEY_ESC
        2 => "digit_1",                // KEY_1
        3 => "digit_2",                // KEY_2
        4 => "digit_3",                // KEY_3
        5 => "digit_4",                // KEY_4
        6 => "digit_5",                // KEY_5
        7 => "digit_6",                // KEY_6
        8 => "digit_7",                // KEY_7
        9 => "digit_8",                // KEY_8
        10 => "digit_9",               // KEY_9
        11 => "digit_0",               // KEY_0
        12 => "minus",                 // KEY_MINUS
        13 => "equal",                 // KEY_EQUAL
        14 => "backspace",             // KEY_BACKSPACE
        15 => "tab",                   // KEY_TAB
        16 => "key_q",                 // KEY_Q
        17 => "key_w",                 // KEY_W
        18 => "key_e",                 // KEY_E
        19 => "key_r",                 // KEY_R
        20 => "key_t",                 // KEY_T
        21 => "key_y",                 // KEY_Y
        22 => "key_u",                 // KEY_U
        23 => "key_i",                 // KEY_I
        24 => "key_o",                 // KEY_O
        25 => "key_p",                 // KEY_P
        26 => "bracket_left",          // KEY_LEFTBRACE
        27 => "bracket_right",         // KEY_RIGHTBRACE
        28 => "enter",                 // KEY_ENTER
        29 => "control_left",          // KEY_LEFTCTRL
        30 => "key_a",                 // KEY_A
        31 => "key_s",                 // KEY_S
        32 => "key_d",                 // KEY_D
        33 => "key_f",                 // KEY_F
        34 => "key_g",                 // KEY_G
        35 => "key_h",                 // KEY_H
        36 => "key_j",                 // KEY_J
        37 => "key_k",                 // KEY_K
        38 => "key_l",                 // KEY_L
        39 => "semicolon",             // KEY_SEMICOLON
        40 => "quote",                 // KEY_APOSTROPHE
        41 => "backquote",             // KEY_GRAVE
        42 => "shift_left",            // KEY_LEFTSHIFT
        43 => "backslash",             // KEY_BACKSLASH
        44 => "key_z",                 // KEY_Z
        45 => "key_x",                 // KEY_X
        46 => "key_c",                 // KEY_C
        47 => "key_v",                 // KEY_V
        48 => "key_b",                 // KEY_B
        49 => "key_n",                 // KEY_N
        50 => "key_m",                 // KEY_M
        51 => "comma",                 // KEY_COMMA
        52 => "period",                // KEY_DOT
        53 => "slash",                 // KEY_SLASH
        54 => "shift_right",           // KEY_RIGHTSHIFT
        55 => "numpad_multiply",       // KEY_KPASTERISK
        56 => "alt_left",              // KEY_LEFTALT
        57 => "space",                 // KEY_SPACE
        58 => "caps_lock",             // KEY_CAPSLOCK
        59 => "f1",                    // KEY_F1
        60 => "f2",                    // KEY_F2
        61 => "f3",                    // KEY_F3
        62 => "f4",                    // KEY_F4
        63 => "f5",                    // KEY_F5
        64 => "f6",                    // KEY_F6
        65 => "f7",                    // KEY_F7
        66 => "f8",                    // KEY_F8
        67 => "f9",                    // KEY_F9
        68 => "f10",                   // KEY_F10
        69 => "num_lock",              // KEY_NUMLOCK
        70 => "scroll_lock",           // KEY_SCROLLLOCK
        71 => "numpad_7",              // KEY_KP7
        72 => "numpad_8",              // KEY_KP8
        73 => "numpad_9",              // KEY_KP9
        74 => "numpad_subtract",       // KEY_KPMINUS
        75 => "numpad_4",              // KEY_KP4
        76 => "numpad_5",              // KEY_KP5
        77 => "numpad_6",              // KEY_KP6
        78 => "numpad_add",            // KEY_KPPLUS
        79 => "numpad_1",              // KEY_KP1
        80 => "numpad_2",              // KEY_KP2
        81 => "numpad_3",              // KEY_KP3
        82 => "numpad_0",              // KEY_KP0
        83 => "numpad_decimal",        // KEY_KPDOT
        86 => "intl_backslash",        // KEY_102ND
        87 => "f11",                   // KEY_F11
        88 => "f12",                   // KEY_F12
        89 => "intl_ro",               // KEY_RO
        92 => "convert",               // KEY_HENKAN
        93 => "kana_mode",             // KEY_KATAKANAHIRAGANA
        94 => "non_convert",           // KEY_MUHENKAN
        95 | 121 => "numpad_comma",    // KEY_KPJPCOMMA, KEY_KPCOMMA
        96 => "numpad_enter",          // KEY_KPENTER
        97 => "control_right",         // KEY_RIGHTCTRL
        98 => "numpad_divide",         // KEY_KPSLASH
        99 => "print_screen",          // KEY_SYSRQ
        100 => "alt_right",            // KEY_RIGHTALT
        102 => "home",                 // KEY_HOME
        103 => "arrow_up",             // KEY_UP
        104 => "page_up",              // KEY_PAGEUP
        105 => "arrow_left",           // KEY_LEFT
        106 => "arrow_right",          // KEY_RIGHT
        107 => "end",                  // KEY_END
        108 => "arrow_down",           // KEY_DOWN
        109 => "page_down",            // KEY_PAGEDOWN
        110 => "insert",               // KEY_INSERT
        111 => "delete",               // KEY_DELETE
        113 => "audio_volume_mute",    // KEY_MUTE
        114 => "audio_volume_down",    // KEY_VOLUMEDOWN
        115 => "audio_volume_up",      // KEY_VOLUMEUP
        116 => "power",                // KEY_POWER
        117 => "numpad_equal",         // KEY_KPEQUAL
        119 => "pause",                // KEY_PAUSE
        124 => "intl_yen",             // KEY_YEN
        125 => "meta_left",            // KEY_LEFTMETA
        126 => "meta_right",           // KEY_RIGHTMETA
        127 => "context_menu",         // KEY_COMPOSE
        128 => "browser_stop",         // KEY_STOP
        133 => "copy",                 // KEY_COPY
        135 => "paste",                // KEY_PASTE
        137 => "cut",                  // KEY_CUT
        138 => "help",                 // KEY_HELP
        142 => "sleep",                // KEY_SLEEP
        143 => "wake_up",              // KEY_WAKEUP
        157 => "launch_app_1",         // KEY_COMPUTER, as Chromium maps it
        140 => "launch_app_2",         // KEY_CALC, as Chromium maps it
        155 => "launch_mail",          // KEY_MAIL
        156 => "browser_favorites",    // KEY_BOOKMARKS
        158 => "browser_back",         // KEY_BACK
        159 => "browser_forward",      // KEY_FORWARD
        161 => "eject",                // KEY_EJECTCD
        163 => "media_track_next",     // KEY_NEXTSONG
        164 => "media_play_pause",     // KEY_PLAYPAUSE
        165 => "media_track_previous", // KEY_PREVIOUSSONG
        166 => "media_stop",           // KEY_STOPCD
        172 => "browser_home",         // KEY_HOMEPAGE
        173 => "browser_refresh",      // KEY_REFRESH
        179 => "numpad_paren_left",    // KEY_KPLEFTPAREN
        180 => "numpad_paren_right",   // KEY_KPRIGHTPAREN
        183 => "f13",                  // KEY_F13
        184 => "f14",                  // KEY_F14
        185 => "f15",                  // KEY_F15
        186 => "f16",                  // KEY_F16
        187 => "f17",                  // KEY_F17
        188 => "f18",                  // KEY_F18
        189 => "f19",                  // KEY_F19
        190 => "f20",                  // KEY_F20
        191 => "f21",                  // KEY_F21
        192 => "f22",                  // KEY_F22
        193 => "f23",                  // KEY_F23
        194 => "f24",                  // KEY_F24
        217 => "browser_search",       // KEY_SEARCH
        _ => return None,
    })
}

/// The PascalCase name used inside brackets in a Rex shortcut.
pub fn shortcut_code(name: &str) -> String {
    name.split('_')
        .flat_map(|part| {
            let mut chars = part.chars();
            chars.next().map(|c| c.to_ascii_uppercase()).into_iter().chain(chars)
        })
        .collect()
}

/// Accept only names for keys the Linux keycode table can report.
pub fn parse_shortcut_code(code: &str) -> Option<&'static str> {
    static BY_CODE: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
        (XKB_OFFSET..=MAX_EVDEV_CODE + XKB_OFFSET)
            .filter_map(code_name)
            .map(|name| (shortcut_code(name), name))
            .collect()
    });
    BY_CODE.get(code).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xkb keycodes are evdev codes plus 8.
    fn evdev(code: u32) -> Option<&'static str> {
        code_name(code + 8)
    }

    #[test]
    fn letters_digits_and_punctuation() {
        assert_eq!(evdev(30), Some("key_a")); // KEY_A
        assert_eq!(evdev(44), Some("key_z")); // KEY_Z
        assert_eq!(evdev(16), Some("key_q")); // KEY_Q
        assert_eq!(evdev(2), Some("digit_1")); // KEY_1
        assert_eq!(evdev(11), Some("digit_0")); // KEY_0
        assert_eq!(evdev(12), Some("minus"));
        assert_eq!(evdev(13), Some("equal"));
        assert_eq!(evdev(26), Some("bracket_left"));
        assert_eq!(evdev(27), Some("bracket_right"));
        assert_eq!(evdev(43), Some("backslash"));
        assert_eq!(evdev(39), Some("semicolon"));
        assert_eq!(evdev(40), Some("quote"));
        assert_eq!(evdev(41), Some("backquote"));
        assert_eq!(evdev(51), Some("comma"));
        assert_eq!(evdev(52), Some("period"));
        assert_eq!(evdev(53), Some("slash"));
        assert_eq!(evdev(57), Some("space"));
    }

    #[test]
    fn international_keys() {
        assert_eq!(evdev(86), Some("intl_backslash")); // KEY_102ND
        assert_eq!(evdev(89), Some("intl_ro")); // KEY_RO
        assert_eq!(evdev(124), Some("intl_yen")); // KEY_YEN
    }

    #[test]
    fn editing_and_modifier_keys() {
        assert_eq!(evdev(1), Some("escape"));
        assert_eq!(evdev(14), Some("backspace"));
        assert_eq!(evdev(15), Some("tab"));
        assert_eq!(evdev(28), Some("enter"));
        assert_eq!(evdev(42), Some("shift_left"));
        assert_eq!(evdev(54), Some("shift_right"));
        assert_eq!(evdev(29), Some("control_left"));
        assert_eq!(evdev(97), Some("control_right"));
        assert_eq!(evdev(56), Some("alt_left"));
        assert_eq!(evdev(100), Some("alt_right"));
        assert_eq!(evdev(125), Some("meta_left"));
        assert_eq!(evdev(126), Some("meta_right"));
        assert_eq!(evdev(58), Some("caps_lock"));
        assert_eq!(evdev(103), Some("arrow_up"));
        assert_eq!(evdev(108), Some("arrow_down"));
        assert_eq!(evdev(105), Some("arrow_left"));
        assert_eq!(evdev(106), Some("arrow_right"));
        assert_eq!(evdev(102), Some("home"));
        assert_eq!(evdev(107), Some("end"));
        assert_eq!(evdev(104), Some("page_up"));
        assert_eq!(evdev(109), Some("page_down"));
        assert_eq!(evdev(110), Some("insert"));
        assert_eq!(evdev(111), Some("delete"));
    }

    #[test]
    fn function_and_numpad_keys() {
        assert_eq!(evdev(59), Some("f1"));
        assert_eq!(evdev(88), Some("f12"));
        assert_eq!(evdev(183), Some("f13"));
        assert_eq!(evdev(194), Some("f24"));
        assert_eq!(evdev(71), Some("numpad_7"));
        assert_eq!(evdev(82), Some("numpad_0"));
        assert_eq!(evdev(96), Some("numpad_enter"));
        assert_eq!(evdev(78), Some("numpad_add"));
        assert_eq!(evdev(74), Some("numpad_subtract"));
        assert_eq!(evdev(55), Some("numpad_multiply"));
        assert_eq!(evdev(98), Some("numpad_divide"));
        assert_eq!(evdev(83), Some("numpad_decimal"));
        assert_eq!(evdev(117), Some("numpad_equal"));
        assert_eq!(evdev(69), Some("num_lock"));
    }

    #[test]
    fn every_reported_code_can_be_named_in_a_shortcut() {
        for name in (XKB_OFFSET..=MAX_EVDEV_CODE + XKB_OFFSET).filter_map(code_name) {
            assert_eq!(parse_shortcut_code(&shortcut_code(name)), Some(name));
        }
    }

    #[test]
    fn unknown_codes_have_no_name() {
        assert_eq!(code_name(0), None);
        assert_eq!(code_name(7), None);
        assert_eq!(evdev(0), None); // KEY_RESERVED
        assert_eq!(evdev(0x2ff), None);
    }
}
