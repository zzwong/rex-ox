// Modified by the rex-ox project; see patches/README.md.

use std::{cell::RefCell, rc::Rc};

use gpui::{Keystroke, WindowId};

#[cfg(any(feature = "wayland", feature = "x11"))]
use xkbcommon::xkb::{self, Keysym, compose};

/// The XKB inputs a fresh key-down would supply while Ctrl+Shift is held.
#[derive(Clone, PartialEq, Eq)]
pub struct PreviewKey {
    pub keystroke: Keystroke,
    pub code: u32,
    pub unshifted: u32,
    pub unshifted_key: String,
}

type Preview = (WindowId, Rc<[PreviewKey]>);
thread_local! {
    static PREVIEW: RefCell<Option<Preview>> = const { RefCell::new(None) };
}

/// The focused window's preview, absent without a supported layout or while
/// any modifier other than Ctrl+Shift (including LevelThree) is active.
pub fn keyboard_preview(window: WindowId) -> Option<Rc<[PreviewKey]>> {
    PREVIEW.with_borrow(|slot| slot.as_ref().filter(|(id, _)| *id == window).map(|(_, keys)| keys.clone()))
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn clear_keyboard_preview() -> bool {
    PREVIEW.take().is_some()
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn update_keyboard_preview(
    window: WindowId,
    state: &xkb::State,
    modifiers: gpui::Modifiers,
    compose_state: Option<&compose::State>,
) -> bool {
    let new = preview_keys(state, modifiers, compose_state);
    PREVIEW.with_borrow_mut(|slot| {
        if slot.as_ref().map(|(id, keys)| (*id, keys.as_ref())) == new.as_deref().map(|keys| (window, keys)) {
            return false;
        }
        *slot = new.map(|keys| (window, keys));
        true
    })
}

#[cfg(any(feature = "wayland", feature = "x11"))]
fn preview_keys(
    state: &xkb::State,
    modifiers: gpui::Modifiers,
    compose_state: Option<&compose::State>,
) -> Option<Rc<[PreviewKey]>> {
    use super::{altgr_from_xkb, keystroke_from_xkb, unshifted_utf32_from_xkb};

    if !(modifiers.control && modifiers.shift && modifiers.number_of_modifiers() == 2) || altgr_from_xkb(state) {
        return None;
    }
    // Probe each candidate as the first key of a composition. Cloning the
    // live state would share its cursor; only share its table.
    let mut probe = compose_state.map(|live| compose::State::new(&live.compose_table(), compose::STATE_NO_FLAGS));
    let keymap = state.get_keymap();
    let mut base_state = xkb::State::new(&keymap);
    base_state.update_mask(0, 0, 0, 0, 0, state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE));
    let mut keys = Vec::new();
    keymap.key_for_each(|_, code| {
        let sym = state.key_get_one_sym(code);
        if sym == Keysym::NoSymbol
            || sym.is_modifier_key()
            || sym == Keysym::Multi_key
            || xkb::keysym_get_name(sym).starts_with("dead_")
            || probe.as_mut().is_some_and(|probe| {
                probe.reset();
                probe.feed(sym);
                probe.status() != xkb::Status::Nothing
            })
        {
            return;
        }
        let (keystroke, _) = keystroke_from_xkb(state, modifiers, code);
        let unshifted = unshifted_utf32_from_xkb(state, code);
        let (base, _) = keystroke_from_xkb(&base_state, gpui::Modifiers::default(), code);
        keys.push(PreviewKey { keystroke, code: code.raw(), unshifted, unshifted_key: base.key });
    });
    Some(keys.into())
}

#[cfg(all(test, any(feature = "wayland", feature = "x11")))]
mod tests {
    use super::*;

    fn held_state(context: &xkb::Context, layout: &str) -> xkb::State {
        let keymap =
            xkb::Keymap::new_from_names(context, "evdev", "pc105", layout, "", None, xkb::COMPILE_NO_FLAGS).unwrap();
        let mut state = xkb::State::new(&keymap);
        let mask = |name| 1 << keymap.mod_get_index(name);
        state.update_mask(mask("Control") | mask("Shift"), 0, 0, 0, 0, 0);
        state
    }

    #[test]
    fn german_preview_uses_live_xkb_and_excludes_modifier_keys_and_level_three() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let mut state = held_state(&context, "de");
        let modifiers = super::super::modifiers_from_xkb(&state);
        let keys = preview_keys(&state, modifiers, None).unwrap();
        let two = keys.iter().find(|key| key.code == 3 + 8).unwrap();
        assert_eq!(two.unshifted, u32::from('2'));
        assert_eq!(two.unshifted_key, "2");
        assert_eq!(two.keystroke.key, "\"");
        assert!(!two.keystroke.modifiers.shift);
        assert!(!keys.iter().any(|key| key.code == 54 + 8), "right Shift has no key-down");

        let held = state.serialize_mods(xkb::STATE_MODS_DEPRESSED);
        let level_three = 1 << state.get_keymap().mod_get_index("Mod5");
        state.update_mask(held | level_three, 0, 0, 0, 0, 0);
        assert_eq!(super::super::modifiers_from_xkb(&state), modifiers);
        assert!(super::super::altgr_from_xkb(&state));
        assert!(preview_keys(&state, modifiers, None).is_none());
    }

    #[test]
    fn compose_preview_excludes_claimed_keys_without_touching_a_live_sequence() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let state = held_state(&context, "us");
        let modifiers = super::super::modifiers_from_xkb(&state);
        let table = compose::Table::new_from_buffer(
            &context,
            b"<exclam> : \"z\" z\n<at> <a> : \"b\" b\n",
            "C.UTF-8",
            compose::FORMAT_TEXT_V1,
            compose::COMPILE_NO_FLAGS,
        )
        .unwrap();
        let mut live = compose::State::new(&table, compose::STATE_NO_FLAGS);
        live.feed(Keysym::at);
        assert_eq!(live.status(), xkb::Status::Composing);

        let keys = preview_keys(&state, modifiers, Some(&live)).unwrap();
        assert!(!keys.iter().any(|key| key.code == 2 + 8), "one-key Compose mapping");
        assert!(!keys.iter().any(|key| key.code == 3 + 8), "start of a Compose sequence");
        assert!(keys.iter().any(|key| key.code == 4 + 8), "unclaimed key after a Compose prefix");

        assert_eq!(live.status(), xkb::Status::Composing);
        live.feed(Keysym::a);
        assert_eq!(live.keysym(), Some(Keysym::b));
    }
}
