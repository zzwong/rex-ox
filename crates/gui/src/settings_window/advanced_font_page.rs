//! Settings > Terminal > Advanced Font Settings: spacing, fallbacks and text styles.

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle},
    option_menu::enum_dropdown,
};
use crate::{
    a11y::Control,
    settings::RenderBoldItalic,
    settings::{CHARACTER_SPACING_PCT, CHARACTER_SPACING_PX, CharacterSpacingUnit},
    stage::FONT_FAMILY,
    theme::Theme,
};

/// The Remove button of the fallback font at `idx`, in the order it is shown.
fn fallback_remove_id(idx: usize) -> SharedString {
    SharedString::from(format!("adv-fb-del-{idx}"))
}

/// Whether `family` has no face of its own for bold or for italic text, as
/// a pixel font or Fira Code's missing italic.
fn lacks_a_style(family: &str, cx: &App) -> bool {
    let ts = cx.text_system();
    let regular = font(family.to_owned());
    let id = ts.resolve_font(&regular);
    id == ts.resolve_font(&regular.clone().bold()) || id == ts.resolve_font(&regular.italic())
}

impl SettingsWindow {
    pub fn render_advanced_font_subpage(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let unit = self.data.character_spacing_unit;
        let spacing_open = self.menu_is_open("adv-spacing-unit");
        let spacing_menu = spacing_open.then(|| {
            enum_dropdown(self, "adv-spacing-unit-menu", CharacterSpacingUnit::ALL, unit, theme, cx, |sw, v| {
                sw.data.character_spacing_unit = v;
            })
        });
        let (value, lo, hi, step) = match unit {
            CharacterSpacingUnit::Percent => {
                (self.data.character_spacing_pct, *CHARACTER_SPACING_PCT.start(), *CHARACTER_SPACING_PCT.end(), 5)
            }
            CharacterSpacingUnit::Pixels => {
                (self.data.character_spacing_px, *CHARACTER_SPACING_PX.start(), *CHARACTER_SPACING_PX.end(), 1)
            }
        };
        let set_spacing = move |sw: &mut SettingsWindow, delta: i16| match sw.data.character_spacing_unit {
            CharacterSpacingUnit::Percent => {
                sw.data.character_spacing_pct = (sw.data.character_spacing_pct + delta)
                    .clamp(*CHARACTER_SPACING_PCT.start(), *CHARACTER_SPACING_PCT.end());
            }
            CharacterSpacingUnit::Pixels => {
                sw.data.character_spacing_px = (sw.data.character_spacing_px + delta)
                    .clamp(*CHARACTER_SPACING_PX.start(), *CHARACTER_SPACING_PX.end());
            }
        };
        let spacing_row = self
            .row(
                "Character spacing",
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(kit::stepper(
                        "adv-char-spacing",
                        "Character spacing",
                        format!("{value}"),
                        "",
                        value > lo,
                        value < hi,
                        theme,
                        Some(&self.primary_focus("Character spacing", "adv-char-spacing", cx)),
                        cx.listener(move |sw, _, _, cx| {
                            set_spacing(sw, -step);
                            sw.save_adjustment(cx);
                        }),
                        cx.listener(move |sw, _, _, cx| {
                            set_spacing(sw, step);
                            sw.save_adjustment(cx);
                        }),
                    ))
                    .child(kit::dropdown(
                        self.popup_trigger(
                            "adv-spacing-unit-btn",
                            "Character spacing unit",
                            unit.label(),
                            "adv-spacing-unit",
                            theme,
                            cx,
                        ),
                        spacing_menu,
                    )),
                theme,
            )
            .into_any_element();

        let mut rows = vec![spacing_row];
        rows.extend(self.text_style_rows(theme, cx));
        let mut fallback_rows: Vec<AnyElement> = Vec::new();
        for (idx, fb) in self.data.font_fallbacks.iter().enumerate() {
            fallback_rows
                .push(self.row(fb, None, self.fallback_remove_button(idx, theme, cx), theme).into_any_element());
        }
        let picker_open =
            self.menu_is_open("font-picker") && self.font_picker_target == super::FontPickerTarget::Fallback;
        fallback_rows.push(
            self.row(
                "Fallback fonts",
                None,
                kit::dropdown(
                    self.primary_button(
                        "Fallback fonts",
                        "adv-fb-add-btn",
                        "Add",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(|sw, _, window, cx| {
                            sw.open_font_picker(super::FontPickerTarget::Fallback, window, cx);
                        }),
                    ),
                    picker_open.then(|| self.font_picker_menu(theme, cx)),
                ),
                theme,
            )
            .into_any_element(),
        );
        rows.extend(fallback_rows);

        div()
            .flex()
            .flex_col()
            .child(self.font_preview(self.displayed_theme(), cx))
            .child(kit::card(theme, rows))
            .child(kit::footnote("Used in order for characters the terminal font doesn't have.", theme))
            .into_any_element()
    }

    pub(super) fn fallback_remove_button(&self, idx: usize, theme: &Theme, cx: &mut Context<Self>) -> Control {
        let id = fallback_remove_id(idx);
        let gone = self.control_focus(id.clone(), cx);
        // Keep focus in the list: the next row takes this ID, or the
        // last row hands focus to the one above. A sole row hands off to Add.
        let next = if idx + 1 < self.data.font_fallbacks.len() {
            gone.clone()
        } else if idx > 0 {
            self.control_focus(fallback_remove_id(idx - 1), cx)
        } else {
            self.control_focus("adv-fb-add-btn", cx)
        };
        self.secondary_button(
            id,
            "Remove",
            ButtonStyle::Danger,
            true,
            theme,
            cx,
            cx.listener(move |sw, _, window, cx| {
                sw.focus_after_removal(&gone, next.clone(), window, cx);
                if idx < sw.data.font_fallbacks.len() {
                    sw.data.font_fallbacks.remove(idx);
                    sw.save_and_notify(cx);
                }
            }),
        )
        .description(self.data.font_fallbacks[idx].clone())
    }

    fn text_style_rows(&self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let weight = self.data.bold_weight;
        let weight_menu = self.menu_is_open("adv-bold-weight").then(|| {
            let weights = super::model::bold_weights(self.font_weight_axis, self.font_faces.as_deref(), weight);
            let labels: Vec<_> = weights.iter().copied().map(super::model::bold_weight_label).collect();
            let items: Vec<_> = labels.iter().zip(&weights).map(|(label, w)| (label.as_str(), *w == weight)).collect();
            self.render_option_menu("adv-bold-weight-menu", &items, theme, cx, move |sw, idx, _, cx| {
                if let Some(&next) = weights.get(idx) {
                    sw.data.bold_weight = next;
                    sw.save_and_notify(cx);
                }
            })
        });
        let bold_italic_open = self.menu_is_open("adv-bold-italic");
        let bold_italic_menu = bold_italic_open.then(|| {
            enum_dropdown(
                self,
                "adv-bold-italic-menu",
                RenderBoldItalic::ALL,
                self.data.render_bold_italic,
                theme,
                cx,
                |sw, v| {
                    sw.data.render_bold_italic = v;
                },
            )
        });
        let mut rows = vec![
            self.row(
                "Ligatures",
                // The joiner keeps the UI font from drawing its own arrow here.
                Some("Join characters like -\u{200c}> and != into single symbols."),
                self.toggle_switch(
                    "adv-ligatures",
                    "Ligatures",
                    self.data.ligatures,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.ligatures = !sw.data.ligatures;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Bold weight",
                Some("Automatic follows the base weight. Missing weights use the closest face."),
                kit::dropdown(
                    self.popup_trigger(
                        "adv-bold-weight-btn",
                        "Bold weight",
                        &super::model::bold_weight_label(weight),
                        "adv-bold-weight",
                        theme,
                        cx,
                    ),
                    weight_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Render bold and italic",
                Some("Draw bold and italic text, only one of them, or neither."),
                kit::dropdown(
                    self.popup_trigger(
                        "adv-bold-italic-btn",
                        "Render bold and italic",
                        self.data.render_bold_italic.label(),
                        "adv-bold-italic",
                        theme,
                        cx,
                    ),
                    bold_italic_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        // GPUI's Linux rasterizer draws a face's outlines as they are, with no
        // emboldening or slant, so a style the font lacks can't be made up.
        let family = self.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
        if lacks_a_style(&crate::stage::usable_family(&self.installed_fonts, &family), cx) {
            self.search_summary("Force bold and italic styles", &format!("Off. {}", kit::NOT_ON_LINUX));
            rows.push(
                self.disabled_row(
                    "Force bold and italic styles",
                    Some("Use faux bold and italic rendering for fonts without native styles."),
                    kit::disabled_switch("adv-faux-style", "Force bold and italic styles", false, theme),
                    theme,
                )
                .into_any_element(),
            );
        }
        rows
    }
}
