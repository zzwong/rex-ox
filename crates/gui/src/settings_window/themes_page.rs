//! Settings > Themes: the theme strips and the geometry onboarding reuses.

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle},
    theme_actions::{ThemeTile, ThemeTiles, theme_strip_stop},
};
use crate::{
    theme::{Theme, color},
    themes::mix,
};

pub(crate) const STRIP_TILE_GAP: f32 = 8.0;
pub(crate) const STRIP_GROUP_GAP: f32 = 10.0;
pub(crate) const STRIP_HAIRLINE_W: f32 = 1.0;
pub(super) const STRIP_PADDING: f32 = 14.0;
const STRIP_TILE_STEP: f32 = kit::THEME_TILE_W + STRIP_TILE_GAP;
const STRIP_GROUP_STEP: f32 = 2.0 * STRIP_GROUP_GAP + STRIP_HAIRLINE_W;

pub(crate) struct StripGroup<'a> {
    pub label: &'static str,
    pub tiles: Vec<&'a Theme>,
    pub x: f32,
}

pub(crate) fn strip_groups(list: &[Theme], is_custom: impl Fn(&str) -> bool) -> impl Iterator<Item = StripGroup<'_>> {
    let (default, rest) = list.split_at(list.len().min(1));
    // The catalog sorts by directory, not by whether each filename is valid for a custom theme.
    let (custom, built_in): (Vec<_>, Vec<_>) = rest.iter().partition(|t| is_custom(&t.name));
    [("Custom", custom), ("Default", default.iter().collect()), ("Built-in", built_in)]
        .into_iter()
        .filter(|(_, tiles)| !tiles.is_empty())
        .scan(0.0, |x, (label, tiles)| {
            let group = StripGroup { label, tiles, x: *x };
            *x += kit::THEME_TILE_W + (group.tiles.len() - 1) as f32 * STRIP_TILE_STEP + STRIP_GROUP_STEP;
            Some(group)
        })
}

/// A tile's distance from the left edge, including group dividers and gaps.
pub(crate) fn strip_offset_by(list: &[Theme], selected: &str, is_custom: impl Fn(&str) -> bool) -> f32 {
    catalog_tile_offset(list, selected, is_custom).unwrap_or(0.0)
}

pub(super) fn settings_strip_offset(
    list: &[Theme],
    name: Option<&str>,
    tiles: &ThemeTiles<'_>,
    is_custom: impl Fn(&str) -> bool,
) -> f32 {
    let mut lead = if tiles.follows() { kit::THEME_TILE_W + STRIP_GROUP_GAP } else { 0.0 };
    if tiles.unlisted.is_some() {
        if tiles.unlisted == name {
            return lead;
        }
        lead += kit::THEME_TILE_W + STRIP_GROUP_STEP;
    }
    name.and_then(|name| catalog_tile_offset(list, name, is_custom)).map_or(0.0, |offset| lead + offset)
}

fn catalog_tile_offset(list: &[Theme], name: &str, is_custom: impl Fn(&str) -> bool) -> Option<f32> {
    strip_groups(list, is_custom)
        .find_map(|group| group.tiles.iter().position(|t| t.name == name).map(|i| group.x + i as f32 * STRIP_TILE_STEP))
}

impl SettingsWindow {
    pub fn render_themes_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let palettes = crate::desktop_theme::snapshot();
        let active_is_dark = self.data.effective_dark(self.system_dark);

        let build_strip = |strip_id: &'static str,
                           list: &[Theme],
                           dark: bool,
                           handle: &ScrollHandle,
                           cx: &mut Context<Self>| {
            let mark = if dark { "Dark Mode" } else { "Light Mode" };
            let unlisted = self.unlisted_choice(dark);
            let current = unlisted.iter().map(|choice| StripGroup { label: "Current", tiles: vec![choice], x: 0.0 });
            let groups = current.chain(strip_groups(list, |name| self.custom_themes.contains(name)));
            let tiles = self.theme_tiles(dark);
            let selected = tiles.selected;
            let cursor = self.theme_tile_cursor[usize::from(dark)].as_ref();
            let tab_stop =
                tiles.shown.get(theme_strip_stop(&tiles.shown, cursor, selected)).copied().unwrap_or(selected);
            let focus_tile = |tile: Stateful<Div>, is_tab_stop, cx: &mut Context<Self>| {
                tile.when(is_tab_stop, |tile| {
                    let focus = self.primary_focus(mark, strip_id, cx);
                    let focus_bg = kit::control_hover(theme);
                    focus.track(tile).focus_visible(move |s| s.rounded(px(8.0)).bg(focus_bg)).on_key_down(cx.listener(
                        move |sw, ev: &KeyDownEvent, w, cx| {
                            if !ev.keystroke.modifiers.modified() && sw.move_theme_tile(dark, &ev.keystroke.key, cx) {
                                w.prevent_default();
                                cx.stop_propagation();
                            }
                        },
                    ))
                })
            };
            let tile_group = |group: StripGroup<'_>, cx: &mut Context<Self>| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child(group.label))
                    .child(div().flex().items_start().gap(px(STRIP_TILE_GAP)).children(group.tiles.iter().map(|t| {
                        let choice = ThemeTile::Named(t.name.as_str());
                        let tile = self.theme_tile(
                            SharedString::from(format!("{strip_id}-{}", t.name)),
                            t,
                            dark,
                            choice == selected,
                            theme,
                            cx,
                        );
                        focus_tile(tile, choice == tab_stop, cx)
                    })))
            };
            const FOLLOW_LABEL: &str = "Following Ghostty";
            let followed = tiles.follows().then(|| {
                let slot = palettes.slot(dark);
                let tile = kit::theme_thumbnail(
                    (strip_id, 0_u32),
                    &slot.theme,
                    &slot.label,
                    selected == ThemeTile::Follow,
                    theme,
                    cx.listener(move |sw, _, _, cx| sw.select_following_ghostty(dark, cx)),
                )
                .aria_label(FOLLOW_LABEL)
                .aria_description(slot.label.clone());
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(6.0))
                    .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child(FOLLOW_LABEL))
                    .child(focus_tile(tile, ThemeTile::Follow == tab_stop, cx))
            });
            let mut strip = div()
                .id(strip_id)
                .role(Role::RadioGroup)
                .aria_label(mark)
                .px(px(STRIP_PADDING))
                .py(px(12.0))
                .overflow_x_scroll()
                .track_scroll(handle)
                // A wheel over the strip belongs to the strip: without this the
                // page under it would scroll too.
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .flex()
                .items_start()
                .gap(px(STRIP_GROUP_GAP))
                .children(followed);
            for (i, group) in groups.enumerate() {
                if i > 0 {
                    strip = strip.child(
                        div().w(px(STRIP_HAIRLINE_W)).h(px(64.0)).mt(px(28.0)).flex_shrink_0().bg(kit::hairline(theme)),
                    );
                }
                strip = strip.child(tile_group(group, cx));
            }
            div()
                .relative()
                .child(strip)
                .child(
                    super::scrollbars::horizontal(handle, theme)
                        .id((ElementId::from(strip_id), "thumb"))
                        .on_press(cx.listener(Self::dismiss_menus_on_press)),
                )
                .into_any_element()
        };

        let hovered = mix(theme.chrome, if theme.dark { 0xffffff } else { 0x000000 }, 0.08);
        let new_ink = color(theme.legible(theme.accent, [theme.chrome, hovered]));
        let new_btn = |id: &'static str, dark: bool, cx: &mut Context<Self>| {
            let button = div()
                .id(id)
                .role(Role::Button)
                .aria_label("New")
                .aria_description(if dark { "Dark Mode" } else { "Light Mode" })
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(new_ink)
                .cursor_pointer()
                .hover({
                    let bg = kit::control_bg(theme);
                    move |s| s.bg(bg)
                })
                .on_click(cx.listener(move |sw, _, window, cx| {
                    sw.open_new_theme(dark, window, cx);
                }))
                .child("⊕ New");
            self.detail_focus(self.control_focus(id, cx)).track(button).into_any_element()
        };

        let mut col = div().flex().flex_col();

        col = col
            .child(kit::section_heading_with_action(
                "Light Mode",
                (!active_is_dark).then_some("— Active"),
                new_btn("themes-new-light", false, cx),
                false,
                theme,
            ))
            .child(kit::card(
                theme,
                vec![
                    self.control_cell(
                        "Light Mode",
                        theme,
                        div().child(build_strip(
                            "themes-light-strip",
                            &self.themes_light,
                            false,
                            &self.light_strip,
                            cx,
                        )),
                    )
                    .into_any_element(),
                    self.row_with_search_mark(
                        "Light Mode extended palette",
                        "Use extended theme palette",
                        None,
                        self.toggle_switch_for(
                            "Light Mode extended palette",
                            "themes-light-extended-palette",
                            "Use extended theme palette",
                            self.data.extended_palette_light,
                            theme,
                            cx,
                            cx.listener(|sw, _, _, cx| {
                                sw.data.extended_palette_light = !sw.data.extended_palette_light;
                                sw.save_and_notify(cx);
                            }),
                        ),
                        theme,
                    )
                    .into_any_element(),
                ],
            ));

        col = col
            .child(kit::section_heading_with_action(
                "Dark Mode",
                active_is_dark.then_some("— Active"),
                new_btn("themes-new-dark", true, cx),
                true,
                theme,
            ))
            .child(kit::card(
                theme,
                vec![
                    self.control_cell(
                        "Dark Mode",
                        theme,
                        div().child(build_strip("themes-dark-strip", &self.themes_dark, true, &self.dark_strip, cx)),
                    )
                    .into_any_element(),
                    self.row_with_search_mark(
                        "Dark Mode extended palette",
                        "Use extended theme palette",
                        None,
                        self.toggle_switch_for(
                            "Dark Mode extended palette",
                            "themes-dark-extended-palette",
                            "Use extended theme palette",
                            self.data.extended_palette_dark,
                            theme,
                            cx,
                            cx.listener(|sw, _, _, cx| {
                                sw.data.extended_palette_dark = !sw.data.extended_palette_dark;
                                sw.save_and_notify(cx);
                            }),
                        ),
                        theme,
                    )
                    .into_any_element(),
                ],
            ));

        col = col.child(kit::section_heading("Import Theme", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Import a Ghostty or iTerm theme file",
                    Some("Themes are matched to an appearance based on their background color."),
                    self.primary_button(
                        "Import a Ghostty or iTerm theme file",
                        "themes-import-btn",
                        "Import",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(|sw, _, window, cx| {
                            sw.open_theme_import(window, cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        col.into_any_element()
    }
}

#[cfg(test)]
mod tests;
