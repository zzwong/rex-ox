use std::collections::HashMap;

use gpui_kit::{App, Window};
use gpui_linux::PreviewKey;

use super::{
    Command, Workspace,
    keyboard::{EmptyPreedit, shortcut_for_press},
    switching::TabTarget,
};
use crate::{
    actions::ClientActions,
    keybind::{KeyPress, Keymap, key_hint},
    keys,
    server_keymap::{KeyState, Outcome, ServerKeymap},
};

fn tab_hint_chord(window: &Window) -> bool {
    // Prompts receive modifier events outside the workspace's focus path.
    let mods = window.modifiers();
    window.is_window_active()
        && !window.has_active_prompt()
        && mods.control
        && mods.shift
        && mods.number_of_modifiers() == 2
}

pub(crate) type Hints = HashMap<String, String>;

impl Workspace {
    pub(crate) fn tab_shortcut_hints(&self, window: &Window, cx: &App) -> Hints {
        if !tab_hint_chord(window)
            || self.overlay_has_keys(window, cx)
            || self.drag_obscured_by_overlay()
            || self.resume_card.is_some()
            || self.surface.copy.is_some()
            || self.leader.is_some()
            || self.surface.marked_text.is_some()
            || matches!(
                self.surface.empty_preedit,
                EmptyPreedit::ClearedVisible | EmptyPreedit::ComposingKey | EmptyPreedit::NextKey
            )
            || window.has_pending_keystrokes()
            || self.tab_reorder.carrying()
            || self.pane_drag_captures_pointer()
        {
            return Hints::new();
        }
        let Some(presses) = gpui_linux::keyboard_preview(window.window_handle().window_id()) else {
            return Hints::new();
        };
        self.tab_hints_for_keys(&presses)
    }

    fn tab_hints_for_keys(&self, presses: &[PreviewKey]) -> Hints {
        if !self.current_control(self.accepted_epoch())
            || self.tab_pick_blocked()
            || self.tab_target_awaits_destination()
            || self.has_chosen_host_switch()
        {
            return Hints::new();
        }
        hints(&self.keys, self.server_keymap.as_ref(), &self.key_state, &self.actions, &self.shown_tab_order(), presses)
    }
}

fn key_label(key: &PreviewKey, position: Option<&str>) -> Option<String> {
    // Keypad and remote-control digits can duplicate the keyboard's legends.
    let position = position?;
    if position.starts_with("numpad_") {
        return None;
    }
    if let Some(base) = char::from_u32(key.unshifted).filter(char::is_ascii_graphic) {
        return Some(base.to_ascii_uppercase().to_string());
    }
    // A backend can guess a logical letter by position. That isn't its legend.
    if key.unshifted != 0
        && key.unshifted != u32::from(' ')
        && !char::from_u32(key.unshifted).is_some_and(char::is_control)
    {
        return None;
    }
    let name = key.unshifted_key.as_str();
    let function = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n));
    (function
        || matches!(
            name,
            "backspace"
                | "delete"
                | "insert"
                | "enter"
                | "escape"
                | "tab"
                | "space"
                | "left"
                | "right"
                | "up"
                | "down"
                | "home"
                | "end"
                | "pageup"
                | "pagedown"
        ))
    .then(|| key_hint(name))
}

fn hints(
    keys: &Keymap,
    map: Option<&ServerKeymap>,
    state: &KeyState,
    actions: &ClientActions,
    order: &[&str],
    presses: &[PreviewKey],
) -> Hints {
    // A sequence in progress does not promise what any single chord will do.
    if !state.pending.is_empty() || order.is_empty() {
        return Hints::new();
    }
    let empty = ServerKeymap::default();
    let map = map.unwrap_or(&empty);
    let target = |press: &KeyPress| {
        // The preview must not consume a one-shot mode or change repeat ownership.
        let cmd = match map.resolve(&mut state.clone(), press, |name| actions.performs(name)) {
            Outcome::Run { action, args, .. } => actions.command(&action, args.as_ref()),
            Outcome::Pass => shortcut_for_press(press, keys),
            _ => None,
        }?;
        let tab = match cmd {
            Command::GoToTabNumber(n) => TabTarget::Number(n),
            Command::GoToLastTab => TabTarget::Last,
            _ => return None,
        };
        tab.in_shown_order(order)
    };

    let candidates: Vec<_> = presses
        .iter()
        .map(|key| {
            let physical = keys::physical(key.code, key.unshifted, true, None);
            let tab = KeyPress::new(&key.keystroke, Some(physical)).as_ref().and_then(target);
            (key, physical.name, key_label(key, physical.name), tab)
        })
        .collect();

    let mut shown = Hints::new();
    for (key, position, label, tab) in &candidates {
        let Some(tab) = *tab else { continue };
        let by_position = KeyPress::new(&key.keystroke, None).as_ref().and_then(target) != Some(tab);
        let label = if by_position {
            // Don't make a physical binding look like a binding on a symbol.
            position.map(|code| format!("[{}]", crate::keymap::shortcut_code(code)))
        } else {
            label
                .as_ref()
                .filter(|label| {
                    candidates.iter().all(|(_, _, other_label, other_tab)| {
                        other_label.as_ref() != Some(label) || *other_tab == Some(tab)
                    })
                })
                .cloned()
        };
        let Some(label) = label else { continue };
        // A position and "last" can name the same tab. Prefer the shorter label.
        let entry = shown.entry(tab.to_owned()).or_insert_with(|| label.clone());
        if (label.chars().count(), &label) < (entry.chars().count(), entry) {
            *entry = label;
        }
    }
    shown
}

#[cfg(test)]
mod tests;
