//! Settings > Interface > Panes: pane look, opacity and the highlight.

use gpui_kit::{prelude::*, *};

use super::{SettingsWindow, kit, model::highlight_rows_shown, option_menu::enum_dropdown};
use crate::{
    settings::MinimizedFloatCorner,
    settings::{
        HIGHLIGHT_OPACITY, HIGHLIGHT_OPACITY_STEP, HighlightAnimation, HighlightColor, INACTIVE_OPACITY_MAX,
        INACTIVE_OPACITY_STEP, OPACITY, PaneProgress,
    },
    theme::{Theme, alpha, color},
};

impl SettingsWindow {
    pub fn render_panes_subpage(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let opacity_pct = (self.data.opacity * 100.0).round() as i32;
        let lo_pct = (*OPACITY.start() * 100.0).round() as i32;

        let progress_open = self.menu_is_open("panes-progress");
        let progress_menu = progress_open.then(|| {
            enum_dropdown(
                self,
                "panes-progress-menu",
                PaneProgress::ALL,
                self.data.pane_progress,
                theme,
                cx,
                |sw, v| {
                    sw.data.pane_progress = v;
                },
            )
        });
        let corner_open = self.menu_is_open("panes-minimized-float-corner");
        let corner_menu = corner_open.then(|| {
            enum_dropdown(
                self,
                "panes-minimized-float-corner-menu",
                MinimizedFloatCorner::ALL,
                self.data.minimized_float_corner,
                theme,
                cx,
                |sw, v| {
                    sw.data.minimized_float_corner = v;
                },
            )
        });
        let strength = self.data.highlight_opacity;
        let (lo, hi) = (*HIGHLIGHT_OPACITY.start(), *HIGHLIGHT_OPACITY.end());
        let count = usize::from((hi - lo) / HIGHLIGHT_OPACITY_STEP) + 1;
        let at = usize::from(strength.clamp(lo, hi).saturating_sub(lo) / HIGHLIGHT_OPACITY_STEP);
        let mut active_rows = vec![
            self.row(
                "Highlight active pane edges",
                Some("Highlight the edges of the focused pane, following focus."),
                self.toggle_switch(
                    "panes-highlight",
                    "Highlight active pane edges",
                    self.data.highlight_active_pane,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.highlight_active_pane = !sw.data.highlight_active_pane;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        // As on the Mac's page, the highlight's color, strength, motion and
        // glow are only there while the highlight is.
        if highlight_rows_shown(&self.data) {
            let motion_menu = self.menu_is_open("panes-highlight-motion").then(|| {
                enum_dropdown(
                    self,
                    "panes-highlight-motion-menu",
                    HighlightAnimation::ALL,
                    self.data.highlight_animation,
                    theme,
                    cx,
                    |sw, v| {
                        sw.data.highlight_animation = v;
                    },
                )
            });
            active_rows.push(
                self.row(
                    "Highlight color",
                    Some("The color of the edge around the focused pane."),
                    self.highlight_swatches(theme, cx),
                    theme,
                )
                .into_any_element(),
            );
            active_rows.push(
                self.row(
                    "Highlight opacity",
                    Some("Set how strongly the highlight draws."),
                    kit::slider(
                        "panes-highlight-opacity",
                        "Highlight opacity",
                        count,
                        at,
                        &format!("{strength}%"),
                        theme,
                        Some(&self.primary_focus("Highlight opacity", "panes-highlight-opacity", cx)),
                        cx.listener(move |sw, &idx: &usize, _, cx| {
                            let next = lo + HIGHLIGHT_OPACITY_STEP * idx.min(count - 1) as u8;
                            if sw.data.highlight_opacity != next {
                                sw.data.highlight_opacity = next;
                                sw.save_adjustment(cx);
                            }
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            );
            active_rows.push(
                self.row(
                    "Animate active pane highlight",
                    Some("Fade the highlight to the newly focused pane or switch it at once."),
                    kit::dropdown(
                        self.popup_trigger(
                            "panes-highlight-motion-btn",
                            "Animate active pane highlight",
                            self.data.highlight_animation.label(),
                            "panes-highlight-motion",
                            theme,
                            cx,
                        ),
                        motion_menu,
                    ),
                    theme,
                )
                .into_any_element(),
            );
            active_rows.push(
                self.row(
                    "Glow around the active pane",
                    Some("Light the space around the focused pane in the highlight color."),
                    self.toggle_switch(
                        "panes-glow",
                        "Glow around the active pane",
                        self.data.active_pane_glow,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.active_pane_glow = !sw.data.active_pane_glow;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            );
        }
        let opacity_slider = |id, label, opacity, slot: fn(&mut Self) -> &mut u8, cx: &mut Context<Self>| {
            let count = usize::from(INACTIVE_OPACITY_MAX / INACTIVE_OPACITY_STEP) + 1;
            let selected = usize::from((opacity + INACTIVE_OPACITY_STEP / 2) / INACTIVE_OPACITY_STEP);
            kit::slider(
                id,
                label,
                count,
                selected,
                &format!("{opacity}%"),
                theme,
                Some(&self.primary_focus(label, id, cx)),
                cx.listener(move |sw, &idx: &usize, _, cx| {
                    let next = idx as u8 * INACTIVE_OPACITY_STEP;
                    let opacity = slot(sw);
                    if *opacity != next {
                        *opacity = next;
                        sw.save_adjustment(cx);
                    }
                }),
            )
        };
        let inactive_rows = vec![
            self.row(
                "Content opacity",
                Some("Opacity of text in unfocused panes."),
                opacity_slider(
                    "panes-content-opacity",
                    "Content opacity",
                    self.data.inactive_content_opacity,
                    |sw| &mut sw.data.inactive_content_opacity,
                    cx,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Surface opacity",
                Some("Opacity of the background in unfocused panes."),
                opacity_slider(
                    "panes-surface-opacity",
                    "Surface opacity",
                    self.data.inactive_surface_opacity,
                    |sw| &mut sw.data.inactive_surface_opacity,
                    cx,
                ),
                theme,
            )
            .into_any_element(),
            self.inactive_window_row(theme, cx),
        ];
        let split_rows = vec![
            self.row(
                "Autobalance splits",
                Some("Evenly resize a tab's panes when one opens or closes, keeping dividers you drag."),
                self.toggle_switch(
                    "panes-autobalance",
                    "Autobalance splits",
                    self.data.autobalance_splits,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.autobalance_splits = !sw.data.autobalance_splits;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Focus follows mouse",
                Some("Focus a pane by moving the pointer over it, without clicking."),
                self.toggle_switch(
                    "panes-focus-follows-mouse",
                    "Focus follows mouse",
                    self.data.focus_follows_mouse,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.focus_follows_mouse = !sw.data.focus_follows_mouse;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        let floating_rows = vec![
            self.row(
                "Minimized floating windows",
                Some("The corner of a tab where minimized floating windows wait. Drag them to another corner to move them."),
                kit::dropdown(
                    self.popup_trigger(
                        "panes-minimized-float-corner-btn",
                        "Minimized floating windows",
                        self.data.minimized_float_corner.label(),
                        "panes-minimized-float-corner",
                        theme,
                        cx,
                    ),
                    corner_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        let mut rows = vec![
            self.row(
                "Pane shadows",
                Some("Tiled panes cast a soft shadow. Floating panes always do."),
                self.toggle_switch(
                    "panes-shadows",
                    "Pane shadows",
                    self.data.pane_shadows,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.pane_shadows = !sw.data.pane_shadows;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Show progress in panes",
                Some("A bar along the top of a pane while its program works. Tabs show it either way."),
                kit::dropdown(
                    self.popup_trigger(
                        "panes-progress-btn",
                        "Show progress in panes",
                        self.data.pane_progress.label(),
                        "panes-progress",
                        theme,
                        cx,
                    ),
                    progress_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        rows.push(
            self.row(
                "Window opacity",
                Some("Translucent window chrome over your desktop."),
                kit::stepper(
                    "panes-opacity",
                    "Window opacity",
                    format!("{opacity_pct}"),
                    "%",
                    opacity_pct > lo_pct,
                    opacity_pct < 100,
                    theme,
                    Some(&self.primary_focus("Window opacity", "panes-opacity", cx)),
                    cx.listener(|sw, _, _, cx| {
                        let next = (((sw.data.opacity * 10.0).round() - 1.0) / 10.0).clamp(*OPACITY.start(), 1.0);
                        sw.data.opacity = next;
                        sw.save_adjustment(cx);
                    }),
                    cx.listener(|sw, _, _, cx| {
                        let next = (((sw.data.opacity * 10.0).round() + 1.0) / 10.0).clamp(*OPACITY.start(), 1.0);
                        sw.data.opacity = next;
                        sw.save_adjustment(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );

        div()
            .flex()
            .flex_col()
            .child(self.padding_section(theme, cx))
            .child(kit::section_heading("Active Pane", true, theme))
            .child(kit::card(theme, active_rows))
            .child(kit::section_heading("Inactive Panes", true, theme))
            .child(kit::card(theme, inactive_rows))
            .child(kit::section_heading("Splits & Focus", true, theme))
            .child(kit::card(theme, split_rows))
            .child(kit::section_heading("Floating Windows", true, theme))
            .child(kit::card(theme, floating_rows))
            .child(kit::section_heading("More", true, theme))
            .child(kit::card(theme, rows))
            .into_any_element()
    }

    /// The highlight's swatches, in the Mac's order, with the current choice
    /// ringed. A color the swatches don't cover, such as one a file saved,
    /// gets a swatch of its own after a divider.
    fn highlight_swatches(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let current = self.data.highlight_color;
        let divider = || div().w(px(1.0)).h(px(18.0)).bg(kit::hairline(theme));
        let mut row = div()
            .id("panes-highlight-colors")
            .role(Role::RadioGroup)
            .aria_label("Highlight color")
            .flex()
            .items_center()
            .gap(px(6.0));
        for (i, swatch) in HighlightColor::SWATCHES.into_iter().enumerate() {
            if i + 1 == HighlightColor::SWATCHES.len() {
                row = row.child(divider());
            }
            row = row.child(self.highlight_swatch(swatch, current, theme, cx));
        }
        if !HighlightColor::SWATCHES.contains(&current) {
            row = row.child(divider()).child(self.highlight_swatch(current, current, theme, cx));
        }
        row.into_any_element()
    }

    fn highlight_swatch(
        &self,
        swatch: HighlightColor,
        current: HighlightColor,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = swatch == current;
        let rgb = crate::pane_decor::highlight_rgb(swatch, self.displayed_theme());
        let hover = kit::control_hover(theme);
        let id = SharedString::from(format!("panes-highlight-color-{}", swatch.key()));
        let focus = if selected {
            self.primary_focus("Highlight color", id.clone(), cx)
        } else {
            self.detail_focus(self.control_focus(id.clone(), cx))
        };
        focus
            .track(div().id(id))
            .role(Role::RadioButton)
            .aria_label(swatch.label())
            .aria_toggled(if selected { Toggled::True } else { Toggled::False })
            .size(px(26.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .tooltip(kit::text_tooltip(SharedString::from(swatch.label()), theme))
            .when(selected, |d| d.border_1().border_color(color(theme.text)))
            .on_click(cx.listener(move |sw, _, _, cx| {
                if sw.data.highlight_color != swatch {
                    sw.data.highlight_color = swatch;
                    sw.save_and_notify(cx);
                }
            }))
            .child(
                div()
                    .size(px(if selected { 16.0 } else { 18.0 }))
                    .rounded_full()
                    .bg(color(rgb))
                    .border_1()
                    .border_color(alpha(theme.chrome, 0.4)),
            )
            .into_any_element()
    }
}
