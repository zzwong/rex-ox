use gpui_kit::{Context, Keystroke, Modifiers, Window};

use crate::workspace::Workspace;

use super::{Entry, SelectionKey};

pub(super) const SESSION_KEYS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
const SESSION_MODIFIERS: Modifiers =
    Modifiers { control: true, shift: false, alt: false, platform: false, function: false };

pub(super) fn session_shortcuts(entries: &[Entry]) -> impl Iterator<Item = (usize, &'static str)> + '_ {
    entries.iter().enumerate().filter_map(|(i, e)| matches!(e, Entry::Session { .. }).then_some(i)).zip(SESSION_KEYS)
}

pub(super) fn session_shortcut_hint(key: &str) -> String {
    format!("Ctrl+{key}")
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ShortcutBinding {
    key: SelectionKey,
    enabled: bool,
}

type ShortcutBindings = [Option<ShortcutBinding>; SESSION_KEYS.len()];

pub(super) fn shortcut_bindings(entries: &[Entry]) -> ShortcutBindings {
    let mut bindings = ShortcutBindings::default();
    for (slot, (row, _)) in session_shortcuts(entries).enumerate() {
        let Entry::Session { offline, .. } = &entries[row] else { unreachable!() };
        bindings[slot] = entries[row].selection_key().map(|key| ShortcutBinding { key, enabled: !offline });
    }
    bindings
}

#[derive(Default)]
pub(super) struct SessionShortcuts {
    drawn: ShortcutBindings,
    changed: [bool; SESSION_KEYS.len()],
    frame_queued: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum NumberedKey<'a> {
    Unbound,
    WaitingForFrame,
    Disabled,
    Select(&'a SelectionKey),
}

impl SessionShortcuts {
    pub(super) fn note_drawn(&mut self, bindings: ShortcutBindings) {
        for (i, (old, new)) in self.drawn.iter().zip(&bindings).enumerate() {
            self.changed[i] |= old != new;
        }
        self.drawn = bindings;
    }

    pub(super) fn dispatch(&self, k: &Keystroke) -> NumberedKey<'_> {
        if k.modifiers == SESSION_MODIFIERS
            && let Some(i) = SESSION_KEYS.iter().position(|digit| *digit == k.key)
        {
            if self.changed[i] {
                return NumberedKey::WaitingForFrame;
            }
            if let Some(binding) = &self.drawn[i] {
                return if binding.enabled { NumberedKey::Select(&binding.key) } else { NumberedKey::Disabled };
            }
        }
        NumberedKey::Unbound
    }

    fn advance_frame(&mut self) {
        self.changed.fill(false);
        self.frame_queued = false;
    }
}

impl Workspace {
    pub fn sync_switcher_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.switcher.as_mut().filter(|s| !s.reveal.closing) else { return };
        if s.shortcuts.frame_queued || !s.shortcuts.changed.contains(&true) {
            return;
        }
        s.shortcuts.frame_queued = true;
        let input = s.input.entity_id();
        // GPUI can redraw to dispatch a key before presenting. Wait for a platform frame
        // before accepting a remapped digit, and reject it if that frame draws a newer map.
        cx.on_next_frame(window, move |ws, _, _| {
            if let Some(s) = ws.switcher.as_mut().filter(|s| s.input.entity_id() == input) {
                s.shortcuts.advance_frame();
            }
        });
    }
}

#[cfg(test)]
mod tests;
