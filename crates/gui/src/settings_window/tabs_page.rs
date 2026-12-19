//! Settings > Interface > Tabs: tab behavior and the tab icons preview.

use gpui_kit::{prelude::*, *};
use rex_core::program::Program;

use super::{SettingsWindow, kit, option_menu::enum_dropdown};
use crate::{
    activity::TabMark,
    settings::Settings,
    settings::{ShellIconTheme, TAB_ICON_LIMIT, TabIconColor},
    theme::{Theme, color},
    toolbar::{IconFocus, TabIconStyle, tab_icon_group},
};

fn tab_icon_preview(theme: &Theme, data: &Settings, step: Pixels) -> AnyElement {
    let git = Some(TabMark::Known(Program::Git));
    let mask = Some(TabMark::Known(Program::ClaudeCode));
    let codex = Some(TabMark::Known(Program::Codex));
    let gemini = Some(TabMark::Known(Program::GeminiCli));
    let style = TabIconStyle { tint: data.tab_icon_color, shell: data.shell_icon_theme };
    let count = usize::from(data.tab_icon_count());
    let sample_tab = |title: &str, active: bool, icons: &[Option<TabMark>]| {
        let icons = &icons[..count.min(icons.len())];
        let bg = if active { kit::control_hover(theme) } else { kit::control_bg(theme) };
        div()
            .min_h(px(if active { 30.0 } else { 26.0 }))
            .py(px(1.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(bg)
            .border_1()
            .border_color(kit::hairline(theme))
            .flex()
            .items_center()
            .gap(px(6.0))
            .children(tab_icon_group(
                theme,
                icons,
                IconFocus { tab_active: active, pane_focused: true },
                None,
                style,
                step,
                1.0,
                true,
            ))
            .child(
                div()
                    .text_size(px(12.0))
                    .when(active, |d| d.font_weight(FontWeight::MEDIUM).text_color(color(theme.text)))
                    .when(!active, |d| d.text_color(color(theme.muted)))
                    .child(title.to_owned()),
            )
    };
    div()
        .p(px(12.0))
        .child(
            div()
                .h(px(54.0))
                .px(px(14.0))
                .rounded(px(9.0))
                .bg(kit::well_bg(theme))
                .border_1()
                .border_color(kit::hairline(theme))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(sample_tab(
                    "Feature work",
                    true,
                    &[git.clone(), mask.clone(), None, codex.clone(), gemini.clone()],
                ))
                .child(sample_tab("Code review", false, &[None, git, mask, codex, gemini])),
        )
        .into_any_element()
}

impl SettingsWindow {
    pub fn render_tabs_subpage(&self, theme: &Theme, step: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col();
        col = col.child(kit::section_heading("Tab behavior", false, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Show tab numbers",
                    Some("Show each tab’s position in the current session."),
                    self.toggle_switch(
                        "tabs-show-numbers",
                        "Show tab numbers",
                        self.data.show_tab_numbers,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.show_tab_numbers = !sw.data.show_tab_numbers;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Tabs fill available space",
                    None,
                    self.toggle_switch(
                        "tabs-fill-space",
                        "Tabs fill available space",
                        self.data.tabs_fill_space,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.tabs_fill_space = !sw.data.tabs_fill_space;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        let icon_color_open = self.menu_is_open("tabs-icon-color");
        let shell_theme_open = self.menu_is_open("tabs-shell-theme");
        let icon_color_menu = icon_color_open.then(|| {
            enum_dropdown(
                self,
                "tabs-icon-color-menu",
                TabIconColor::ALL,
                self.data.tab_icon_color,
                theme,
                cx,
                |sw, val| {
                    sw.data.tab_icon_color = val;
                },
            )
        });
        let shell_theme_menu = shell_theme_open.then(|| {
            enum_dropdown(
                self,
                "tabs-shell-theme-menu",
                ShellIconTheme::ALL,
                self.data.shell_icon_theme,
                theme,
                cx,
                |sw, val| {
                    sw.data.shell_icon_theme = val;
                },
            )
        });
        let icon_rows = vec![
            tab_icon_preview(theme, &self.data, step),
            self.row(
                "Show tab icons",
                Some("Tabs in the sidebar show up to three."),
                kit::slider(
                    "tabs-icons-count",
                    "Show tab icons",
                    usize::from(TAB_ICON_LIMIT) + 1,
                    usize::from(self.data.show_tab_icons),
                    &self.data.show_tab_icons.to_string(),
                    theme,
                    Some(&self.primary_focus("Show tab icons", "tabs-icons-count", cx)),
                    cx.listener(|sw, &idx: &usize, _, cx| {
                        let next = idx.min(usize::from(TAB_ICON_LIMIT)) as u8;
                        if sw.data.show_tab_icons != next {
                            sw.data.show_tab_icons = next;
                            sw.save_adjustment(cx);
                        }
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Use color for tab icons",
                Some(super::search::TAB_ICON_COLOR_HELP),
                kit::dropdown(
                    self.popup_trigger(
                        "tabs-icon-color-btn",
                        "Use color for tab icons",
                        self.data.tab_icon_color.label(),
                        "tabs-icon-color",
                        theme,
                        cx,
                    ),
                    icon_color_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Shell icon theme",
                None,
                kit::dropdown(
                    self.popup_trigger(
                        "tabs-shell-theme-btn",
                        "Shell icon theme",
                        self.data.shell_icon_theme.label(),
                        "tabs-shell-theme",
                        theme,
                        cx,
                    ),
                    shell_theme_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Tab icons", true, theme)).child(kit::card(theme, icon_rows));
        col.into_any_element()
    }
}

#[cfg(test)]
mod tests;
