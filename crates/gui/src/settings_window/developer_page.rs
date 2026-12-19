//! Settings > Developer: the CLI path, the local endpoint and the experimental features.

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle},
    model::DEFAULT_ORIGIN,
    option_menu::enum_dropdown,
};
use crate::{
    settings::TerminalAnchoring,
    theme::{Theme, color},
    workspace::write_explicit_clipboard,
};

impl SettingsWindow {
    pub(super) fn refresh_developer_cli_path(&mut self) {
        self.developer_cli_path = crate::diagnostics_window::binary::find_on_path("rex")
            .map_or_else(|| "/usr/bin/rex".to_owned(), |path| path.to_string_lossy().into_owned());
    }

    pub fn render_developer_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let local_ep = self.server.local_endpoint.clone();
        let bin_copy = self.developer_cli_path.clone();
        let ver_copy = self.report.server.as_ref().map_or("Unknown", |s| s.rex_version.as_str()).to_owned();
        let rev_copy =
            self.report.server.as_ref().map_or_else(|| "Unknown".to_owned(), |s| format!("r{}", s.api_revision));

        let mut col = div().flex().flex_col();
        col = col.child(kit::section_heading("Developer", false, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Developer Mode",
                    Some("Expose settings for development and debugging."),
                    self.toggle_switch(
                        "dev-mode",
                        "Developer Mode",
                        self.data.developer_mode,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.developer_mode = !sw.data.developer_mode;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        let mut rex_rows = vec![
            self.row(
                "Rex CLI",
                Some(&self.developer_cli_path),
                self.primary_button(
                    "Rex CLI",
                    "dev-rex-details",
                    if self.show_rex_details { "Hide Details" } else { "Show Details" },
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.show_rex_details = !sw.show_rex_details;
                        cx.notify();
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        if self.show_rex_details {
            let copy_row = |label: &'static str, id: &'static str, val: String| {
                let copied = val.clone();
                self.row(
                    label,
                    Some(&val),
                    self.primary_button(
                        label,
                        id,
                        "Copy",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(move |sw, _, _, cx| {
                            write_explicit_clipboard(copied.clone(), cx);
                            sw.toast(format!("Copied {label}"), cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element()
            };
            rex_rows.push(copy_row("Binary", "dev-copy-bin", bin_copy));
            rex_rows.push(copy_row("Version", "dev-copy-ver", ver_copy));
            rex_rows.push(copy_row("API", "dev-copy-rev", rev_copy));
        }
        col = col.child(kit::section_heading("Rex Installation", true, theme)).child(kit::card(theme, rex_rows));

        // Everything below the switch waits for Developer Mode, as the Mac
        // does; what it hides keeps its value.
        let revealed = crate::setting_actions::row_shown(
            crate::setting_actions::find("client.setting.developer.experimental.terminal_anchor")
                .expect("the experimental anchoring action"),
            &self.data,
        );
        if !revealed {
            return col.into_any_element();
        }

        let copy_ep = local_ep.clone();
        col = col.child(kit::section_heading("Local API", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Local API URL",
                    Some(&local_ep),
                    self.primary_button(
                        "Local API URL",
                        "dev-copy-api",
                        "Copy",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(move |sw, _, _, cx| {
                            write_explicit_clipboard(copy_ep.clone(), cx);
                            sw.toast("Copied local API URL", cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        let mut origin_rows = vec![
            div()
                .opacity(0.48)
                .child(self.row(
                    DEFAULT_ORIGIN,
                    None,
                    div().text_size(px(12.0)).text_color(color(theme.muted)).child("Default"),
                    theme,
                ))
                .into_any_element(),
        ];
        for (i, origin) in self.data.web_origins.iter().enumerate() {
            origin_rows.push(
                self.disabled_row(origin, None, kit::disabled_button(("dev-remove-origin", i), "Remove", theme), theme)
                    .into_any_element(),
            );
        }
        self.search_summary("Web Client Origins", kit::NOT_ON_LINUX);
        origin_rows.push(
            self.control_cell(
                "Web Client Origins",
                theme,
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .opacity(0.48)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(kit::disabled_text_field(
                        "dev-web-origin",
                        "Web Client Origins",
                        "",
                        "https://app.example.com",
                        320.0,
                        theme,
                    ))
                    .child(kit::disabled_button("dev-add-origin", "Add Origin", theme)),
            )
            .into_any_element(),
        );
        col = col
            .child(kit::section_heading("Web Client Origins", true, theme))
            .child(kit::card(theme, origin_rows))
            .child(kit::footnote("Web Client Origins are not on Linux yet.", theme));

        let anchoring_open = self.menu_is_open("dev-anchoring");
        let anchoring_menu = anchoring_open.then(|| {
            enum_dropdown(
                self,
                "dev-anchoring-menu",
                TerminalAnchoring::ALL,
                self.data.terminal_anchoring,
                theme,
                cx,
                |sw, v| {
                    sw.data.terminal_anchoring = v;
                },
            )
        });
        let exp_rows = vec![
            self.row(
                "Terminal anchoring",
                Some(
                    "Pin terminal text to the top of each pane, or to the bottom so the last row meets the pane's \
                     bottom edge.",
                ),
                kit::dropdown(
                    self.popup_trigger(
                        "dev-anchoring-btn",
                        "Terminal anchoring",
                        self.data.terminal_anchoring.label(),
                        "dev-anchoring",
                        theme,
                        cx,
                    ),
                    anchoring_menu,
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "New quick switcher",
                Some(
                    "Go to Anything, Go to Session, and View Activity open one list of every session, block, and \
                     reporting process, in place of the session switcher and the tab bar's popovers.",
                ),
                self.toggle_switch(
                    "dev-quick-switcher",
                    "New quick switcher",
                    self.data.new_quick_switcher,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.new_quick_switcher = !sw.data.new_quick_switcher;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Experimental Features", true, theme)).child(kit::card(theme, exp_rows));
        col.into_any_element()
    }
}
