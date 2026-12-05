//! A menu of actions that opens at the pointer: rows with an optional icon
//! and key hint, separators between groups, rows that open a submenu in
//! their place, and rows that can be greyed out. It takes the arrow keys,
//! Enter and Escape while open, and any other key closes it and goes on to
//! wherever it was headed. A row's action is a workspace [`Command`] by
//! default; the Settings window keeps its own actions in the same model so
//! its menus answer the same keys.

use std::time::Instant;

use gpui_kit::{assets::IconName, prelude::*, *};

use crate::{
    motion::{Feel, Spring},
    theme::{Theme, alpha, color},
    workspace::{Command, Workspace},
};

pub const ITEM_H: f32 = 24.0;
pub const SEP_H: f32 = 11.0;
/// Space above the first row and below the last.
const PAD_Y: f32 = 5.0;
/// Space between the card's edge and its rows' highlight.
const INSET: f32 = 5.0;
/// Space between a row's highlight and its text.
const TEXT_X: f32 = 10.0;
/// A row's icon and the room it takes, label included.
const ICON: f32 = crate::icons::COMPACT;
const ICON_GAP: f32 = 8.0;
const HINT_GAP: f32 = 28.0;
const MIN_W: f32 = 150.0;
const MAX_W: f32 = 340.0;
/// Space kept between the card and the window's edges.
const EDGE: f32 = 6.0;
/// Width of an average character, to size the card before it's laid out.
const LABEL_CHAR: f32 = 7.2;
const HINT_CHAR: f32 = 6.6;

#[derive(Clone, Debug, PartialEq)]
pub struct MenuItem<A = Command> {
    pub label: SharedString,
    /// At the left of the row, naming what it does where the label only
    /// says which thing it does it to.
    pub icon: Option<IconName>,
    pub hint: Option<String>,
    pub enabled: bool,
    /// Drawn in the danger color when highlighted, for actions that destroy.
    pub danger: bool,
    /// Whether the row opens something further, which its chevron says.
    pub chevron: bool,
    /// Whether the row's choice is on, shown by a check at its right end.
    pub checked: bool,
    /// Draw the check as a checkbox rather than a bare check mark.
    pub checkbox: bool,
    /// What choosing the row runs; none for one that only opens a submenu.
    pub action: Option<A>,
    /// The rows it opens in its place when chosen.
    pub submenu: Option<Vec<Entry<A>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry<A = Command> {
    Item(MenuItem<A>),
    Separator,
}

impl<A> Entry<A> {
    pub fn item(label: impl Into<SharedString>, action: A) -> Self {
        Self::Item(MenuItem {
            label: label.into(),
            icon: None,
            hint: None,
            enabled: true,
            danger: false,
            chevron: false,
            checked: false,
            checkbox: false,
            action: Some(action),
            submenu: None,
        })
    }

    /// A row that opens `rows` in the menu's place, and runs nothing itself.
    pub fn submenu(label: impl Into<SharedString>, rows: Vec<Entry<A>>) -> Self {
        Self::Item(MenuItem {
            label: label.into(),
            icon: None,
            hint: None,
            enabled: true,
            danger: false,
            chevron: true,
            checked: false,
            checkbox: false,
            action: None,
            submenu: Some(rows),
        })
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        if let Self::Item(i) = &mut self {
            i.icon = Some(icon);
        }
        self
    }

    pub fn chevron(mut self) -> Self {
        if let Self::Item(i) = &mut self {
            i.chevron = true;
        }
        self
    }

    pub fn checked(mut self, on: bool) -> Self {
        if let Self::Item(i) = &mut self {
            i.checked = on;
        }
        self
    }

    /// Draws the row's check as a checkbox, on or off.
    pub fn checkbox(mut self) -> Self {
        if let Self::Item(i) = &mut self {
            i.checkbox = true;
        }
        self
    }

    pub fn hint(mut self, keys: Option<String>) -> Self {
        if let Self::Item(i) = &mut self {
            i.hint = keys;
        }
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        if let Self::Item(i) = &mut self {
            i.enabled = on;
        }
        self
    }

    pub fn danger(mut self) -> Self {
        if let Self::Item(i) = &mut self {
            i.danger = true;
        }
        self
    }

    fn height(&self) -> f32 {
        match self {
            Self::Item(_) => ITEM_H,
            Self::Separator => SEP_H,
        }
    }

    fn live(&self) -> Option<&MenuItem<A>> {
        match self {
            Self::Item(i) if i.enabled => Some(i),
            _ => None,
        }
    }
}

/// What a key did to an open menu.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuKey<A = Command> {
    /// The highlight moved, or the key did nothing worth passing on.
    Handled,
    Pick(A),
    Close,
    /// Not the menu's key: close it and let the key through.
    Pass,
}

/// What choosing a row did.
#[derive(Clone, Debug, PartialEq)]
pub enum Chosen<A = Command> {
    /// The row opened a submenu in the card's place.
    Opened,
    Run(A),
    Nothing,
}

pub struct ContextMenu<A = Command> {
    pub entries: Vec<Entry<A>>,
    /// What the menu was opened on, which its actions apply to: a pane's
    /// block, or a remote host's id in Settings; none to act on whatever has
    /// focus.
    pub target: Option<String>,
    /// Where it was asked for, in window coordinates.
    pub at: Point<Pixels>,
    pub selected: Option<usize>,
    shown: Spring,
    /// Fading away; it takes nothing from then on.
    closing: bool,
}

impl<A: Clone> ContextMenu<A> {
    pub fn new(entries: Vec<Entry<A>>, target: Option<String>, at: Point<Pixels>) -> Self {
        let mut shown = Spring::new(0.0, Feel::Quick);
        shown.set(1.0);
        Self { entries, target, at, selected: None, shown, closing: false }
    }

    /// The card's size, from its rows and an estimate of their text.
    pub fn size(&self) -> Size<Pixels> {
        let mut widest: f32 = 0.0;
        for e in &self.entries {
            if let Entry::Item(i) = e {
                let icon = if i.icon.is_some() { ICON + ICON_GAP } else { 0.0 };
                let label = icon + i.label.chars().count() as f32 * LABEL_CHAR;
                let hint = i.hint.as_deref().map_or(0.0, |h| HINT_GAP + h.chars().count() as f32 * HINT_CHAR);
                let chevron = if i.chevron { HINT_GAP + ICON } else { 0.0 };
                let check = if i.checkbox {
                    HINT_GAP + 14.0
                } else if i.checked {
                    HINT_GAP + ICON
                } else {
                    0.0
                };
                widest = widest.max(label + hint.max(chevron).max(check));
            }
        }
        let w = (widest + 2.0 * (INSET + TEXT_X)).clamp(MIN_W, MAX_W);
        let h = self.entries.iter().map(Entry::height).sum::<f32>() + 2.0 * PAD_Y;
        size(px(w), px(h))
    }

    /// Top of row `index` inside the card.
    fn y_of(&self, index: usize) -> f32 {
        PAD_Y + self.entries[..index].iter().map(Entry::height).sum::<f32>()
    }

    /// Moves the highlight to the next row that can be picked, `delta`
    /// rows on, wrapping. From no highlight, down starts at the top and up
    /// at the bottom.
    pub fn step(&mut self, delta: i32) {
        let n = self.entries.len() as i32;
        if n == 0 || self.entries.iter().all(|e| e.live().is_none()) {
            return;
        }
        let mut i = match self.selected {
            Some(s) => s as i32,
            None if delta > 0 => -1,
            None => n,
        };
        loop {
            i = (i + delta.signum()).rem_euclid(n);
            if self.entries[i as usize].live().is_some() {
                break;
            }
        }
        self.selected = Some(i as usize);
    }

    /// Hovering a row highlights it; hovering a separator or a greyed row
    /// leaves the highlight where it was.
    pub fn hover(&mut self, i: usize) -> bool {
        if self.selected != Some(i) && self.entries.get(i).and_then(Entry::live).is_some() {
            self.selected = Some(i);
            return true;
        }
        false
    }

    pub fn pick(&self, i: usize) -> Option<A> {
        self.entries.get(i).and_then(Entry::live).and_then(|item| item.action.clone())
    }

    /// Opens the submenu of the row at `i` in the card's place, if it has
    /// one. The rows it leads to carry their own actions, so the menu needs
    /// no way back: Escape closes the lot.
    pub fn enter_submenu(&mut self, i: usize) -> bool {
        let Some(Entry::Item(item)) = self.entries.get(i).filter(|e| e.live().is_some()) else { return false };
        let Some(rows) = item.submenu.clone() else { return false };
        self.entries = rows;
        self.selected = None;
        self.step(1);
        true
    }

    /// Choosing the row at `i`: opens its submenu, or runs its action.
    pub fn choose(&mut self, i: usize) -> Chosen<A> {
        if self.enter_submenu(i) {
            return Chosen::Opened;
        }
        match self.pick(i) {
            Some(action) => Chosen::Run(action),
            None => Chosen::Nothing,
        }
    }

    pub fn key(&mut self, key: &str) -> MenuKey<A> {
        match key {
            "down" => self.step(1),
            "up" => self.step(-1),
            "home" => {
                self.selected = None;
                self.step(1);
            }
            "end" => {
                self.selected = None;
                self.step(-1);
            }
            "enter" | "space" => {
                let Some(i) = self.selected else { return MenuKey::Handled };
                return match self.choose(i) {
                    Chosen::Run(cmd) => MenuKey::Pick(cmd),
                    Chosen::Opened | Chosen::Nothing => MenuKey::Handled,
                };
            }
            "escape" => return MenuKey::Close,
            "shift" | "control" | "alt" | "platform" | "function" | "capslock" => {}
            _ => return MenuKey::Pass,
        }
        MenuKey::Handled
    }
}

/// Where a `menu`-sized card opens for a pointer at `at`: down and right of
/// it, flipped to the other side of the pointer where that side lacks room,
/// and kept `EDGE` inside `viewport` whatever happens.
pub fn place(at: Point<Pixels>, menu: Size<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    let axis = |at: f32, len: f32, room: f32| {
        let mut v = at + 1.0;
        if v + len > room - EDGE && at - len >= EDGE {
            v = at - len - 1.0;
        }
        v.clamp(EDGE, (room - len - EDGE).max(EDGE))
    };
    point(
        px(axis(at.x.as_f32(), menu.width.as_f32(), viewport.width.as_f32())),
        px(axis(at.y.as_f32(), menu.height.as_f32(), viewport.height.as_f32())),
    )
}

/// Whether a row starts an upload or a download, which a pane's menu greys
/// with the reason when the server can't do it.
pub(crate) fn is_transfer(action: Option<&Command>) -> bool {
    matches!(action, Some(Command::UploadToPane | Command::DownloadFromPane))
}

impl Workspace {
    pub fn open_context_menu(
        &mut self,
        entries: Vec<Entry>,
        target: Option<String>,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.surface.key.allows_stage_input() {
            return;
        }
        // A replaced tab or session menu must stop taking keys before this one opens.
        self.close_tab_menu(cx);
        self.cancel_resume_focus();
        self.surface.menu = Some(ContextMenu::new(entries, target, at));
        self.host_filter_menu = false;
        cx.notify();
    }

    /// Starts the menu fading away; it's dropped once it has.
    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        self.host_filter_menu = false;
        if let Some(m) = self.surface.menu.as_mut()
            && !m.closing
        {
            m.closing = true;
            m.shown.set(0.0);
            cx.notify();
        }
    }

    /// Runs the picked row's action on the menu's pane, then closes.
    fn pick_menu(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stage_input_in(window) {
            return;
        }
        let target = self.surface.menu.as_ref().and_then(|m| m.target.clone());
        self.close_context_menu(cx);
        match target {
            Some(block) if cmd == Command::ShowProgramResume => self.open_resume_from_menu(&block, window, cx),
            Some(block) => self.command_on(&block, cmd, window, cx),
            // A menu without a pane names the session in the palette's step,
            // as the tab menu does, rather than opening the sidebar's field.
            None if cmd == Command::RenameSession => self.open_palette(
                crate::palette::Mode::Rename(crate::rename::Target::Session(self.shown_id().to_owned())),
                window,
                cx,
            ),
            None => self.command_in(cmd, window, cx),
        }
    }

    /// Gives an open menu first say over a key. True when the menu took it.
    pub fn context_menu_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.stage_input_in(window) {
            return false;
        }
        let k = &ev.keystroke;
        let Some(m) = self.surface.menu.as_mut().filter(|m| !m.closing) else {
            return k.key == "escape" && self.resume_focus_escape();
        };
        let mods = &k.modifiers;
        let plain = !mods.control && !mods.alt && !mods.platform;
        let outcome = if plain { m.key(&k.key) } else { MenuKey::Pass };
        match outcome {
            MenuKey::Handled => {
                cx.notify();
                true
            }
            MenuKey::Pick(cmd) => {
                self.pick_menu(cmd, window, cx);
                true
            }
            MenuKey::Close => {
                self.close_context_menu(cx);
                true
            }
            MenuKey::Pass => {
                self.close_context_menu(cx);
                false
            }
        }
    }

    pub fn context_menu_overlay(
        &mut self,
        theme: &Theme,
        frame_origin: Point<Pixels>,
        viewport: Size<Pixels>,
        now: Instant,
        animating: &mut bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let style = self.motion;
        let resume_ready =
            self.surface.menu.as_ref()?.target.as_deref().is_some_and(|block| self.resume_menu_ready(block));
        // The server may answer what it offers after the menu has opened.
        let transfer =
            self.surface.menu.as_ref()?.target.as_deref().and_then(|block| self.transfer_unavailable(Some(block)));
        let m = self.surface.menu.as_mut()?;
        for (index, entry) in m.entries.iter_mut().enumerate() {
            let Entry::Item(item) = entry else { continue };
            let enabled = if item.action == Some(Command::ShowProgramResume) {
                resume_ready
            } else if is_transfer(item.action.as_ref()) {
                item.hint = transfer.map(|why| why.brief().to_owned());
                transfer.is_none()
            } else {
                continue;
            };
            item.enabled = enabled;
            if !enabled && m.selected == Some(index) {
                m.selected = None;
            }
        }
        let shown = m.shown.step(style, now);
        *animating |= !m.shown.settled();
        if m.closing && m.shown.settled() {
            self.surface.menu = None;
            return None;
        }
        let shown = shown.clamp(0.0, 1.05);
        let menu_size = m.size();
        let at = m.at - frame_origin;
        let origin = place(at, menu_size, viewport);
        // It unrolls from the edge nearest the pointer.
        let from_below = origin.y < at.y;
        let full_h = menu_size.height.as_f32();
        let h = full_h * (0.82 + 0.18 * shown.min(1.0));
        let top = if from_below { origin.y + px(full_h - h) } else { origin.y };
        let closing = m.closing;
        let selected = m.selected;
        let hy = selected.map_or(0.0, |i| m.y_of(i));
        let entries = m.entries.clone();
        let rows: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(i, e)| match e {
                Entry::Separator => div()
                    .h(px(SEP_H))
                    .flex()
                    .items_center()
                    .px(px(INSET + TEXT_X - 2.0))
                    .child(div().h(px(1.0)).w_full().bg(alpha(theme.faint, 0.40)))
                    .into_any_element(),
                Entry::Item(item) => {
                    let hot = selected == Some(i);
                    let ink = match (item.enabled, hot, item.danger) {
                        (false, _, _) => alpha(theme.muted, 0.45),
                        (true, true, true) => color(theme.danger),
                        (true, true, false) => color(theme.text),
                        (true, false, _) => alpha(theme.text, 0.92),
                    };
                    let muted = alpha(theme.muted, if item.enabled { 0.9 } else { 0.4 });
                    let trailing = if item.checkbox {
                        let box_color = if item.checked { color(theme.accent) } else { alpha(theme.faint, 0.65) };
                        Some(
                            div()
                                .size(px(14.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(box_color)
                                .when(item.checked, |d| {
                                    d.bg(color(theme.accent))
                                        .border_color(color(theme.accent))
                                        .text_color(color(theme.bg))
                                })
                                .children(item.checked.then(|| crate::icons::sized(IconName::Check, 10.0)))
                                .into_any_element(),
                        )
                    } else if item.checked {
                        Some(
                            crate::icons::sized(IconName::Check, ICON)
                                .flex_shrink_0()
                                .text_color(color(theme.accent))
                                .into_any_element(),
                        )
                    } else if item.chevron {
                        Some(
                            crate::icons::sized(IconName::ChevronRight, ICON)
                                .flex_shrink_0()
                                .text_color(muted)
                                .into_any_element(),
                        )
                    } else {
                        item.hint.as_deref().map(|h| {
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .text_color(muted)
                                .child(h.to_owned())
                                .into_any_element()
                        })
                    };
                    div()
                        .id(("menu-row", i))
                        .h(px(ITEM_H))
                        .mx(px(INSET))
                        .px(px(TEXT_X))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(HINT_GAP))
                        .text_color(ink)
                        .when(item.enabled, |d| {
                            d.on_mouse_move(cx.listener(move |ws, _: &MouseMoveEvent, _, cx| {
                                if let Some(m) = ws.surface.menu.as_mut().filter(|m| !m.closing)
                                    && m.hover(i)
                                {
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                let Some(m) = ws.surface.menu.as_mut().filter(|m| !m.closing) else { return };
                                match m.choose(i) {
                                    Chosen::Opened => cx.notify(),
                                    Chosen::Run(cmd) => ws.pick_menu(cmd, window, cx),
                                    Chosen::Nothing => {}
                                }
                            }))
                        })
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(ICON_GAP))
                                .children(item.icon.map(|name| {
                                    div().w(px(ICON)).flex_shrink_0().child(crate::icons::sized(name, ICON))
                                }))
                                .child(div().min_w_0().truncate().child(item.label.clone())),
                        )
                        // A row with nothing at its right end leaves the hint
                        // gap out too, so its label has that room for itself.
                        .children(trailing)
                        .into_any_element()
                }
            })
            .collect();
        let danger_hot = selected
            .and_then(|i| self.surface.menu.as_ref()?.entries.get(i).cloned())
            .is_some_and(|e| matches!(e, Entry::Item(MenuItem { danger: true, .. })));
        let wash = if danger_hot { alpha(theme.danger, 0.20) } else { alpha(theme.accent, 0.20) };
        let opacity = shown.clamp(0.0, 1.0);
        let card = div()
            .id("context-menu")
            .occlude()
            .absolute()
            .left(origin.x)
            .top(top)
            .w(menu_size.width)
            .h(px(h))
            .overflow_hidden()
            .opacity(opacity)
            .rounded(px(10.0))
            .bg(color(theme.raised))
            .border_1()
            .border_color(alpha(theme.faint, 0.55))
            .shadow(vec![BoxShadow {
                color: alpha(0x000000, 0.40),
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(28.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .text_size(px(13.0))
            .child(
                div()
                    .relative()
                    .pt(px(PAD_Y))
                    .when_some(selected, |d, _| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(hy - 1.0))
                                .left(px(INSET - 1.0))
                                .right(px(INSET - 1.0))
                                .h(px(ITEM_H))
                                .rounded(px(6.0))
                                .bg(wash),
                        )
                    })
                    .children(rows),
            )
            .map(|d| crate::bounds::watching(d, "context-menu"));
        // A press outside the card closes it and goes no further, as a
        // menu's does.
        let backdrop = div()
            .id("context-menu-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .when(!closing, |d| {
                d.occlude().on_any_mouse_down(cx.listener(|ws, _, _, cx| {
                    ws.close_context_menu(cx);
                    cx.stop_propagation();
                }))
            })
            .child(card);
        Some(backdrop.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size};

    use super::*;

    fn menu(keys: &crate::keybind::Keymap) -> ContextMenu {
        ContextMenu::new(
            vec![
                Entry::item("Copy", Command::Copy).enabled(false),
                Entry::item("Paste", Command::Paste),
                Entry::Separator,
                Entry::item("Split Right", Command::SplitRight).hint(keys.hint(&Command::SplitRight)),
                Entry::item("Zoom Pane", Command::Zoom).enabled(false),
                Entry::Separator,
                Entry::item("Close Pane", Command::ClosePane).danger(),
            ],
            Some("b1".into()),
            point(px(10.0), px(10.0)),
        )
    }

    #[::core::prelude::v1::test]
    fn arrows_skip_separators_and_greyed_rows_and_wrap() {
        let mut m = menu(&crate::keybind::Keymap::default());
        assert_eq!(m.selected, None);
        m.key("down");
        assert_eq!(m.selected, Some(1));
        m.key("down");
        assert_eq!(m.selected, Some(3));
        m.key("down");
        assert_eq!(m.selected, Some(6));
        m.key("down");
        assert_eq!(m.selected, Some(1));
        m.key("up");
        assert_eq!(m.selected, Some(6));
        let mut fresh = menu(&crate::keybind::Keymap::default());
        fresh.key("up");
        assert_eq!(fresh.selected, Some(6));
        fresh.key("home");
        assert_eq!(fresh.selected, Some(1));
        fresh.key("end");
        assert_eq!(fresh.selected, Some(6));
    }

    #[::core::prelude::v1::test]
    fn enter_picks_only_a_live_highlighted_row() {
        let mut m = menu(&crate::keybind::Keymap::default());
        assert_eq!(m.key("enter"), MenuKey::Handled);
        m.key("down");
        m.key("down");
        assert_eq!(m.key("enter"), MenuKey::Pick(Command::SplitRight));
        assert_eq!(m.key("escape"), MenuKey::Close);
        assert_eq!(m.key("a"), MenuKey::Pass);
        assert_eq!(m.key("shift"), MenuKey::Handled);
        assert_eq!(m.pick(0), None);
        assert_eq!(m.pick(2), None);
        assert!(!m.hover(4));
        assert!(m.hover(6));
        assert_eq!(m.selected, Some(6));
    }

    #[::core::prelude::v1::test]
    fn a_menu_of_greyed_rows_never_highlights() {
        let mut m = ContextMenu::new(
            vec![Entry::item("Copy", Command::Copy).enabled(false), Entry::Separator],
            None,
            point(px(0.0), px(0.0)),
        );
        m.key("down");
        m.key("up");
        assert_eq!(m.selected, None);
    }

    #[::core::prelude::v1::test]
    fn a_row_with_a_submenu_opens_it_in_the_card_place() {
        let customize = vec![Entry::item("Color Scheme", Command::ChooseTheme)];
        let mut m = ContextMenu::new(
            vec![Entry::item("New Tab", Command::NewTab), Entry::submenu("Customize View", customize)],
            None,
            point(px(0.0), px(0.0)),
        );
        m.key("down");
        m.key("down");
        assert_eq!(m.key("enter"), MenuKey::Handled);
        assert_eq!(m.entries.len(), 1);
        assert_eq!(m.selected, Some(0));
        assert_eq!(m.choose(0), Chosen::Run(Command::ChooseTheme));
    }

    #[::core::prelude::v1::test]
    fn size_counts_rows_separators_and_the_widest_label() {
        let m = menu(&crate::keybind::Keymap::default());
        let s = m.size();
        assert_eq!(s.height.as_f32(), 5.0 * ITEM_H + 2.0 * SEP_H + 2.0 * PAD_Y);
        assert!(s.width.as_f32() >= MIN_W && s.width.as_f32() <= MAX_W);
        let long = ContextMenu::new(vec![Entry::item("x".repeat(200), Command::Copy)], None, point(px(0.0), px(0.0)));
        assert_eq!(long.size().width.as_f32(), MAX_W);
    }

    #[::core::prelude::v1::test]
    fn checkboxes_and_checks_leave_room_at_the_rows_right_end() {
        let plain = ContextMenu::new(vec![Entry::item("This Computer", Command::Copy)], None, point(px(0.0), px(0.0)));
        let checked = ContextMenu::new(
            vec![Entry::item("This Computer", Command::Copy).checkbox().checked(true)],
            None,
            point(px(0.0), px(0.0)),
        );
        assert!(checked.size().width > plain.size().width);
        let checkbox = ContextMenu::new(
            vec![Entry::item("This Computer", Command::Copy).checkbox()],
            None,
            point(px(0.0), px(0.0)),
        );
        assert!(checkbox.size().width > plain.size().width);
    }

    #[::core::prelude::v1::test]
    fn the_card_opens_beside_the_pointer_and_stays_in_the_window() {
        let vp = size(px(800.0), px(600.0));
        let card = size(px(200.0), px(300.0));
        // Roomy: down and right of the pointer.
        assert_eq!(place(point(px(100.0), px(100.0)), card, vp), point(px(101.0), px(101.0)));
        // Near the right edge: flips to the pointer's left.
        assert_eq!(place(point(px(750.0), px(100.0)), card, vp).x, px(549.0));
        // Near the bottom: flips above the pointer.
        assert_eq!(place(point(px(100.0), px(500.0)), card, vp).y, px(199.0));
        // No room either way: as low as it fits.
        let tall = size(px(200.0), px(580.0));
        let p = place(point(px(100.0), px(300.0)), tall, vp);
        assert_eq!(p.y, px(600.0 - 580.0 - EDGE));
        // A window smaller than the card keeps its top-left visible.
        let tiny = size(px(120.0), px(100.0));
        assert_eq!(place(point(px(60.0), px(50.0)), card, tiny), point(px(EDGE), px(EDGE)));
    }
}
