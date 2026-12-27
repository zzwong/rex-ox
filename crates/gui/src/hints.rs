//! The leader key: ctrl+shift+space, then one plain key. A card of the keys
//! that can follow rises while it waits. **Show Key Hints** raises the same
//! card for a key sequence of the server's keymap.

use std::time::Instant;

use gpui_kit::{prelude::*, *};
use rex_core::session;
use serde_json::Value;

use crate::{
    actions::{ClientActions, MODE_ENTER},
    commands::{by_shortcut, without_ellipsis},
    keycaps::Hint,
    motion::{Style, ease_out_cubic},
    server_keymap::{Binding, KeyState, ServerKeymap},
    theme::{Theme, alpha, color},
    workspace::{Command, Workspace},
};

/// The action that lists the keys that can follow in its key sequence.
pub const SHOW_KEY_HINTS: &str = "client.key_hints.show";

/// What **Show Key Hints** lists, and when it was asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyHints {
    pub at: Instant,
    /// The keys of the sequence typed so far, as the mode chip spells them.
    pub typed: Vec<String>,
    /// Each key that can come next, and what it does.
    pub keys: Vec<(String, String)>,
}

/// The keys that can follow the sequence typed so far in `state`, and what
/// each runs. Without a sequence, every key the keymap binds in the modes in
/// effect.
pub fn next_key_rows(map: &ServerKeymap, state: &KeyState, actions: &ClientActions) -> Vec<(String, String)> {
    next_key_rows_in(map, state, actions, |_| true)
}

pub(crate) fn next_key_rows_in(
    map: &ServerKeymap,
    state: &KeyState,
    actions: &ClientActions,
    allowed: impl Fn(&Binding) -> bool,
) -> Vec<(String, String)> {
    // Filter after resolution so a reserved shortcut never advertises a shadowed binding.
    map.next_keys(state, |name| actions.performs(name))
        .into_iter()
        .filter(|next| next.more || allowed(next.binding))
        .map(|next| {
            let what = if next.more { "More keys…".to_owned() } else { binding_title(map, next.binding, actions) };
            (next.key.hint(), what)
        })
        .collect()
}

pub(crate) fn binding_title(map: &ServerKeymap, binding: &Binding, actions: &ClientActions) -> String {
    if let Some(script) = map.actions.iter().find(|a| a.name == binding.action) {
        return script.title.clone();
    }
    let entry = if binding.local { by_shortcut(&binding.action) } else { actions.entry(&binding.action) };
    let Some(entry) = entry else { return binding.action.clone() };
    let title = without_ellipsis(&entry.title);
    match binding.args.as_ref().and_then(|args| args["name"].as_str()) {
        Some(mode) if binding.action == MODE_ENTER => format!("{title}: {mode}"),
        _ => title.to_owned(),
    }
}

/// A shortcut: the keys that run it, and what it does.
type Shortcut<'a> = (Hint<'a>, &'a str);

/// What follows the leader, in the order the card shows it.
const KEYS: &[Shortcut<'static>] = &[
    (Hint::Chord("t"), "New tab"),
    (Hint::Chord("d"), "Split right"),
    (Hint::Chord("e"), "Split down"),
    (Hint::Chord("w"), "Close pane"),
    (Hint::Chord("z"), "Zoom"),
    (Hint::Alternatives(&["h", "j", "k", "l"]), "Focus"),
    (Hint::Range("1", "9"), "Go to tab"),
    (Hint::Chord("n"), "New session"),
    (Hint::Chord("s"), "Sessions"),
    (Hint::Chord("o"), "Go to anything"),
    (Hint::Chord("p"), "Commands"),
    (Hint::Chord("r"), "Rename tab"),
    (Hint::Chord("b"), "Sidebar"),
    (Hint::Chord("f"), "Float pane"),
    (Hint::Chord("["), "Copy mode"),
];

/// The command a key after the leader picks. `None` for a key that picks
/// nothing, which dismisses the card.
pub fn follow(k: &Keystroke, view: &Value) -> Option<Command> {
    let m = &k.modifiers;
    if m.control || m.alt || m.platform {
        return None;
    }
    Some(match k.key.as_str() {
        "t" => Command::NewTab,
        "d" => Command::SplitRight,
        "e" => Command::SplitDown,
        "w" | "x" => Command::ClosePane,
        "z" => Command::Zoom,
        "h" | "left" => Command::Focus("left"),
        "j" | "down" => Command::Focus("down"),
        "k" | "up" => Command::Focus("up"),
        "l" | "right" => Command::Focus("right"),
        "n" => Command::NewSession,
        "s" => Command::OpenSessions,
        "o" => Command::OpenAnything,
        "p" => Command::OpenPalette,
        "r" => Command::RenameTab,
        "b" => Command::ToggleSidebar,
        "f" => Command::FloatPane,
        "[" => Command::CopyMode,
        d @ ("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9") => {
            let i = d.parse::<usize>().ok()? - 1;
            Command::GoToTab(session::windows(view).nth(i)?["window_id"].as_str()?.to_owned())
        }
        _ => return None,
    })
}

/// The card's width in a roomy window.
const WIDTH: f32 = 560.0;
/// Space kept between the card and the window's edges.
const EDGE: f32 = 16.0;
/// Room below the card in a roomy window.
const BOTTOM: f32 = 22.0;
/// The card's own padding.
const PAD: f32 = 14.0;
/// The hint above the grid, and the space under it.
const HEADER_H: f32 = 24.0;
/// One shortcut's row.
const CELL_H: f32 = 28.0;
/// Widths at which the grid gains a column.
const TWO_COLUMNS_FROM: f32 = 640.0;
const THREE_COLUMNS_FROM: f32 = 900.0;

/// The card's width in `viewport`, never wider than the window's margins allow.
pub fn card_width(viewport: Size<Pixels>) -> f32 {
    (viewport.width.as_f32() - 2.0 * EDGE).clamp(0.0, WIDTH)
}

/// Columns the card shows in `viewport` for `count` keys. The width picks
/// the grid; a window too short for it widens the grid rather than clipping
/// keys off the card.
pub fn columns(viewport: Size<Pixels>, count: usize) -> usize {
    let mut cols = columns_for_width(viewport.width.as_f32());
    let room = available_height(viewport);
    while cols < 3 && card_height(count, cols) > room {
        cols += 1;
    }
    cols
}

fn columns_for_width(width: f32) -> usize {
    if width >= THREE_COLUMNS_FROM {
        3
    } else if width >= TWO_COLUMNS_FROM {
        2
    } else {
        1
    }
}

fn rows_for(count: usize, cols: usize) -> usize {
    count.div_ceil(cols.max(1))
}

/// The card's height, padding and all, for `count` keys in `cols` columns.
fn card_height(count: usize, cols: usize) -> f32 {
    2.0 * PAD + HEADER_H + rows_for(count, cols) as f32 * CELL_H
}

fn bottom_gap(height: f32) -> f32 {
    (height * 0.03).clamp(8.0, BOTTOM)
}

/// What the card may take from the window's height.
fn available_height(viewport: Size<Pixels>) -> f32 {
    (viewport.height.as_f32() - bottom_gap(viewport.height.as_f32()) - EDGE).max(0.0)
}

/// `keys` split into one contiguous run per column, so each column reads top
/// to bottom like a list.
fn column_groups<T>(keys: &[T], cols: usize) -> Vec<&[T]> {
    let rows = rows_for(keys.len(), cols);
    if rows == 0 {
        return Vec::new();
    }
    keys.chunks(rows).collect()
}

impl Workspace {
    /// A pill naming the keymap mode in effect and the keys of a sequence
    /// typed so far, while there are any.
    pub fn mode_chip(&self, theme: &Theme) -> Option<AnyElement> {
        let st = &self.key_state;
        let mode = st.modes.last().map(|entry| &entry.name);
        if mode.is_none() && st.pending.is_empty() {
            return None;
        }
        let keys: Vec<String> = st.pending.iter().map(|c| c.hint()).collect();
        let text = match (mode, keys.is_empty()) {
            (Some(m), true) => m.clone(),
            (Some(m), false) => format!("{m} · {} …", keys.join(" ")),
            (None, _) => format!("{} …", keys.join(" ")),
        };
        Some(
            div()
                .id("pending-keys")
                .role(accesskit::Role::Status)
                .aria_label(text)
                .absolute()
                .left(px(14.0))
                .bottom(px(14.0))
                .px(px(10.0))
                .h(px(24.0))
                .flex()
                .items_center()
                .rounded_full()
                .bg(alpha(theme.accent, 0.9))
                .text_color(theme.on_accent())
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .gap(px(5.0))
                .children(mode.cloned())
                .when(!keys.is_empty(), |d| {
                    d.when(mode.is_some(), |d| d.child("·"))
                        .child(Hint::Sequence(&keys).draw(theme.on_accent()))
                        .child("…")
                })
                .into_any_element(),
        )
    }

    /// Lists the keys that can follow the server keymap's keys typed so far,
    /// whether or not **Show Key Sequence Hints** is on: the action is how
    /// the user asks for them.
    pub fn show_key_hints(&mut self, cx: &mut Context<Self>) {
        self.leader = None;
        let keys = self
            .server_keymap
            .as_ref()
            .map(|map| next_key_rows(map, &self.key_state, &self.actions))
            .unwrap_or_default();
        let typed = self.key_state.pending.iter().map(|press| press.hint()).collect();
        self.key_hints = Some(KeyHints { at: Instant::now(), typed, keys });
        cx.notify();
    }

    /// Draws the leader card, or the one **Show Key Hints** raised, laid out
    /// for `viewport` down to the smallest window.
    pub fn hints_overlay_in(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let card = if let Some(at) = self.leader.filter(|_| self.settings.show_key_hints) {
            HintCard::Leader(at)
        } else {
            HintCard::Keys(self.key_hints.as_ref().filter(|_| self.palette.is_none())?)
        };
        let (card, entering) = card.draw(theme, self.motion, now, viewport, cx, Self::cancel_pending_keys);
        *animating |= entering;
        Some(card)
    }
}

pub(crate) enum HintCard<'a> {
    Leader(Instant),
    Keys(&'a KeyHints),
}

impl HintCard<'_> {
    pub(crate) fn draw<V: 'static>(
        self,
        theme: &Theme,
        motion: Style,
        now: Instant,
        viewport: Size<Pixels>,
        cx: &mut Context<V>,
        cancel: fn(&mut V, &mut Context<V>),
    ) -> (AnyElement, bool) {
        let typed_any = matches!(self, Self::Keys(hints) if !hints.typed.is_empty());
        let (at, header, keys): (Instant, AnyElement, Vec<Shortcut<'_>>) = match self {
            Self::Leader(at) => {
                let header = div()
                    .id("leader-instruction")
                    .role(accesskit::Role::Label)
                    .aria_value("THEN PRESS · Esc TO CANCEL")
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child("THEN PRESS ·")
                    .child(crate::keycaps::keycaps("Esc", color(theme.muted)))
                    .child("TO CANCEL");
                (at, header.into_any_element(), KEYS.to_vec())
            }
            Self::Keys(hints) => {
                let header = if hints.typed.is_empty() {
                    div().child("KEYS YOU CAN PRESS")
                } else {
                    let typed = Hint::Sequence(&hints.typed);
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            typed
                                .draw(color(theme.muted))
                                .id("typed-keys")
                                .role(accesskit::Role::Label)
                                .aria_value(typed.label()),
                        )
                        .child("· THEN PRESS")
                };
                let keys = hints.keys.iter().map(|(key, what)| (Hint::Chord(key), what.as_str())).collect();
                (hints.at, header.into_any_element(), keys)
            }
        };
        let since = now.duration_since(at).as_secs_f32();
        let off = motion == Style::Off;
        let enter = if off { 1.0 } else { ease_out_cubic(since / 0.2) };
        // A long list staggers in no slower than the leader's.
        let stagger = |i: usize| i.min(KEYS.len()) as f32 * 0.018;
        let entering = !off && since < 0.2 + stagger(keys.len());
        let cols = columns(viewport, keys.len());
        let rows = rows_for(keys.len(), cols);
        let key_ink = crate::keycaps::legible_ink(theme, theme.accent, theme.raised);
        let grid: Vec<AnyElement> = column_groups(&keys, cols)
            .into_iter()
            .enumerate()
            .map(|(c, group)| {
                let cells: Vec<AnyElement> = group
                    .iter()
                    .enumerate()
                    .map(|(r, (key, what))| {
                        let i = c * rows + r;
                        let t = if off { 1.0 } else { ease_out_cubic((since - 0.05 - stagger(i)) / 0.16) };
                        div()
                            .h(px(CELL_H))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .opacity(t)
                            .mt(px(4.0 * (1.0 - t)))
                            .id(("next-key", i))
                            .role(accesskit::Role::Label)
                            .aria_value(format!("{} {what}", key.label()))
                            .child(key.draw(key_ink))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(color(theme.muted))
                                    .child((*what).to_owned()),
                            )
                            .into_any_element()
                    })
                    .collect();
                div().flex().flex_col().flex_1().min_w(px(0.0)).children(cells).into_any_element()
            })
            .collect();
        let body = if keys.is_empty() {
            div()
                .h(px(CELL_H))
                .flex()
                .items_center()
                .text_color(color(theme.muted))
                .child(if typed_any { "No keys can follow these." } else { "No keys are bound." })
                .into_any_element()
        } else {
            div().flex().flex_row().items_start().gap(px(8.0)).children(grid).into_any_element()
        };

        let dismiss_inside = matches!(self, Self::Keys(_)) && !typed_any;
        (
            div()
                .absolute()
                .bottom(px(bottom_gap(viewport.height.as_f32()) + 12.0 * enter))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .opacity(enter)
                .child(
                    div()
                        .id("hints")
                        .occlude()
                        .on_mouse_down_out(cx.listener(move |view, _, _, cx| cancel(view, cx)))
                        .on_any_mouse_down(cx.listener(move |view, _, _, cx| {
                            if dismiss_inside {
                                cancel(view, cx);
                            }
                            cx.stop_propagation();
                        }))
                        .w(px(card_width(viewport)))
                        .max_h(px(available_height(viewport)))
                        .overflow_y_scroll()
                        .p(px(PAD))
                        .rounded(px(14.0))
                        .bg(alpha(theme.raised, 0.98))
                        .border_1()
                        .border_color(alpha(theme.accent, 0.3))
                        .shadow(vec![BoxShadow {
                            color: alpha(0x000000, 0.4),
                            offset: point(px(0.0), px(12.0)),
                            blur_radius: px(36.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .child(
                            div()
                                .h(px(HEADER_H - 6.0))
                                .mb(px(6.0))
                                .text_size(px(11.0))
                                .text_color(color(crate::popover::secondary_text(theme)))
                                .child(header),
                        )
                        .child(body)
                        .map(crate::kinetic::untracked),
                )
                .into_any_element(),
            entering,
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Modifiers;
    use serde_json::json;

    use super::*;

    fn key(k: &str) -> Option<Command> {
        let view = json!({"windows": [{"window_id": "w1"}, {"window_id": "w2"}]});
        follow(&Keystroke { modifiers: Modifiers::default(), key: k.into(), key_char: None }, &view)
    }

    #[::core::prelude::v1::test]
    fn plain_keys_after_the_leader_pick_commands() {
        assert_eq!(key("t"), Some(Command::NewTab));
        assert_eq!(key("2"), Some(Command::GoToTab("w2".into())));
        assert_eq!(key("3"), None);
        assert_eq!(key("escape"), None);
    }

    #[::core::prelude::v1::test]
    fn key_hints_name_what_each_key_runs() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["ctrl+b", "c"], "action": "client.tab.new"},
                {"keys": ["ctrl+b", "s"], "action": "session.switch"},
                {"keys": ["ctrl+b", "l"], "action": "dev_layout"},
                {"keys": ["ctrl+b", "m"], "action": "client.mode.enter", "args": {"name": "resize"}},
                {"keys": ["ctrl+b", "f"], "action": "client.key.forward"},
                {"keys": ["ctrl+b", "g", "g"], "action": "client.scroll.top"},
                {"keys": ["ctrl+b", "shift+/"], "action": SHOW_KEY_HINTS},
                {"keys": ["ctrl+a"], "action": "client.tab.next"},
            ],
            "actions": [{"name": "dev_layout", "kind": "lua", "title": "Open Dev Layout"}],
            "modes": [{"name": "resize"}],
        }));
        let actions = ClientActions::new();
        let mut state = KeyState::default();
        let stroke = Keystroke {
            modifiers: Modifiers { control: true, ..Modifiers::default() },
            key: "b".into(),
            key_char: None,
        };
        state.pending.push(crate::keybind::KeyPress::new(&stroke, None).unwrap());
        let rows = next_key_rows(&map, &state, &actions);
        let rows: Vec<(&str, &str)> = rows.iter().map(|(k, w)| (k.as_str(), w.as_str())).collect();
        assert_eq!(
            rows,
            [
                ("C", "New Tab"),
                ("S", "Change Session"),
                ("L", "Open Dev Layout"),
                ("M", "Enter Mode: resize"),
                ("F", "Send Key to Server"),
                ("G", "More keys…"),
                ("Shift+/", "Show Key Hints"),
            ]
        );
        // Without a sequence, every key the keymap binds can come next.
        assert_eq!(next_key_rows(&map, &KeyState::default(), &actions).len(), 2);
    }

    /// The smallest window the client opens in.
    const SMALL: Size<Pixels> = size(px(480.0), px(320.0));

    #[::core::prelude::v1::test]
    fn the_card_stays_inside_the_smallest_window() {
        assert_eq!(card_width(SMALL), 480.0 - 2.0 * EDGE);
        assert_eq!(card_width(size(px(1280.0), px(800.0))), WIDTH);
        assert_eq!(card_width(size(px(360.0), px(800.0))), 360.0 - 2.0 * EDGE);

        assert!(
            card_height(KEYS.len(), columns(SMALL, KEYS.len())) <= available_height(SMALL),
            "the card overflows 480x320"
        );
    }

    #[::core::prelude::v1::test]
    fn the_grid_gains_columns_when_the_window_is_narrow_or_short() {
        // The width alone picks the grid.
        assert_eq!(columns_for_width(480.0), 1);
        assert_eq!(columns_for_width(700.0), 2);
        assert_eq!(columns_for_width(1200.0), 3);

        // Short windows widen the grid rather than clipping keys.
        assert_eq!(columns(SMALL, KEYS.len()), 2);

        // Roomy windows honour the width's choice.
        assert_eq!(columns(size(px(480.0), px(800.0)), KEYS.len()), 1);
        assert_eq!(columns(size(px(800.0), px(600.0)), KEYS.len()), 2);
        assert_eq!(columns(size(px(1280.0), px(800.0)), KEYS.len()), 3);
    }

    #[::core::prelude::v1::test]
    fn every_key_lands_in_exactly_one_column() {
        for cols in 1..=3 {
            let groups = column_groups(KEYS, cols);
            assert_eq!(groups.len(), cols);
            let total: usize = groups.iter().map(|g| g.len()).sum();
            assert_eq!(total, KEYS.len());
            // Columns differ by at most one row, so the grid stays square.
            let tallest = groups.iter().map(|g| g.len()).max().unwrap();
            assert!(groups.iter().all(|g| tallest - g.len() <= 1));
        }
    }

    #[::core::prelude::v1::test]
    fn hinted_keys_read_on_the_card() {
        use crate::{
            marks::test_tones::{ToneProbe, faint_tones},
            workspace::tests::{test_workspace_child, test_workspace_root},
        };
        if !test_workspace_child(module_path!(), "hinted_keys_read_on_the_card", |_, _| {}) {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        for dark in [false, true] {
            let theme = faint_tones(dark);
            let mut probe = ToneProbe::new();
            let window = probe.open([900.0, 700.0], |window, cx| test_workspace_root(rt.handle(), window, cx));
            window
                .update(&mut probe.app, |ws, _, cx| {
                    ws.settings.tint_with_theme = true;
                    ws.settings.show_key_hints = true;
                    ws.theme = theme.clone();
                    ws.leader = Some(Instant::now());
                    cx.notify();
                })
                .unwrap();
            assert!(probe.check(window, theme.chrome) >= KEYS.len());
        }
    }
}
