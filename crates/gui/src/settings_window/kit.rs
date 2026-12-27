//! Shared Rex Beta UI building blocks for Settings pages: grouped cards,
//! toggles, segmented controls, pop-up dropdowns, steppers, miniature theme
//! cards, and modal sheets.

mod glass;

use glass::{Finish, tile};
pub use glass::{IconFinish, style_value};
use gpui_kit::{
    component::{
        Icon, Sizable,
        input::{Input, InputState},
    },
    prelude::*,
    *,
};

use super::{detail_focus::DetailFocus, model::Section};
use crate::icons::{IconName, compact};

use crate::{
    a11y::Control,
    chrome::frame_content_radii,
    contextmenu::Entry,
    glyphs::{self, Glyph, Grid},
    popover,
    theme::{Theme, alpha, color},
    themes::mix,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonStyle {
    Neutral,
    Primary,
    Danger,
    /// The accent as a tint: a recommended action that isn't the page's main one.
    Accent,
}

pub fn content_bg(theme: &Theme) -> Hsla {
    color(theme.chrome)
}

pub fn sidebar_bg(theme: &Theme) -> Hsla {
    color(sidebar_rgb(theme))
}

pub(crate) fn window_sidebar(width: Pixels, theme: &Theme, decorations: Decorations) -> Div {
    // GPUI clips child overflow to a rectangle, so the fill needs its own radii.
    let radii = frame_content_radii(decorations);
    div()
        .w(width)
        .h_full()
        .flex_shrink_0()
        .rounded_tl(radii.top_left)
        .rounded_bl(radii.bottom_left)
        .bg(sidebar_bg(theme))
        .border_r_1()
        .border_color(hairline(theme))
        .flex()
        .flex_col()
}

pub(crate) fn sidebar_rgb(theme: &Theme) -> u32 {
    let tint = if theme.dark { 0xffffff } else { 0x000000 };
    mix(theme.chrome, tint, if theme.dark { 0.03 } else { 0.04 })
}

pub fn card_bg(theme: &Theme) -> Hsla {
    color(theme.raised)
}

pub fn well_bg(theme: &Theme) -> Hsla {
    color(theme.bg)
}

pub(super) fn text_field_box(
    id: impl Into<ElementId>,
    label: &str,
    width: f32,
    input: &Entity<InputState>,
    theme: &Theme,
) -> crate::text_field_chrome::FieldFrame {
    let radius = px(7.0);
    let frame = div()
        .id(id)
        .w(px(width))
        .h(px(28.0))
        .px(px(8.0))
        .rounded(radius)
        .bg(well_bg(theme))
        .border_1()
        .border_color(hairline(theme))
        .flex()
        .items_center()
        .child(
            Input::new(input)
                .aria_label(label.to_owned())
                .appearance(false)
                .bordered(false)
                .h(px(24.0))
                .text_size(px(12.5))
                .text_color(color(theme.text)),
        );
    crate::text_field_chrome::field_frame(frame, input.clone(), radius, theme, theme.raised, true)
}

pub const NOT_ON_LINUX: &str = "Not on Linux yet";

pub fn hairline(theme: &Theme) -> Hsla {
    theme.interface_edge(if theme.dark { alpha(0xffffff, 0.09) } else { alpha(0x000000, 0.09) })
}

pub fn control_bg(theme: &Theme) -> Hsla {
    if theme.dark { alpha(0xffffff, 0.08) } else { alpha(0x000000, 0.06) }
}

/// [`control_bg`] as it is seen over `ground`.
pub(crate) fn control_ground(theme: &Theme, ground: u32) -> u32 {
    let fill = control_bg(theme);
    mix(ground, u32::from(fill.to_rgb()) >> 8, fill.a)
}

pub fn control_hover(theme: &Theme) -> Hsla {
    if theme.dark { alpha(0xffffff, 0.13) } else { alpha(0x000000, 0.11) }
}

pub fn section_heading(title: &str, top_gap: bool, theme: &Theme) -> Div {
    div()
        .when(top_gap, |d| d.mt(px(20.0)))
        .mb(px(8.0))
        .px(px(2.0))
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme.text))
        .child(title.to_owned())
}

pub fn section_heading_with_action(
    title: &str,
    suffix: Option<&str>,
    action: AnyElement,
    top_gap: bool,
    theme: &Theme,
) -> Div {
    div()
        .when(top_gap, |d| d.mt(px(20.0)))
        .mb(px(8.0))
        .px(px(2.0))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(theme.text))
                        .child(title.to_owned()),
                )
                .children(suffix.map(|s| div().text_size(px(12.0)).text_color(color(theme.muted)).child(s.to_owned()))),
        )
        .child(action)
}

pub fn footnote(text: &str, theme: &Theme) -> Div {
    div().mt(px(6.0)).px(px(12.0)).text_size(px(11.0)).text_color(color(theme.muted)).child(text.to_owned())
}

/// Groups rows inside a rounded card separated by inset hairline dividers.
pub fn card(theme: &Theme, rows: Vec<AnyElement>) -> Div {
    let mut box_div = div()
        .rounded(px(10.0))
        .bg(card_bg(theme))
        .border_1()
        .border_color(hairline(theme))
        .overflow_hidden()
        .flex()
        .flex_col();
    let total = rows.len();
    for (i, item) in rows.into_iter().enumerate() {
        box_div = box_div.child(item);
        if i + 1 < total {
            box_div = box_div.child(div().mx(px(14.0)).h(px(1.0)).bg(hairline(theme)));
        }
    }
    box_div
}

pub fn row(label: &str, subtitle: Option<&str>, right: impl IntoElement, theme: &Theme) -> Div {
    row_inner(None, label, subtitle.map(str::to_owned), right, theme)
}

pub(crate) fn value_row(label: &str, value: impl IntoElement, theme: &Theme) -> Div {
    row_frame()
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_size(px(13.0))
                .text_color(color(theme.text))
                .child(label.to_owned()),
        )
        .child(div().min_w_0().flex().items_center().child(value))
}

pub(super) fn shortcut_row(label: &str, note: Option<Div>, right: Div, theme: &Theme) -> Div {
    // The controls can take several lines. A server note always follows
    // the last line and has the full width of the row.
    div()
        .min_h(px(40.0))
        .flex()
        .flex_col()
        .px(px(14.0))
        .py(px(8.0))
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_x(px(12.0))
                .gap_y(px(4.0))
                .child(div().text_size(px(13.0)).text_color(color(theme.text)).child(label.to_owned()))
                .child(right),
        )
        .children(note.map(|note| note.text_size(px(11.0)).text_color(color(theme.muted))))
}

/// A row with an icon or badge in front of its label.
pub fn row_with_leading(
    leading: impl IntoElement,
    label: &str,
    subtitle: Option<&str>,
    right: impl IntoElement,
    theme: &Theme,
) -> Div {
    row_inner(Some(leading.into_any_element()), label, subtitle.map(str::to_owned), right, theme)
}

fn row_inner(
    leading: Option<AnyElement>,
    label: &str,
    subtitle: Option<impl IntoElement>,
    right: impl IntoElement,
    theme: &Theme,
) -> Div {
    row_frame()
        .child(
            div().flex_1().min_w_0().flex().items_center().gap(px(10.0)).children(leading).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().text_size(px(13.0)).text_color(color(theme.text)).child(label.to_owned()))
                    .children(subtitle.map(|s| div().text_size(px(11.0)).text_color(color(theme.muted)).child(s))),
            ),
        )
        .child(div().flex_shrink_0().flex().items_center().child(right))
}

fn row_frame() -> Div {
    div().min_h(px(40.0)).px(px(14.0)).py(px(8.0)).flex().items_center().justify_between().gap(px(12.0))
}

pub fn disclosure_row(
    id: impl Into<ElementId>,
    leading: Option<AnyElement>,
    label: &str,
    subtitle: Option<&str>,
    theme: &Theme,
    underlay: Option<AnyElement>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let hover = control_bg(theme);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .min_h(px(40.0))
        .px(px(14.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(on_click)
        .relative()
        .children(underlay)
        .child(
            div().flex_1().min_w_0().flex().items_center().gap(px(10.0)).children(leading).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().text_size(px(13.0)).text_color(color(theme.text)).child(label.to_owned()))
                    .children(
                        subtitle.map(|s| div().text_size(px(11.0)).text_color(color(theme.muted)).child(s.to_owned())),
                    ),
            ),
        )
        .child(compact(IconName::ChevronRight).text_color(color(theme.muted)))
}

pub fn toggle_switch(
    id: impl Into<ElementId>,
    label: &str,
    on: bool,
    theme: &Theme,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    toggle_switch_when(id, label, on, true, theme, on_toggle)
}

pub fn toggle_switch_when(
    id: impl Into<ElementId>,
    label: &str,
    on: bool,
    enabled: bool,
    theme: &Theme,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    let track = if on {
        color(theme.accent)
    } else if theme.dark {
        alpha(0xffffff, 0.16)
    } else {
        alpha(0x000000, 0.18)
    };
    let knob = if on { theme.on_accent() } else { color(0xffffff) };
    Control::new(
        switch_semantics(div().id(id), label, on)
            .w(px(36.0))
            .h(px(20.0))
            .p(px(2.0))
            .rounded_full()
            .bg(track)
            .flex()
            .items_center()
            .when(on, |d| d.justify_end())
            .when(!on, |d| d.justify_start())
            .cursor_pointer()
            .when(enabled, |d| d.on_click(on_toggle))
            .child(div().size(px(16.0)).rounded_full().bg(knob)),
        enabled,
    )
}

fn switch_semantics(element: Stateful<Div>, label: &str, on: bool) -> Stateful<Div> {
    element.role(Role::Switch).aria_label(label.to_owned()).aria_toggled(if on {
        Toggled::True
    } else {
        Toggled::False
    })
}

pub(super) fn segmented(
    id_prefix: &'static str,
    label: &str,
    options: &[(&str, bool)],
    theme: &Theme,
    focus: Option<&DetailFocus>,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    segments(
        id_prefix,
        label,
        options.iter().map(|&(option, selected)| (option, option.to_owned(), selected, None)),
        theme,
        focus,
        on_pick,
    )
}

pub(crate) fn segments<L: Into<SharedString>, E: IntoElement>(
    id_prefix: &'static str,
    label: &str,
    options: impl IntoIterator<Item = (L, E, bool, Option<&'static str>)>,
    theme: &Theme,
    focus: Option<&DetailFocus>,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_pick = std::rc::Rc::new(on_pick);
    let active_bg = color(theme.accent);
    let active_fg = theme.on_accent();
    let active_hover = Hsla { a: 0.6, ..active_fg };
    let idle_fg = color(theme.muted);
    let hover_bg = control_hover(theme);
    let mut track = div()
        .id(id_prefix)
        .role(Role::RadioGroup)
        .aria_label(label.to_owned())
        .p(px(3.0))
        .rounded(px(8.0))
        .bg(control_bg(theme))
        .border_1()
        .border_color(hairline(theme))
        .flex()
        .items_center()
        .gap(px(2.0));
    let options: Vec<_> = options.into_iter().collect();
    let count = options.len();
    let current = options.iter().position(|(_, _, selected, _)| *selected).unwrap_or(0);
    for (idx, (option, item, selected, key)) in options.into_iter().enumerate() {
        let cb = on_pick.clone();
        let arrow = on_pick.clone();
        let id = SharedString::from(match key {
            Some(key) => format!("{id_prefix}-{key}"),
            None => format!("{id_prefix}-{idx}"),
        });
        track = track.child(
            div()
                .id(id.clone())
                .role(Role::RadioButton)
                .aria_label(option)
                .aria_toggled(if selected { Toggled::True } else { Toggled::False })
                .px(px(9.0))
                .h(px(22.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(alpha(theme.accent, 0.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .cursor_pointer()
                .when(selected, |d| {
                    d.bg(active_bg)
                        .text_color(active_fg)
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(move |s| s.border_color(active_hover))
                })
                .when(!selected, |d| d.text_color(idle_fg).hover(move |s| s.bg(hover_bg)))
                .when_some(focus.filter(|_| idx == current), |d, focus| {
                    focus.track(d).on_key_down(move |ev, w, cx| {
                        if ev.keystroke.modifiers.modified() {
                            return;
                        }
                        let pick = match ev.keystroke.key.as_str() {
                            "left" | "up" => (idx + count - 1) % count,
                            "right" | "down" => (idx + 1) % count,
                            _ => return,
                        };
                        arrow(&pick, w, cx);
                        w.prevent_default();
                        cx.stop_propagation();
                    })
                })
                .on_click(move |_, w, cx| cb(&idx, w, cx))
                .child(item)
                .when(key.is_some(), |d| crate::bounds::watching(d, id)),
        );
    }
    track
}

pub fn button(
    id: impl Into<ElementId>,
    label: &str,
    style: ButtonStyle,
    enabled: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    button_inner(id, None, label, style, enabled, false, theme, on_click)
}

/// A button with an icon before its label.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &str,
    style: ButtonStyle,
    enabled: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    button_inner(id, Some(icon), label, style, enabled, false, theme, on_click)
}

pub fn dialog_button(
    id: impl Into<ElementId>,
    label: &str,
    style: ButtonStyle,
    enabled: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    button_inner(id, None, label, style, enabled, true, theme, on_click)
}

/// The label of a button tinted with `tone`, at rest and hovered, on any surface a button sits on.
fn tinted_ink(tone: u32, theme: &Theme) -> Hsla {
    let [rest, hovered] = [0.16, 0.24].map(|tint| surfaces(theme).map(|ground| mix(ground, tone, tint)));
    color(theme.legible(tone, [rest[0], rest[1], rest[2], rest[3], hovered[0], hovered[1], hovered[2], hovered[3]]))
}

/// What a control or a message in Settings can sit on. The last is a row as a search lands on it.
fn surfaces(theme: &Theme) -> [u32; 4] {
    let landed = mix(theme.raised, theme.accent, super::search_marks::MAX_ROW_TINT);
    [theme.chrome, theme.bg, theme.raised, landed]
}

/// An error message anywhere in Settings.
pub(crate) fn error_ink(theme: &Theme) -> Hsla {
    color(theme.legible(theme.danger, surfaces(theme)))
}

#[allow(clippy::too_many_arguments)]
fn button_inner(
    id: impl Into<ElementId>,
    icon: Option<IconName>,
    label: &str,
    style: ButtonStyle,
    enabled: bool,
    in_dialog: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    // Disabled buttons look alike, so a disabled primary doesn't read as an active choice.
    let (bg, fg, border, hover) = if !enabled {
        (control_bg(theme), color(theme.muted), hairline(theme), control_hover(theme))
    } else {
        match style {
            ButtonStyle::Neutral => (control_bg(theme), color(theme.text), hairline(theme), control_hover(theme)),
            ButtonStyle::Primary => {
                (color(theme.accent), theme.on_accent(), alpha(theme.accent, 0.8), alpha(theme.accent, 0.88))
            }
            ButtonStyle::Danger => (
                alpha(theme.danger, 0.16),
                tinted_ink(theme.danger, theme),
                alpha(theme.danger, 0.35),
                alpha(theme.danger, 0.24),
            ),
            ButtonStyle::Accent => (
                alpha(theme.accent, 0.16),
                tinted_ink(theme.accent, theme),
                alpha(theme.accent, 0.35),
                alpha(theme.accent, 0.24),
            ),
        }
    };
    let button = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .px(px(12.0))
        .h(px(26.0))
        .rounded(px(7.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(enabled && in_dialog, |d| d.focusable().tab_stop(true))
        .when(enabled, |d| d.cursor_pointer().hover(move |s| s.bg(hover)).on_click(on_click))
        .when(!enabled, |d| d.opacity(0.6))
        .children(icon.map(compact))
        .child(label.to_owned());
    Control::new(button, enabled)
}

fn picker_semantics(element: Stateful<Div>, label: &str, value: &str) -> Stateful<Div> {
    // AT-SPI Value only carries numbers. The description carries the visible
    // text there without replacing the control's name with the current value.
    element
        .role(Role::ComboBox)
        .aria_label(label.to_owned())
        .aria_value(value.to_owned())
        .aria_description(value.to_owned())
}

pub fn popup_trigger(
    id: impl Into<ElementId>,
    label: &str,
    value: &str,
    active: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let hover = control_hover(theme);
    let badge_bg = if active { color(theme.accent) } else { control_bg(theme) };
    let badge_fg = if active { theme.on_accent() } else { color(theme.muted) };
    picker_semantics(div().id(id), label, value)
        .aria_expanded(active)
        .px(px(8.0))
        .h(px(26.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .gap(px(7.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        // The window closes an open menu on any press; this press is the
        // trigger's own, so its click can close the menu rather than reopen it.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(div().text_size(px(13.0)).text_color(color(theme.text)).child(value.to_owned()))
        .child(
            div()
                .size(px(18.0))
                .rounded_full()
                .bg(badge_bg)
                .border_1()
                .border_color(hairline(theme))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .text_color(badge_fg)
                .child("↕"),
        )
}

pub(super) enum PopupInteraction {
    Hover(usize),
    Pick(usize),
}

pub(super) fn popup_entries(items: &[(&str, bool)]) -> Vec<Entry<usize>> {
    items
        .iter()
        .enumerate()
        .map(|(index, &(label, checked))| Entry::item(label.to_owned(), index).checked(checked))
        .collect()
}

pub(super) fn popup_menu(
    id_prefix: &'static str,
    entries: &[Entry<usize>],
    cursor: Option<(&FocusHandle, Option<usize>, &ScrollHandle)>,
    theme: &Theme,
    interact: impl Fn(&PopupInteraction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let interact = std::rc::Rc::new(interact);
    let hover_bg = color(theme.accent);
    let hover_fg = theme.on_accent();
    let mut inner = menu_card(theme);
    let radio = cursor.is_some();
    for (idx, entry) in entries.iter().enumerate() {
        let Entry::Item(item) = entry else { continue };
        let hot = item.enabled && cursor.is_some_and(|(_, selected, _)| selected == Some(idx));
        let hover = interact.clone();
        let pick = interact.clone();
        let row = menu_row(SharedString::from(format!("{id_prefix}-item-{idx}")))
            .flex_shrink_0()
            .role(if radio { Role::MenuItemRadio } else { Role::MenuItem })
            .aria_label(item.label.clone())
            .when(radio, |d| d.aria_toggled(if item.checked { Toggled::True } else { Toggled::False }))
            .text_color(color(if item.enabled { theme.text } else { theme.faint }))
            .when(hot, |d| d.bg(hover_bg).text_color(hover_fg).aria_active_descendant())
            .when(item.enabled, |d| {
                d.cursor_pointer()
                    .when(radio, |d| d.on_mouse_move(move |_, w, cx| hover(&PopupInteraction::Hover(idx), w, cx)))
                    .when(!radio, |d| d.hover(move |s| s.bg(hover_bg).text_color(hover_fg)))
                    .on_click(move |_, w, cx| pick(&PopupInteraction::Pick(idx), w, cx))
            })
            .child(div().w(px(16.0)).when(item.checked, |d| d.child(compact(IconName::Check))))
            .child(item.label.clone());
        inner = inner.child(Control::new(row, item.enabled));
    }
    if let Some((focus, _, scroll)) = cursor {
        // The menu is painted separately from its trigger, so it owns the active descendant.
        inner
            .id(id_prefix)
            .role(Role::Menu)
            .track_focus(focus)
            .when(entries.len() > 10, |d| d.max_h(px(288.0)).overflow_y_scroll().track_scroll(scroll))
            .map(|d| crate::kinetic::list(d, scroll))
            .into_any_element()
    } else {
        inner.into_any_element()
    }
}

/// A menu of actions in the dropdowns' look, with greyed rows, separators,
/// and a destructive row drawn in the danger color. The highlight is
/// `selected`, which the pointer and the arrow keys move alike, so it is
/// painted from that rather than from hover.
pub fn action_menu<A>(
    id_prefix: &'static str,
    entries: &[Entry<A>],
    selected: Option<usize>,
    theme: &Theme,
    on_hover: impl Fn(&usize, &mut Window, &mut App) + 'static,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> Div {
    let on_hover = std::rc::Rc::new(on_hover);
    let on_pick = std::rc::Rc::new(on_pick);
    let mut inner = menu_card(theme);
    for (idx, entry) in entries.iter().enumerate() {
        let Entry::Item(item) = entry else {
            inner = inner.child(popover::separator(theme));
            continue;
        };
        let hot = item.enabled && selected == Some(idx);
        let (bg, ink) = match (item.enabled, hot, item.danger) {
            (false, _, _) => (None, color(theme.faint)),
            (true, true, true) => (Some(color(theme.danger)), Theme::on_color(theme.danger)),
            (true, true, false) => (Some(color(theme.accent)), theme.on_accent()),
            (true, false, true) => (None, color(theme.legible(theme.danger, [theme.raised]))),
            (true, false, false) => (None, color(theme.text)),
        };
        let row = menu_row(SharedString::from(format!("{id_prefix}-item-{idx}")))
            .role(Role::MenuItem)
            .aria_label(item.label.clone())
            .px(px(10.0))
            .text_color(ink)
            .when_some(bg, |d, bg| d.bg(bg))
            .child(div().min_w_0().truncate().child(item.label.clone()));
        let row = if item.enabled {
            let hover = on_hover.clone();
            let pick = on_pick.clone();
            row.cursor_pointer()
                .on_mouse_move(move |_, w, cx| hover(&idx, w, cx))
                .on_click(move |_, w, cx| pick(&idx, w, cx))
        } else {
            row
        };
        inner = inner.child(Control::new(row, item.enabled));
    }
    inner
}

fn menu_card(theme: &Theme) -> Div {
    popover::card(theme, 1.0).p(px(4.0)).min_w(px(180.0)).flex().flex_col().gap(px(2.0))
}

fn menu_row(id: SharedString) -> Stateful<Div> {
    div().id(id).h(px(26.0)).px(px(8.0)).rounded(px(6.0)).flex().items_center().gap(px(8.0)).text_size(px(12.5))
}

/// An icon button that opens a row's menu of further actions. It stays lit
/// while its menu is open, which says which row the menu belongs to.
pub fn more_button(
    id: impl Into<ElementId>,
    label: &str,
    open: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let hover = control_hover(theme);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .aria_expanded(open)
        .flex_shrink_0()
        .size(px(26.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .text_color(color(if open { theme.text } else { theme.muted }))
        .when(open, |d| d.bg(control_hover(theme)))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        // As with a popup trigger, the press is the button's own, so its
        // click can close the menu rather than reopen it.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(compact(IconName::Ellipsis))
}

/// A popup trigger with its menu, when open, hanging below it with their
/// right edges lined up. The menu floats over the page rather than taking
/// room in the card, and draws above everything, past the card's clipping.
/// The anchor is laid out as an absolute child of a right-aligned box, which
/// puts its origin at the menu's left edge, hence `TopLeft`.
pub fn dropdown(trigger: impl IntoElement, menu: Option<AnyElement>) -> Div {
    div().flex().flex_col().items_end().child(trigger).children(menu.map(|menu| {
        // A zero-height box after the trigger, right-aligned like it, places
        // the anchor at the trigger's bottom. An absolute child of the column
        // itself would sit at the column's top, over the trigger.
        div()
            .w_full()
            .h(px(0.0))
            .flex()
            .flex_col()
            .items_end()
            .child(
                deferred(
                    anchored().anchor(Anchor::TopLeft).snap_to_window_with_margin(px(8.0)).child(
                        div()
                            .mt(px(4.0))
                            .occlude()
                            // A press inside the menu is the menu's: the window's
                            // close-on-press would otherwise remove the item before
                            // its click lands.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(menu),
                    ),
                )
                .with_priority(1),
            )
            .into_any_element()
    }))
}

/// A button `trigger_h` tall with its menu, when open, hanging below it
/// with their right edges lined up, or standing above it where the window
/// has no room below. A dropdown's menu would slide up over its trigger
/// instead, hiding which button opened it.
pub fn pull_down(trigger: impl IntoElement, trigger_h: f32, menu: Option<AnyElement>) -> Div {
    div().relative().child(trigger).children(menu.map(|menu| {
        // GPUI flips a menu around its anchor point but adds the offset only
        // when it doesn't flip. Anchored at the trigger's top and offset by
        // its height, the menu opens at the trigger's bottom, and a flip
        // stands it on the trigger's top.
        div()
            .absolute()
            .top_0()
            .right_0()
            .child(
                deferred(anchored().anchor(Anchor::TopRight).offset(point(px(0.0), px(trigger_h))).child(
                    div().py(px(4.0)).occlude().on_any_mouse_down(|_, _, cx| cx.stop_propagation()).child(menu),
                ))
                .with_priority(1),
            )
            .into_any_element()
    }))
}

/// A menu opened by a right click, at `at` in window coordinates. Like a
/// dropdown's, it draws above everything and stays inside the window, but
/// where it would spill past an edge it opens on the pointer's other side,
/// as the terminal's menu does, rather than sliding under the pointer.
pub fn pointer_menu(at: Point<Pixels>, menu: AnyElement) -> AnyElement {
    deferred(
        anchored().position(at).child(div().occlude().on_any_mouse_down(|_, _, cx| cx.stop_propagation()).child(menu)),
    )
    .with_priority(1)
    .into_any_element()
}

/// A tooltip showing `text` in full.
pub fn text_tooltip(text: SharedString, theme: &Theme) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (ink, theme) = (color(theme.text), theme.clone());
    move |_, cx| {
        let tip = TextTooltip { text: text.clone(), ink, theme: theme.clone() };
        cx.new(|_| tip).into()
    }
}

struct TextTooltip {
    text: SharedString,
    ink: Hsla,
    theme: Theme,
}

impl Render for TextTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // GPUI puts a tooltip's corner a pixel from the pointer; the margins
        // keep the cursor off its text.
        popover::card(&self.theme, 1.0)
            .ml(px(10.0))
            .mt(px(14.0))
            .max_w(px(520.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(7.0))
            .text_size(px(12.0))
            .text_color(self.ink)
            .child(self.text.clone())
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn stepper(
    id_prefix: &'static str,
    label: &str,
    value_text: String,
    unit: &str,
    can_dec: bool,
    can_inc: bool,
    theme: &Theme,
    focus: Option<&DetailFocus>,
    on_dec: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_inc: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    stepper_with(
        id_prefix,
        label,
        value_text,
        unit,
        IconName::Minus,
        IconName::Plus,
        can_dec,
        can_inc,
        theme,
        focus,
        on_dec,
        on_inc,
    )
}

/// A stepper whose buttons carry arrows rather than minus and plus, for a
/// row that steps two sizes side by side: one across, one down.
#[allow(clippy::too_many_arguments)]
pub(super) fn stepper_with(
    id_prefix: &'static str,
    label: &str,
    value_text: String,
    unit: &str,
    dec_glyph: IconName,
    inc_glyph: IconName,
    can_dec: bool,
    can_inc: bool,
    theme: &Theme,
    focus: Option<&DetailFocus>,
    on_dec: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_inc: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    let hover = control_hover(theme);
    let (on_dec, on_inc) = (std::rc::Rc::new(on_dec), std::rc::Rc::new(on_inc));
    let (dec, inc) = (on_dec.clone(), on_inc.clone());
    let step_btn = |suffix: &'static str, glyph: IconName, enabled: bool| {
        let symbol = match glyph {
            IconName::ArrowLeft => "←",
            IconName::ArrowRight => "→",
            IconName::ArrowUp => "↑",
            IconName::ArrowDown => "↓",
            IconName::Minus => "−",
            _ => "+",
        };
        div()
            .id(SharedString::from(format!("{id_prefix}-{suffix}")))
            .debug_selector(|| format!("{id_prefix}-{suffix}"))
            .role(Role::Button)
            .aria_label(format!("{label} {symbol}"))
            .w(px(24.0))
            .h(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .text_color(color(if enabled { theme.text } else { theme.faint }))
            .when(enabled, |d| d.cursor_pointer().hover(move |s| s.bg(hover)))
            .child(compact(glyph))
    };
    let shown = if unit.is_empty() { value_text.clone() } else { format!("{value_text} {unit}") };
    let stepper = div()
        .id(id_prefix)
        .role(Role::SpinButton)
        .aria_label(label.to_owned())
        .aria_value(shown.clone())
        .aria_description(shown)
        .when_some(value_text.parse::<f64>().ok(), |d, value| d.aria_numeric_value(value))
        .when_some(focus.filter(|_| can_dec || can_inc), |d, focus| {
            // The vertical pair puts increase first (Up, then Down).
            let reversed = dec_glyph == IconName::ArrowUp;
            let (lower, raise) = if reversed { (can_inc, can_dec) } else { (can_dec, can_inc) };
            super::search_marks::keyboard_adjustment(d, focus, lower, raise, move |increment, w, cx| {
                let event = ClickEvent::Keyboard(KeyboardClickEvent {
                    button: KeyboardButton::Enter,
                    bounds: Bounds::default(),
                });
                if increment != reversed {
                    on_inc(&event, w, cx);
                } else {
                    on_dec(&event, w, cx);
                }
            })
        })
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .h(px(26.0))
                .rounded(px(7.0))
                .bg(control_bg(theme))
                .border_1()
                .border_color(hairline(theme))
                .overflow_hidden()
                .flex()
                .items_center()
                .child(Control::new(
                    step_btn("dec", dec_glyph, can_dec).when(can_dec, |d| d.on_click(move |e, w, cx| dec(e, w, cx))),
                    can_dec,
                ))
                .child(
                    div()
                        .min_w(px(36.0))
                        .px(px(6.0))
                        .h_full()
                        .border_l_1()
                        .border_r_1()
                        .border_color(hairline(theme))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(color(theme.text))
                        .child(value_text),
                )
                .child(Control::new(
                    step_btn("inc", inc_glyph, can_inc).when(can_inc, |d| d.on_click(move |e, w, cx| inc(e, w, cx))),
                    can_inc,
                )),
        )
        .when(!unit.is_empty(), |d| {
            d.child(
                div()
                    .debug_selector(|| format!("{id_prefix}-unit"))
                    .text_size(px(12.0))
                    .text_color(color(theme.muted))
                    .child(unit.to_owned()),
            )
        });
    Control::new(stepper, can_dec || can_inc)
}

/// The sizes a Settings tile comes in. A tile is half again as wide as its
/// glyph, so the margin round the glyph is a whole, even number of pixels
/// and the glyph is centred on the pixel grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileSize {
    /// 24 px, in the sidebar and search results.
    Small,
    /// 30 px, leading a card, a host's row or a sheet.
    Large,
}

impl TileSize {
    pub const fn grid(self) -> Grid {
        match self {
            Self::Small => Grid::Px16,
            Self::Large => Grid::Px20,
        }
    }

    /// The side the glyph is drawn at.
    pub const fn mark(self) -> f32 {
        self.grid().side()
    }

    pub const fn side(self) -> f32 {
        self.mark() * 1.5
    }
}

/// A paused or unavailable thing's tile: the system palette's grey, which
/// reads as switched off where fading the colour reads as a rendering fault.
pub const OFF_TILE: u32 = 0x8e8e93;

pub fn letter_tile(bg: u32, letter: &str, icons: &IconFinish) -> Div {
    tile(bg, TileSize::Small, Finish::Tint, icons, || letter.to_owned())
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
}

fn glyph_mark(glyph: Glyph, size: TileSize) -> Icon {
    glyphs::icon(glyph, size.grid()).with_size(px(size.mark()))
}

pub fn symbol_tile(bg: u32, glyph: Glyph, size: TileSize, icons: &IconFinish) -> Div {
    tile(bg, size, Finish::Tint, icons, || glyph_mark(glyph, size))
}

pub fn section_tile(section: Section, icons: &IconFinish) -> Div {
    section_tile_sized(section, TileSize::Small, icons)
}

pub fn section_tile_sized(section: Section, size: TileSize, icons: &IconFinish) -> Div {
    let finish = match section {
        Section::Terminal => Finish::Prompt,
        Section::Themes => Finish::Spectrum,
        _ => Finish::Tint,
    };
    tile(section.icon_bg(), size, finish, icons, || glyph_mark(section.glyph(), size))
}

/// The icon style the workspace windows use, for windows that keep no
/// settings of their own, such as Rex Diagnostics.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct IconStyleNow(pub crate::settings::IconStyle);

impl Global for IconStyleNow {}

pub fn set_icon_style(style: crate::settings::IconStyle, cx: &mut App) {
    if cx.try_global::<IconStyleNow>().is_none_or(|now| now.0 != style) {
        cx.set_global(IconStyleNow(style));
    }
}

pub fn disabled_subtitle(subtitle: Option<&str>) -> String {
    match subtitle {
        Some(s) if !s.is_empty() => format!("{s} · {NOT_ON_LINUX}"),
        _ => NOT_ON_LINUX.to_owned(),
    }
}

pub fn disabled_row(label: &str, subtitle: Option<&str>, right: impl IntoElement, theme: &Theme) -> Div {
    let sub = disabled_subtitle(subtitle);
    div().opacity(0.48).child(row(label, Some(&sub), right, theme))
}

pub fn disabled_switch(id: &'static str, label: &str, on: bool, theme: &Theme) -> Control {
    let track = if on {
        alpha(theme.muted, 0.35)
    } else if theme.dark {
        alpha(0xffffff, 0.12)
    } else {
        alpha(0x000000, 0.12)
    };
    let element = switch_semantics(div().id(id), label, on)
        .aria_description(NOT_ON_LINUX)
        .w(px(36.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded_full()
        .bg(track)
        .flex()
        .items_center()
        .when(on, |d| d.justify_end())
        .when(!on, |d| d.justify_start())
        .child(div().size(px(16.0)).rounded_full().bg(color(0xffffff)));
    Control::new(element, false)
}

pub fn disabled_text_field(
    id: &'static str,
    label: &str,
    value: &str,
    placeholder: &str,
    width: f32,
    theme: &Theme,
) -> Control {
    let shown = if value.is_empty() { placeholder } else { value };
    let ink = if value.is_empty() { theme.faint } else { theme.muted };
    let element = div()
        .id(id)
        .role(Role::TextInput)
        .aria_label(label.to_owned())
        .aria_description(NOT_ON_LINUX)
        .aria_value(value.to_owned())
        .aria_placeholder(placeholder.to_owned())
        .w(px(width))
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(7.0))
        .bg(well_bg(theme))
        .border_1()
        .border_color(hairline(theme))
        .flex()
        .items_center()
        .child(div().w_full().truncate().text_size(px(12.5)).text_color(color(ink)).child(shown.to_owned()));
    Control::new(element, false)
}

pub fn disabled_button(id: impl Into<ElementId>, label: &str, theme: &Theme) -> Control {
    let element = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .aria_description(NOT_ON_LINUX)
        .px(px(12.0))
        .h(px(26.0))
        .rounded(px(7.0))
        .bg(control_bg(theme))
        .border_1()
        .border_color(hairline(theme))
        .opacity(0.6)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(theme.muted))
        .child(label.to_owned());
    Control::new(element, false)
}

/// A pop-up whose value can't be changed here, drawn as its trigger would be.
pub fn disabled_popup(id: &'static str, label: &str, value: &str, theme: &Theme) -> Control {
    let element = picker_semantics(div().id(id), label, value)
        .aria_description(format!("{value} · {NOT_ON_LINUX}"))
        .px(px(8.0))
        .h(px(26.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .gap(px(7.0))
        .child(div().text_size(px(13.0)).text_color(color(theme.text)).child(value.to_owned()))
        .child(
            div()
                .size(px(18.0))
                .rounded_full()
                .bg(control_bg(theme))
                .border_1()
                .border_color(hairline(theme))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .text_color(color(theme.muted))
                .child("↕"),
        );
    Control::new(element, false)
}

/// A slider over `count` evenly spaced stops, a tick under each, its thumb
/// on `selected`, and `value` at its right. Pressing the track picks the
/// stop under the pointer, and dragging picks each stop it crosses.
#[allow(clippy::too_many_arguments)]
pub(super) fn slider(
    id_prefix: &'static str,
    label: &str,
    count: usize,
    selected: usize,
    value: &str,
    theme: &Theme,
    focus: Option<&DetailFocus>,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> Div {
    const W: f32 = 180.0;
    const H: f32 = 18.0;
    const INSET: f32 = 6.0;
    let count = count.max(2);
    let selected = selected.min(count - 1);
    let step = (W - INSET * 2.0) / (count - 1) as f32;
    let at = |i: usize| INSET + step * i as f32;
    let on_pick = std::rc::Rc::new(on_pick);
    let mut track = div()
        .id(id_prefix)
        .role(Role::Slider)
        .aria_label(label.to_owned())
        .aria_value(value.to_owned())
        .aria_description(value.to_owned())
        .aria_numeric_value(selected as f64)
        .aria_min_numeric_value(0.0)
        .aria_max_numeric_value((count - 1) as f64)
        .aria_numeric_value_step(1.0)
        .when_some(focus, |d, focus| {
            let pick = on_pick.clone();
            super::search_marks::keyboard_adjustment(d, focus, selected > 0, selected < count - 1, move |inc, w, cx| {
                let next = if inc { selected + 1 } else { selected - 1 };
                pick(&next, w, cx);
            })
        })
        .on_a11y_action(AccessibleAction::SetValue, {
            let on_pick = on_pick.clone();
            move |data, window, cx| {
                if let Some(accesskit::ActionData::NumericValue(value)) = data
                    && value.is_finite()
                    && *value >= 0.0
                    && *value <= (count - 1) as f64
                {
                    on_pick(&(value.round() as usize), window, cx);
                }
            }
        })
        .relative()
        .w(px(W))
        .h(px(H))
        .flex_shrink_0()
        .child(
            div()
                .absolute()
                .left(px(INSET))
                .right(px(INSET))
                .top(px(H / 2.0 - 2.0))
                .h(px(4.0))
                .rounded_full()
                .bg(alpha(theme.text, 0.16)),
        )
        .child(
            div()
                .absolute()
                .left(px(INSET))
                .top(px(H / 2.0 - 2.0))
                .w(px(at(selected) - INSET))
                .h(px(4.0))
                .rounded_full()
                .bg(color(theme.accent)),
        );
    for i in 0..count {
        let click = on_pick.clone();
        let moved = on_pick.clone();
        let left = if i == 0 { 0.0 } else { at(i) - step / 2.0 };
        let right = if i + 1 == count { W } else { at(i) + step / 2.0 };
        let id = SharedString::from(format!("{id_prefix}-stop-{i}"));
        track = track.child(
            div()
                .id(id.clone())
                .absolute()
                .left(px(left))
                .top_0()
                .w(px(right - left))
                .h_full()
                .cursor_pointer()
                .on_click(move |_, w, cx| click(&i, w, cx))
                .on_mouse_move(move |ev: &MouseMoveEvent, w, cx| {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        moved(&i, w, cx);
                    }
                })
                .child(
                    div()
                        .absolute()
                        .left(px(at(i) - left - 0.5))
                        .top(px(H - 4.0))
                        .w(px(1.0))
                        .h(px(3.0))
                        .bg(alpha(theme.text, if i == selected { 0.55 } else { 0.3 })),
                )
                .map(|d| crate::bounds::watching(d, id)),
        );
    }
    track = track.child(
        div()
            .absolute()
            .left(px(at(selected) - 6.0))
            .top(px(H / 2.0 - 6.0))
            .size(px(12.0))
            .rounded_full()
            .bg(color(theme.raised))
            .border_1()
            .border_color(alpha(theme.text, 0.3)),
    );
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(track)
        .child(div().text_size(px(12.0)).text_color(color(theme.muted)).child(value.to_owned()))
}

/// The hover group shared by a picture tile and its ring.
pub(crate) const TILE_GROUP: &str = "kit-picture-tile";

/// Keep the accent ring visible on hover when the tile is selected.
pub(crate) fn picture_ring(selected: bool, theme: &Theme) -> Div {
    let hover = control_hover(theme);
    div()
        .p(px(2.5))
        .rounded(px(12.0))
        .border_2()
        .border_color(if selected { color(theme.accent) } else { alpha(theme.chrome, 0.0) })
        .group_hover(TILE_GROUP, move |s| if selected { s.bg(hover) } else { s.border_color(hover) })
}

/// Rex Beta miniature theme preview card (`112 × 88px` card + label underneath).
/// Width of a theme tile, which the strips' scroll offsets depend on.
pub const THEME_TILE_W: f32 = 118.0;

pub fn theme_thumbnail(
    id: impl Into<ElementId>,
    preview: &Theme,
    label: &str,
    selected: bool,
    ui_theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    hinted_theme_thumbnail(id, preview, label, None, selected, ui_theme, on_click)
}

/// `hint` tells the theme from another that reads the same.
pub(crate) fn hinted_theme_thumbnail(
    id: impl Into<ElementId>,
    preview: &Theme,
    label: &str,
    hint: Option<&'static str>,
    selected: bool,
    ui_theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let card_border = if preview.dark { alpha(0xffffff, 0.12) } else { alpha(0x000000, 0.14) };
    let inner_panel = mix(preview.bg, preview.fg, 0.07);
    let mut dots = div().flex().items_center().justify_center().pt(px(6.0));
    for (i, c) in preview.ansi.iter().take(8).enumerate() {
        dots = dots.child(
            div()
                .when(i > 0, |d| d.ml(px(-3.0)))
                .size(px(13.0))
                .rounded_full()
                .bg(color(*c))
                .border_1()
                .border_color(color(preview.bg)),
        );
    }
    div()
        .id(id)
        .group(TILE_GROUP)
        .role(Role::RadioButton)
        .aria_label(hint.map_or_else(|| label.to_owned(), |hint| format!("{label}, {hint}")))
        .aria_toggled(if selected { Toggled::True } else { Toggled::False })
        .cursor_pointer()
        .on_click(on_click)
        .w(px(THEME_TILE_W))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(5.0))
        .child(
            picture_ring(selected, ui_theme).child(
                div()
                    .w(px(110.0))
                    .h(px(84.0))
                    .p(px(8.0))
                    .rounded(px(9.5))
                    .bg(color(preview.bg))
                    .border_1()
                    .border_color(card_border)
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .h(px(42.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .bg(color(inner_panel))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(19.0))
                                    .font_weight(FontWeight::LIGHT)
                                    .text_color(color(preview.fg))
                                    .child("Aa"),
                            )
                            .child(
                                div()
                                    .px(px(5.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(color(preview.selection))
                                    .text_size(px(11.0))
                                    .text_color(Theme::on_color(preview.selection))
                                    .child("~/"),
                            )
                            .child(
                                div()
                                    .w(px(10.0))
                                    .h(px(24.0))
                                    .rounded(px(4.0))
                                    .bg(color(preview.cursor))
                                    .flex()
                                    .items_end()
                                    .justify_center()
                                    .pb(px(2.0))
                                    .text_size(px(9.0))
                                    .text_color(Theme::on_color(preview.cursor))
                                    .child("_"),
                            ),
                    )
                    .child(dots),
            ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .justify_center()
                .gap(px(4.0))
                .text_size(px(11.0))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_center()
                        .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD).text_color(color(ui_theme.text)))
                        .when(!selected, |d| d.text_color(color(ui_theme.muted)))
                        .child(label.to_owned()),
                )
                .children(hint.map(|hint| div().flex_none().text_color(color(ui_theme.muted)).child(hint))),
        )
}

pub(super) fn modal_backdrop(id: &'static str, radii: Corners<Pixels>) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .rounded_tl(radii.top_left)
        .rounded_tr(radii.top_right)
        .rounded_br(radii.bottom_right)
        .rounded_bl(radii.bottom_left)
        .bg(alpha(0x000000, 0.45))
        .flex()
        .items_center()
        .justify_center()
        .occlude()
}

#[allow(clippy::too_many_arguments)]
pub fn modal_sheet(
    id: &'static str,
    decorations: Decorations,
    icon_bg: u32,
    symbol: Glyph,
    title: &str,
    subtitle: Option<&str>,
    focus: &FocusHandle,
    body: AnyElement,
    footer: AnyElement,
    theme: &Theme,
    icons: &IconFinish,
    on_close: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    modal_backdrop(id, frame_content_radii(decorations)).on_mouse_down(MouseButton::Left, on_close).child(
        div()
            .id("settings-modal-card")
            .role(Role::Dialog)
            .aria_label(title.to_owned())
            .when_some(subtitle, |d, subtitle| d.aria_description(subtitle.to_owned()))
            .track_focus(focus)
            .w(px(460.0))
            .max_w(px(520.0))
            .rounded(px(14.0))
            .bg(card_bg(theme))
            .border_1()
            .border_color(hairline(theme))
            .shadow(vec![BoxShadow {
                color: alpha(0x000000, 0.48),
                offset: point(px(0.0), px(16.0)),
                blur_radius: px(40.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .flex()
            .flex_col()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .p(px(18.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(symbol_tile(icon_bg, symbol, TileSize::Large, icons))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color(theme.text))
                                    .child(title.to_owned()),
                            )
                            .when_some(subtitle.filter(|s| !s.is_empty()), |d, subtitle| {
                                d.child(
                                    div().text_size(px(12.0)).text_color(color(theme.muted)).child(subtitle.to_owned()),
                                )
                            }),
                    ),
            )
            .child(div().h(px(1.0)).bg(hairline(theme)))
            .child(div().p(px(18.0)).flex().flex_col().gap(px(12.0)).child(body))
            .child(div().h(px(1.0)).bg(hairline(theme)))
            .child(div().px(px(18.0)).py(px(12.0)).flex().items_center().justify_end().gap(px(8.0)).child(footer)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node_of(element: impl Element) -> accesskit::Node {
        let mut node = accesskit::Node::new(element.a11y_role().expect("control exports a role"));
        element.write_a11y_info(&mut node);
        assert!(node.label().is_some_and(|label| !label.trim().is_empty()));
        node
    }

    #[::core::prelude::v1::test]
    fn settings_controls_export_label_state_and_value() {
        let theme = Theme::kiln();
        let live = node_of(toggle_switch("live", "Remote Control", false, &theme, |_, _, _| {}));
        assert_eq!(live.role(), Role::Switch);
        assert_eq!(live.label(), Some("Remote Control"));
        assert_eq!(live.toggled(), Some(Toggled::False));
        assert!(live.supports_action(AccessibleAction::Click));

        let unavailable = node_of(disabled_switch("sharing", "Hide during screen sharing", true, &theme));
        assert_eq!(unavailable.toggled(), Some(Toggled::True));
        assert_eq!(unavailable.description(), Some(NOT_ON_LINUX));
        assert!(unavailable.is_disabled());
        assert!(!unavailable.supports_action(AccessibleAction::Click));

        let picker = node_of(popup_trigger("picker", "Cursor style", "Block", false, &theme, |_, _, _| {}));
        assert_eq!(picker.role(), Role::ComboBox);
        assert_eq!(picker.label(), Some("Cursor style"));
        assert_eq!(picker.value(), Some("Block"));
        assert_eq!(picker.description(), Some("Block"));

        let button = node_of(dialog_button("reset", "Reset All", ButtonStyle::Danger, false, &theme, |_, _, _| {}));
        assert_eq!(button.role(), Role::Button);
        assert!(button.is_disabled());
        assert!(!button.supports_action(AccessibleAction::Click));
    }

    #[::core::prelude::v1::test]
    fn every_tile_centres_its_glyph_on_whole_pixels() {
        for size in [TileSize::Small, TileSize::Large] {
            let margin = size.side() - size.mark();
            assert_eq!(size.side().fract(), 0.0, "{size:?}");
            assert_eq!(margin % 2.0, 0.0, "{size:?} leaves a margin of {margin}");
        }
    }
}
