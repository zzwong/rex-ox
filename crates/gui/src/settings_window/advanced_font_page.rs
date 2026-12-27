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
    stage::{FONT_FAMILY, FONT_SIZE},
    theme::Theme,
};

/// The Remove button of the fallback font at `idx`, in the order it is shown.
fn fallback_remove_id(idx: usize) -> SharedString {
    SharedString::from(format!("adv-fb-del-{idx}"))
}

fn drawable_face(ts: &WindowTextSystem, font: Font) -> Option<FontId> {
    // Linux requires 'm' in a primary face. A layout ID can alias that face at a missing weight.
    let run = TextRun { font, len: 1, ..Default::default() };
    let layout = ts.layout_line("m", px(FONT_SIZE), &[run], None);
    layout.runs.first().map(|run| run.font_id)
}

fn lacks_a_style(family: &str, ts: &WindowTextSystem) -> bool {
    let regular = font(family.to_owned());
    let Some(id) = drawable_face(ts, regular.clone()) else { return false };
    let bold = drawable_face(ts, regular.clone().bold());
    let italic = drawable_face(ts, regular.clone().italic());
    let both = drawable_face(ts, regular.bold().italic());
    bold == Some(id) || italic == Some(id) || both == bold || both == italic
}

impl SettingsWindow {
    pub fn render_advanced_font_subpage(
        &self,
        theme: &Theme,
        ts: &WindowTextSystem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        rows.extend(self.text_style_rows(theme, ts, cx));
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

    fn text_style_rows(&self, theme: &Theme, ts: &WindowTextSystem, cx: &mut Context<Self>) -> Vec<AnyElement> {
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
            self.switch_row(
                "Ligatures",
                "adv-ligatures",
                // The joiner keeps the UI font from drawing its own arrow here.
                "Join characters like -\u{200c}> and != into single symbols.",
                self.data.ligatures,
                |sw| sw.data.ligatures = !sw.data.ligatures,
                theme,
                cx,
            ),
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
        let family = self.data.font_family.as_deref().unwrap_or(FONT_FAMILY);
        if lacks_a_style(&crate::stage::usable_family(&self.installed_fonts, family), ts) {
            rows.push(self.switch_row(
                "Force bold and italic styles",
                "adv-faux-style",
                "Add weight or slant when the font lacks the requested style.",
                self.data.synthesize,
                |sw| sw.data.synthesize = !sw.data.synthesize,
                theme,
                cx,
            ));
        }
        rows.push(self.switch_row(
            "Font smoothing",
            "adv-smoothing",
            "Smooth the edges of terminal text.",
            self.data.smoothing,
            |sw| sw.data.smoothing = !sw.data.smoothing,
            theme,
            cx,
        ));
        rows
    }
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, sync::Arc};

    use gpui_kit::{PlatformTextSystem, TextSystem, WindowTextSystem, font};
    use gpui_wgpu::CosmicTextSystem;

    use super::{drawable_face, lacks_a_style};

    #[test]
    fn a_layout_alias_is_not_a_native_bold_face() {
        let system = Arc::new(CosmicTextSystem::new_without_system_fonts("Lilex"));
        let fonts: &[&[u8]] = &[
            include_bytes!("../../tests/fixtures/regular-only-test.ttf"),
            include_bytes!("../../tests/fixtures/static-weight-regular-test.ttf"),
            include_bytes!("../../tests/fixtures/static-weight-bold-test.ttf"),
            include_bytes!("../../tests/fixtures/weight-test.ttf"),
        ];
        system.add_fonts(fonts.iter().copied().map(Cow::Borrowed).collect()).unwrap();
        let ts = WindowTextSystem::new(Arc::new(TextSystem::new(system)));
        let regular = font("Lilex");
        assert_ne!(ts.resolve_font(&regular), ts.resolve_font(&regular.clone().bold()));
        let id = drawable_face(&ts, regular.clone()).unwrap();
        assert_eq!(drawable_face(&ts, regular.bold()), Some(id));
        assert!(lacks_a_style("Lilex", &ts));

        for family in ["Static Weight Test", "Weight Test"] {
            let regular = font(family);
            let id = drawable_face(&ts, regular.clone()).unwrap();
            assert_ne!(drawable_face(&ts, regular.clone().bold()).unwrap(), id);
            assert_eq!(drawable_face(&ts, regular.italic()), Some(id));
            assert!(lacks_a_style(family, &ts), "missing italic in {family}");
        }
    }
}
