//! Settings > General: this window's identity and what happens at launch.

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle, text_field_box},
    search::{AUTOMATIC_UPDATES_HELP, DOWNLOADS, DOWNLOADS_HELP, INSTALLS, INSTALLS_HELP},
};
use crate::{
    ABOUT_REX_OX, about,
    icons::{IconName, sized},
    links,
    theme::{Theme, color},
};

impl SettingsWindow {
    pub(super) fn download_switch(
        &self,
        default: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> (&'static str, crate::a11y::Control) {
        let enabled = self.data.check_for_updates_automatically;
        let on = enabled && self.data.download_updates_automatically.unwrap_or(default);
        let help = if enabled { DOWNLOADS_HELP } else { "Turn on Check for updates automatically first." };
        let switch = kit::toggle_switch_when(
            "general-download-updates",
            DOWNLOADS,
            on,
            enabled,
            theme,
            cx.listener(move |sw, _, _, cx| {
                if sw.data.check_for_updates_automatically && sw.download_default.is_some() {
                    sw.data.download_updates_automatically = Some(!on);
                    sw.data.install_updates_automatically = false;
                    sw.save_and_notify(cx);
                }
            }),
        )
        .description(help)
        .map_element(|d| {
            crate::bounds::watching(d.debug_selector(|| "general-download-updates".into()), "general-download-updates")
        });
        (help, self.primary_control(DOWNLOADS, switch, cx))
    }

    fn downloads_enabled(&self) -> bool {
        self.data.check_for_updates_automatically
            && self.download_default.is_some_and(|default| self.data.download_updates_automatically.unwrap_or(default))
    }

    pub(super) fn install_switch(&self, theme: &Theme, cx: &mut Context<Self>) -> (&'static str, crate::a11y::Control) {
        let enabled = self.downloads_enabled();
        let help = if enabled { INSTALLS_HELP } else { "Turn on Download new updates when available first." };
        let switch = kit::toggle_switch_when(
            "general-install-updates",
            INSTALLS,
            enabled && self.data.install_updates_automatically,
            enabled,
            theme,
            cx.listener(|sw, _, _, cx| {
                if sw.downloads_enabled() {
                    sw.data.install_updates_automatically = !sw.data.install_updates_automatically;
                    sw.save_and_notify(cx);
                }
            }),
        )
        .description(help)
        .map_element(|d| {
            crate::bounds::watching(d.debug_selector(|| "general-install-updates".into()), "general-install-updates")
        });
        (help, self.primary_control(INSTALLS, switch, cx))
    }

    pub fn render_general_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col();

        self.search_summary("Version", &format!("Rex Ox {}", self.report.version_only()));
        let ink = color(theme.legible(theme.accent, [self.row_surface("Version", theme)]));
        let changelog = div()
            .id("general-changelog")
            .role(Role::Link)
            .aria_label(about::CHANGELOG_LABEL)
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(12.5))
            .text_color(ink)
            .cursor_pointer()
            .hover(|d| d.text_color(color(theme.text)))
            .on_click(cx.listener(|sw, _, _, cx| {
                if !links::open(about::CHANGELOG_URL, cx) {
                    sw.toast("Couldn't open the project changelog.", cx);
                }
            }))
            .child(about::CHANGELOG_LABEL)
            .child(sized(IconName::ArrowUpRight, 12.0).text_color(ink));
        let version_control = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(div().text_color(color(theme.muted)).child(format!("Rex Ox {}", self.report.version_only())))
            .child(self.secondary_element(changelog, cx));
        let mut version_rows = vec![
            self.row("Version", None, version_control, theme).into_any_element(),
            self.row(
                "Updates",
                Some("See how to update this copy of Rex Ox."),
                self.primary_button(
                    "Updates",
                    "general-updates",
                    ABOUT_REX_OX,
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx,
                    cx.listener(|settings, _, _, cx| {
                        if about::open_or_raise(settings.report.clone(), settings.theme.clone(), cx).is_err() {
                            settings.toast(format!("Couldn't open {ABOUT_REX_OX}."), cx);
                        }
                    }),
                ),
                theme,
            )
            .into_any_element(),
            crate::bounds::watching(
                self.row(
                    "Check for updates automatically",
                    Some(if self.download_default.is_some() {
                        AUTOMATIC_UPDATES_HELP
                    } else {
                        "Checks GitHub once a day for a newer Rex Ox release. It never installs an update."
                    }),
                    self.toggle_switch(
                        "general-automatic-updates",
                        "Check for updates automatically",
                        self.data.check_for_updates_automatically,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.check_for_updates_automatically = !sw.data.check_for_updates_automatically;
                            // Re-enabling checks is not permission to resume a download.
                            sw.data.download_updates_automatically = Some(false);
                            sw.data.install_updates_automatically = false;
                            sw.save_and_notify(cx);
                        }),
                    )
                    .map_element(|d| crate::bounds::watching(d, "general-automatic-updates")),
                    theme,
                ),
                "general-check-for-updates",
            )
            .into_any_element(),
        ];
        if let Some(default) = self.download_default {
            let (help, switch) = self.download_switch(default, theme, cx);
            version_rows
                .push(self.row("Download new updates when available", Some(help), switch, theme).into_any_element());
            let (help, switch) = self.install_switch(theme, cx);
            version_rows.push(self.row("Install updates automatically", Some(help), switch, theme).into_any_element());
        }
        col = col.child(kit::section_heading("App Version", false, theme)).child(kit::card(theme, version_rows));

        let label_focus = self.search_primary("Label", self.client_label_input.read(cx).focus_handle(cx));
        let label_control = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        self.detail_focus(label_focus).with_bounds(
                            div().child(
                                text_field_box(
                                    "general-client-label-input",
                                    "Label",
                                    180.0,
                                    &self.client_label_input,
                                    theme,
                                )
                                .on_surface(self.row_surface("Label", theme)),
                            ),
                        ),
                    )
                    .child(self.secondary_button(
                        "general-client-label-save",
                        "Save",
                        ButtonStyle::Primary,
                        true,
                        theme,
                        cx,
                        cx.listener(|sw, _, w, cx| sw.commit_client_label(w, cx)),
                    )),
            )
            .children(
                self.client_label_error
                    .as_ref()
                    .map(|err| div().text_size(px(11.0)).text_color(kit::error_ink(theme)).child(err.clone())),
            );

        col = col.child(kit::section_heading("Client Info", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Label",
                    Some("The name other Rex apps see for this one. All windows share it."),
                    label_control,
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Remote Control",
                    Some("Let Rex and other clients perform actions in this app from hosts you allow."),
                    self.toggle_switch(
                        "general-remote-control",
                        "Remote Control",
                        self.data.remote_control,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.remote_control = !sw.data.remote_control;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        col = col.child(kit::section_heading("Launch", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Reopen the last session on launch",
                    Some("Starts where you left off, unless you open a specific server or session."),
                    self.toggle_switch(
                        "general-reopen-last-session",
                        "Reopen the last session on launch",
                        self.data.reopen_last_session,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.reopen_last_session = !sw.data.reopen_last_session;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Show window on launch",
                    Some("Turn off to start in the background. Launch Rex Ox again to open a workspace."),
                    self.toggle_switch(
                        "general-show-window",
                        "Show window on launch",
                        self.data.show_window_on_launch,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.show_window_on_launch = !sw.data.show_window_on_launch;
                            sw.save_and_notify(cx);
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
