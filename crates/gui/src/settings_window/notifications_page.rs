//! Settings > Notifications: the page and its per-status subpages.

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle},
    model::{ActivityKind, NotificationPosition, Page, SoundChoice},
};
use crate::{
    icons::{IconName, compact},
    settings::{ActivityRule, SOUND_VOLUME_STEP},
    theme::{Theme, color},
};

fn rule_mut(sw: &mut SettingsWindow, kind: ActivityKind) -> &mut ActivityRule {
    match kind {
        ActivityKind::Working => &mut sw.data.working_rule,
        ActivityKind::Blocked => &mut sw.data.blocked_rule,
        ActivityKind::Error => &mut sw.data.error_rule,
        ActivityKind::Done => &mut sw.data.done_rule,
    }
}

fn kind_description(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Working => "Shown when a program is busy or reports progress.",
        ActivityKind::Blocked => "Shown when a program needs you to respond.",
        ActivityKind::Error => "Shown when a program reports that something went wrong.",
        ActivityKind::Done => "Shown when a program finishes a task.",
    }
}

/// The round badge a status shows in the Notifications list and on its page.
fn status_badge(kind: ActivityKind, lit: bool, theme: &Theme) -> AnyElement {
    let fill = if lit { kind.accent_color() } else { theme.faint };
    div()
        .size(px(22.0))
        .flex_shrink_0()
        .rounded_full()
        .bg(color(fill))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.0))
        .font_weight(FontWeight::BOLD)
        .text_color(Theme::on_color(fill))
        .child(kind.glyph())
        .into_any_element()
}

/// The Program Activity heading, with the line the Mac puts under it.
fn program_activity_heading(theme: &Theme) -> Div {
    div()
        .mt(px(20.0))
        .mb(px(8.0))
        .px(px(2.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(theme.text))
                .child("Program Activity"),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(color(theme.muted))
                .child("How status from processes and agents is handled"),
        )
}

/// Sound volume as a slider from 0 to 200%, a stop every 10 points, between
/// a quiet and a loud speaker.
fn volume_slider(sw: &SettingsWindow, volume: u8, theme: &Theme, cx: &mut Context<SettingsWindow>) -> Div {
    const STOPS: usize = (200 / SOUND_VOLUME_STEP as usize) + 1;
    let selected = (usize::from(volume) + usize::from(SOUND_VOLUME_STEP / 2)) / usize::from(SOUND_VOLUME_STEP);
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(compact(IconName::Volume1).text_color(color(theme.muted)))
        .child(kit::slider(
            "notif-sound-volume",
            "Sound volume",
            STOPS,
            selected.min(STOPS - 1),
            &format!("{volume} %"),
            theme,
            Some(&sw.primary_focus("Sound volume", "notif-sound-volume", cx)),
            cx.listener(|sw, &idx: &usize, _, cx| {
                let next = idx.min(STOPS - 1) as u8 * SOUND_VOLUME_STEP;
                if sw.data.sound_volume != next {
                    sw.data.sound_volume = next;
                    sw.save_adjustment(cx);
                }
            }),
        ))
        .child(compact(IconName::Volume2).text_color(color(theme.muted)))
}

impl SettingsWindow {
    pub fn render_notifications_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hover = kit::control_hover(theme);
        let grid_cell = |pos: NotificationPosition| {
            let selected = self.data.notification_position == pos;
            let tile = div()
                .id(SharedString::from(format!("notif-pos-{}", pos.key())))
                .role(Role::RadioButton)
                .aria_label(pos.label())
                .aria_toggled(if selected { Toggled::True } else { Toggled::False })
                .w(px(28.0))
                .h(px(18.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .when(selected, |d| d.bg(color(theme.accent)).text_color(theme.on_accent()))
                .when(!selected, |d| {
                    d.bg(kit::control_bg(theme))
                        .border_1()
                        .border_color(kit::hairline(theme))
                        .hover(move |s| s.bg(hover))
                })
                .on_click(cx.listener(move |sw, _, _, cx| {
                    sw.data.notification_position = pos;
                    sw.save_and_notify(cx);
                }))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .when(selected, |d| d.child(compact(IconName::Check)));
            if selected {
                self.primary_element("Notification position", tile, cx)
            } else {
                let focus = self.control_focus(Element::id(&tile).expect("notification position id"), cx);
                self.detail_focus(focus).track(tile)
            }
        };
        let pos_picker = div()
            .id("notif-position")
            .role(Role::RadioGroup)
            .aria_label("Notification position")
            .p(px(5.0))
            .rounded(px(8.0))
            .bg(kit::well_bg(theme))
            .border_1()
            .border_color(kit::hairline(theme))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .gap(px(5.0))
                    .child(grid_cell(NotificationPosition::TopLeft))
                    .child(grid_cell(NotificationPosition::TopCenter))
                    .child(grid_cell(NotificationPosition::TopRight)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(5.0))
                    .child(grid_cell(NotificationPosition::BottomLeft))
                    .child(grid_cell(NotificationPosition::BottomCenter))
                    .child(grid_cell(NotificationPosition::BottomRight)),
            );

        let pos_sub = format!("Displayed {}", self.data.notification_position.label().to_ascii_lowercase());

        let mut col = div().flex().flex_col();
        col = col.child(kit::section_heading("In-App Notifications", false, theme)).child(kit::card(
            theme,
            vec![self.row("Notification position", Some(&pos_sub), pos_picker, theme).into_any_element()],
        ));

        col = col.child(program_activity_heading(theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Show activity in tabs",
                    None,
                    self.toggle_switch(
                        "notif-show-tabs",
                        "Show activity in tabs",
                        self.data.show_activity_in_tabs,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.show_activity_in_tabs = !sw.data.show_activity_in_tabs;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Show system notifications",
                    Some("Allow Tailscale alerts and program activity notifications. Activity notifications appear when this app isn't focused."),
                    self.toggle_switch(
                        "notif-show-system",
                        "Show system notifications",
                        self.data.show_system_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.show_system_notifications = !sw.data.show_system_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Badge Dock icon",
                    Some("Show unseen activity on supported Linux docks."),
                    self.toggle_switch(
                        "notif-dock-badge",
                        "Badge Dock icon",
                        self.data.dock_badge,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.dock_badge = !sw.data.dock_badge;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Play sounds",
                    None,
                    self.toggle_switch(
                        "notif-play-sounds",
                        "Play sounds",
                        self.data.play_sounds,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.play_sounds = !sw.data.play_sounds;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row("Sound volume", None, volume_slider(self, self.data.sound_volume, theme, cx), theme)
                    .into_any_element(),
            ],
        ));

        let mut status_rows: Vec<AnyElement> = ActivityKind::ALL
            .into_iter()
            .map(|kind| {
                let rule = self.data.activity_rule(kind);
                self.disclosure_row(
                    kind.label(),
                    SharedString::from(format!("notif-rule-{}", kind.label().to_ascii_lowercase())),
                    Some(status_badge(kind, true, theme)),
                    Some(&rule.summary()),
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| sw.navigate(Page::NotificationEvent(kind), cx)),
                )
                .into_any_element()
            })
            .collect();
        status_rows.push(
            self.row(
                "Include idle processes in activity",
                Some("Also list idle processes in Activity and idle tasks in sidebar tab status."),
                self.toggle_switch(
                    "notif-include-idle",
                    "Include idle processes in activity",
                    self.data.include_idle_processes,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.include_idle_processes = !sw.data.include_idle_processes;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );
        status_rows.push(self.animate_blocked_row(theme, cx));
        status_rows.push(
            self.row(
                "Show each process in tabs",
                Some("Keep separate process rows in Activity and list each process on tab results in Go to Anything. The tab itself shows one mark."),
                self.toggle_switch(
                    "notif-each-process",
                    "Show each process in tabs",
                    self.data.show_each_process_in_tabs,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.show_each_process_in_tabs = !sw.data.show_each_process_in_tabs;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );
        col = col.child(div().h(px(10.0))).child(kit::card(theme, status_rows));

        col = col.child(kit::section_heading("System Notifications", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Terminal notifications",
                    Some("Programs can send notifications with OSC 9 or OSC 777."),
                    self.toggle_switch(
                        "notif-terminal",
                        "Terminal notifications",
                        self.data.terminal_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.terminal_notifications = !sw.data.terminal_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Tailscale sign-in",
                    Some("When the Rex server on this computer needs you to sign in."),
                    self.toggle_switch(
                        "notif-tailscale-sign-in",
                        "Tailscale sign-in",
                        self.data.tailscale_sign_in_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.tailscale_sign_in_notifications = !sw.data.tailscale_sign_in_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Tailscale device approval",
                    Some("When the Rex server on this computer needs a tailnet admin's approval."),
                    self.toggle_switch(
                        "notif-tailscale-approval",
                        "Tailscale device approval",
                        self.data.tailscale_device_approval_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.tailscale_device_approval_notifications =
                                !sw.data.tailscale_device_approval_notifications;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Tailscale failures",
                    Some("When the Rex server on this computer reports a Tailscale error."),
                    self.toggle_switch(
                        "notif-tailscale-failure",
                        "Tailscale failures",
                        self.data.tailscale_failure_notifications,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.tailscale_failure_notifications = !sw.data.tailscale_failure_notifications;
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

    pub fn render_notification_event_subpage(
        &self,
        kind: ActivityKind,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rule = self.data.activity_rule(kind).clone();
        // Match tab_shows_state: the badge depicts the tab mark, not the other channels.
        let lit = self.data.show_activity_in_tabs && rule.enabled && rule.tabs;
        let mut rows = vec![
            self.row_with_leading(
                "Enable status",
                status_badge(kind, lit, theme),
                Some(kind_description(kind)),
                self.toggle_switch(
                    "notif-event-enabled",
                    "Enable status",
                    rule.enabled,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.enabled = !r.enabled;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Show activity in tabs",
                None,
                self.toggle_switch(
                    "notif-event-tabs",
                    "Show activity in tabs",
                    rule.tabs,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.tabs = !r.tabs;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Show system notifications",
                None,
                self.toggle_switch(
                    "notif-event-notifications",
                    "Show system notifications",
                    rule.notifications,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.notifications = !r.notifications;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Badge Dock icon",
                None,
                self.toggle_switch(
                    "notif-event-dock-badge",
                    "Badge Dock icon",
                    rule.dock_badge,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.dock_badge = !r.dock_badge;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Play sound",
                None,
                self.toggle_switch(
                    "notif-event-play-sound",
                    "Play sound",
                    rule.play_sound,
                    theme,
                    cx,
                    cx.listener(move |sw, _, _, cx| {
                        let r = rule_mut(sw, kind);
                        r.play_sound = !r.play_sound;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];

        // The Mac keeps the choice hidden while the status is silent.
        if rule.play_sound {
            let sound_menu = self.menu_is_open("notif-event-sound").then(|| {
                let items: Vec<_> = SoundChoice::OFFERED.iter().map(|&s| (s.label(), s == rule.sound)).collect();
                self.render_option_menu("notif-event-sound-menu", &items, theme, cx, move |sw, idx, _, cx| {
                    if let Some(&chosen) = SoundChoice::OFFERED.get(idx) {
                        rule_mut(sw, kind).sound = chosen;
                        sw.save_and_notify(cx);
                    }
                })
            });
            let sound_choice = rule.sound;
            let sound_volume = self.data.sound_volume;
            rows.push(
                self.row(
                    "Sound",
                    None,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(kit::dropdown(
                            self.popup_trigger(
                                "notif-event-sound-btn",
                                "Sound",
                                rule.sound.label(),
                                "notif-event-sound",
                                theme,
                                cx,
                            ),
                            sound_menu,
                        ))
                        .child(
                            self.secondary_button(
                                "notif-event-sound-preview",
                                "▶",
                                ButtonStyle::Neutral,
                                sound_volume > 0,
                                theme,
                                cx,
                                move |_, _, _| crate::notify::preview_sound(kind, sound_choice, sound_volume),
                            )
                            .map_element(|d| d.aria_label("Preview sound")),
                        ),
                    theme,
                )
                .into_any_element(),
            );
        }

        div().flex().flex_col().child(kit::card(theme, rows)).into_any_element()
    }
}
