use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};
use rex_core::control::{Disconnect, ProbeError};

use crate::{
    contrast::mix,
    icons::{IconName, sized},
    motion::{self, Style, ease_out_cubic, loop_seconds},
    settings::ToolbarBehavior,
    theme::{Theme, alpha, color},
    workspace::{Link, RESTORED, Workspace, attach_failure},
};

/// Why a window has no connection to the host it shows, which decides what
/// its stage offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HostAway {
    Paused,
    Disconnected,
}

const CHIP_TEXT_SIZE: f32 = 13.0;
const CHIP_MAX_WIDTH: f32 = 420.0;
const CHIP_PADDING: f32 = 10.0;
const CHIP_DOT: f32 = 7.0;
const CHIP_GAP: f32 = 8.0;
const CHIP_TINT: f32 = 0.12;
const CHIP_INSETS: f32 = 2.0 * CHIP_PADDING + CHIP_DOT + CHIP_GAP;
const STARTUP_LINK_W: f32 = 192.0;
const RECONNECT_DELAY: Duration = Duration::from_millis(400);

#[derive(Default)]
pub(crate) struct LinkChip {
    stage_entry: Option<Instant>,
    loss_surface: Option<ChipSurface>,
    wake: Option<(Instant, Task<()>)>,
}

impl LinkChip {
    pub(crate) fn lost(at: Instant) -> Self {
        Self { stage_entry: Some(at + RECONNECT_DELAY), ..Self::default() }
    }

    fn wake_at(&mut self, at: Option<Instant>, now: Instant, cx: &Context<Workspace>) {
        if self.wake.as_ref().map(|(at, _)| *at) == at {
            return;
        }
        self.wake = at.map(|at| {
            let timer = cx.background_executor().timer(at.saturating_duration_since(now));
            let task = cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |_, cx| cx.notify());
            });
            (at, task)
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChipSurface {
    Toolbar,
    Stage,
}

impl ChipSurface {
    fn colors(self, theme: &Theme, tone: u32, tint: f32) -> (Hsla, Hsla) {
        let backing = mix(theme.chrome, tone, tint);
        match self {
            Self::Toolbar => (alpha(tone, tint), color(theme.legible(tone, [backing, mix(theme.bg, tone, tint)]))),
            Self::Stage => (color(backing), color(theme.legible(tone, [backing]))),
        }
    }

    fn label(self, chip: Div, label: &'static str) -> AnyElement {
        let id = match self {
            Self::Toolbar => "toolbar-link-chip",
            Self::Stage => "stage-link-chip",
        };
        chip.id(id).debug_selector(|| id.into()).role(accesskit::Role::Status).aria_label(label).into_any_element()
    }
}

fn status_chip(dot: Hsla, label: SharedString, tone: u32, theme: &Theme, surface: ChipSurface) -> Div {
    let (fill, ink) = surface.colors(theme, tone, CHIP_TINT);
    div()
        .flex()
        .items_center()
        .gap(px(CHIP_GAP))
        .px(px(CHIP_PADDING))
        .h(px(24.0))
        .min_w_0()
        .max_w(px(CHIP_MAX_WIDTH))
        .rounded_full()
        .bg(fill)
        .text_color(ink)
        .child(div().size(px(CHIP_DOT)).rounded_full().bg(dot))
        .child(div().truncate().child(label))
}

fn failure_chip(failure: &attach_failure::Presentation, theme: &Theme) -> AnyElement {
    status_chip(color(theme.danger), failure.chip.into(), theme.danger, theme, ChipSurface::Toolbar)
        .id("startup-failure-chip")
        .tooltip(crate::settings_window::kit::text_tooltip(failure.tooltip().into(), theme))
        .into_any_element()
}

fn failure_icon(theme: &Theme) -> AnyElement {
    let icon = sized(IconName::Server, 22.0);
    icon.text_color(color(theme.legible(theme.danger, [theme.raised]))).into_any_element()
}

fn final_reason(reason: &Disconnect) -> &str {
    match reason {
        Disconnect::Message(reason) => reason,
        Disconnect::DevicePolicy => ProbeError::DevicePolicy.label(),
    }
}

fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().into_iter().flat_map(char::to_uppercase).chain(chars).collect()
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

fn final_chip_width(window: &mut Window, reason: &Disconnect) -> f32 {
    let label = sentence_case(first_line(final_reason(reason)));
    crate::toolbar::text_width(window, &label, CHIP_TEXT_SIZE, FontWeight::NORMAL).ceil()
        + CHIP_INSETS
        + crate::toolbar::LINK_CHIP_MARGIN
}

pub(super) fn stage_link_row(chip: AnyElement, [left, right]: [f32; 2]) -> Div {
    div().flex_none().flex().justify_end().pl(px(12.0 + left)).pr(px(12.0 + right)).pt(px(6.0)).child(chip)
}

impl Workspace {
    pub(crate) fn final_disconnect_on_stage(&self) -> bool {
        matches!(self.status(), Link::Failed(_))
            && (self.is_quick_terminal()
                || self.settings.toolbar_layout.has_sidebar()
                || self.settings.toolbar_behavior != ToolbarBehavior::AlwaysShow)
    }

    pub(super) fn final_disconnect_chip(&self, theme: &Theme) -> Option<AnyElement> {
        let Link::Failed(why) = self.status() else { return None };
        let tooltip = sentence_case(final_reason(why));
        let label = SharedString::from(first_line(&tooltip).to_owned());
        Some(
            status_chip(color(theme.danger), label.clone(), theme.danger, theme, ChipSurface::Toolbar)
                .text_size(px(CHIP_TEXT_SIZE))
                .id("final-disconnect-chip")
                .debug_selector(|| "final-disconnect-chip".into())
                .role(accesskit::Role::Status)
                .aria_label(label)
                .tooltip(crate::settings_window::kit::text_tooltip(tooltip.into(), theme))
                .into_any_element(),
        )
    }

    pub(crate) fn link_indicator_width(&self, window: &mut Window, viewport_width: f32) -> f32 {
        use crate::toolbar::{LINK_CHIP_MARGIN, LINK_W};

        match self.status() {
            Link::StartupFailed(_) => STARTUP_LINK_W,
            Link::Failed(why) => {
                // Keep room for the session and controls when a final reason is long.
                let max_width = (viewport_width * 0.4).clamp(LINK_W, CHIP_MAX_WIDTH + LINK_CHIP_MARGIN);
                final_chip_width(window, why).min(max_width)
            }
            _ => LINK_W,
        }
    }

    pub fn link_indicator(&mut self, theme: &Theme, now: Instant, animating: &mut bool) -> Option<AnyElement> {
        self.link_indicator_on(ChipSurface::Toolbar, theme, now, animating)
    }

    pub(crate) fn toolbar_shows_transient_link(&self) -> bool {
        self.toolbar.reveal.value() >= 0.5
    }

    fn link_chip_status(&self, now: Instant) -> &Link {
        match self.status() {
            Link::Restored(at) if self.link_chip.loss_surface.is_none() || now > *at + RESTORED => &Link::Up,
            status => status,
        }
    }

    pub(super) fn stage_link_indicator(
        &mut self,
        eligible: bool,
        theme: &Theme,
        animating: &mut bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let now = cx.background_executor().now();
        let fade = motion::link_chip_fade(self.motion);
        let mut wake = None;
        let opacity = if !eligible {
            0.0
        } else {
            match self.link_chip_status(now) {
                Link::Connecting => 1.0,
                Link::Lost(_) => match self.link_chip.stage_entry {
                    // A loss already shown by the toolbar doesn't need a delayed entrance.
                    _ if self.link_chip.loss_surface == Some(ChipSurface::Toolbar) => 1.0,
                    Some(start) if now < start => {
                        wake = Some(start);
                        0.0
                    }
                    Some(start) if now < start + fade => {
                        *animating = true;
                        ease_out_cubic((now - start).as_secs_f32() / fade.as_secs_f32())
                    }
                    _ => 1.0,
                },
                Link::Restored(at) => {
                    let end = *at + RESTORED;
                    let start = end - fade;
                    if now >= end {
                        0.0
                    } else if now >= start {
                        *animating = true;
                        1.0 - ease_out_cubic((now - start).as_secs_f32() / fade.as_secs_f32())
                    } else {
                        wake = (!fade.is_zero()).then_some(start);
                        1.0
                    }
                }
                _ => 0.0,
            }
        };
        self.link_chip.wake_at(wake, now, cx);
        (opacity > 0.0)
            .then(|| self.link_indicator_on(ChipSurface::Stage, theme, now, animating))
            .flatten()
            .map(|chip| div().min_w_0().opacity(opacity).child(chip).into_any_element())
    }

    fn link_indicator_on(
        &mut self,
        surface: ChipSurface,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
    ) -> Option<AnyElement> {
        let stage = surface == ChipSurface::Stage;
        let (tone, label, pulse_start) = match self.link_chip_status(now) {
            Link::Up => return None,
            Link::Restored(at) => {
                let t = now.saturating_duration_since(*at);
                let (fill, ink, icon_size) = if stage {
                    let (fill, ink) = surface.colors(theme, theme.ok, 0.14);
                    (fill, ink, 16.0)
                } else {
                    *animating = true;
                    let fade = 1.0 - ease_out_cubic((t.as_secs_f32() - 1.2).max(0.0) / 0.6);
                    let pop = ease_out_cubic((t.as_secs_f32() / 0.25).min(1.0));
                    (alpha(theme.ok, 0.14 * fade), alpha(theme.ok, fade), 16.0 + 2.0 * (1.0 - pop))
                };
                return Some(
                    surface.label(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(10.0))
                            .h(px(24.0))
                            .rounded_full()
                            .bg(fill)
                            .text_color(ink)
                            .child(sized(IconName::Check, icon_size))
                            .child("Connected"),
                        "Connected",
                    ),
                );
            }
            Link::Connecting => (theme.muted, "Connecting", 0.6),
            Link::Lost(_) => {
                self.link_chip.loss_surface.get_or_insert(surface);
                (theme.accent, "Reconnecting", 0.35)
            }
            Link::Failed(_) => return self.final_disconnect_chip(theme),
            Link::StartupFailed(_) => return self.startup_failure().map(|failure| failure_chip(&failure, theme)),
            Link::Paused { .. } => {
                return Some(
                    status_chip(color(theme.muted), "Paused".into(), theme.muted, theme, surface).into_any_element(),
                );
            }
            Link::Disconnected { .. } => {
                return Some(
                    status_chip(color(theme.muted), "Disconnected".into(), theme.muted, theme, surface)
                        .into_any_element(),
                );
            }
        };
        let dot = if stage && self.motion == Style::Off {
            color(tone)
        } else {
            if stage {
                self.ambient = true;
            } else {
                *animating = true;
            }
            alpha(tone, pulse_start + (1.0 - pulse_start) * breathe(now))
        };
        Some(surface.label(status_chip(dot, label.into(), tone, theme, surface), label))
    }

    pub(super) fn startup_failure_stage(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use attach_failure::Action;
        let Some(failure) = self.startup_failure() else { return div().into_any_element() };
        // Sidebar toolbars have no room for the chip.
        let side_chip = self.settings.toolbar_layout.has_sidebar().then(|| failure_chip(&failure, theme));
        let buttons = failure.actions.into_iter().enumerate().map(|(index, action)| {
            let disabled = matches!(action, Action::EditHost | Action::ReviewHostKey) && !failure.can_edit;
            let prominent = index == 0 && !disabled;
            div()
                .id(("startup-action", index))
                .flex_none()
                .px(px(12.0))
                .h(px(32.0))
                .flex()
                .items_center()
                .rounded(px(7.0))
                .border_1()
                .border_color(alpha(theme.faint, 0.25))
                .bg(if prominent { color(theme.accent) } else { alpha(theme.text, 0.06) })
                .text_color(if prominent { theme.on_accent() } else { color(theme.text) })
                .font_weight(FontWeight::SEMIBOLD)
                .when(disabled, |d| {
                    d.opacity(0.45).tooltip(crate::settings_window::kit::text_tooltip(
                        "This Computer has no remote host settings.".into(),
                        theme,
                    ))
                })
                .when(!disabled, |d| {
                    d.cursor_pointer().hover(|s| s.opacity(0.85)).on_click(cx.listener(move |ws, _, window, cx| {
                        ws.startup_failure_action(action, window, cx);
                    }))
                })
                .child(action.label())
        });
        let card = div()
            .w_full()
            .max_w(px(460.0))
            .flex_none()
            .p(px(24.0))
            .rounded(px(12.0))
            .bg(color(theme.raised))
            .border_1()
            .border_color(alpha(theme.faint, 0.25))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(failure_icon(theme))
            .child(div().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).child(failure.title))
            .child(div().text_color(color(theme.muted)).line_height(px(19.0)).child(failure.detail))
            .child(div().mt(px(4.0)).flex().flex_wrap().gap(px(8.0)).children(buttons));
        div()
            .size_full()
            .bg(color(theme.bg))
            .flex()
            .flex_col()
            .children(side_chip.map(|chip| stage_link_row(chip, [0.0; 2])))
            .child(
                div()
                    .id("startup-failure-stage")
                    .debug_selector(|| "startup-recovery".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .min_h_full()
                            .px(px(20.0))
                            .py(px(24.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(div().flex_1())
                            .child(card)
                            .child(div().flex_1()),
                    )
                    .map(crate::kinetic::untracked),
            )
            .into_any_element()
    }

    pub(super) fn paused_stage(
        &self,
        host_name: &str,
        away: HostAway,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on_accent = theme.on_accent();
        let quick = self.is_quick_terminal();
        let show_local = !quick && !rex_core::server::same_server(self.endpoint(), &self.local_server);
        let local_server = self.local_server.clone();
        let can_resume = self.is_configured_target(self.endpoint());
        let title = match (can_resume, away) {
            (false, _) => "Host removed".to_owned(),
            (true, HostAway::Paused) => format!("{host_name} is paused"),
            (true, HostAway::Disconnected) => format!("{host_name} is disconnected"),
        };
        let resume_label = match away {
            HostAway::Paused => format!("Resume {host_name}"),
            HostAway::Disconnected => format!("Reconnect {host_name}"),
        };

        let card = div()
            .id("paused-host-banner")
            .w(px(360.0))
            .p(px(24.0))
            .rounded(px(12.0))
            .bg(color(theme.raised))
            .border_1()
            .border_color(alpha(theme.faint, 0.25))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .size(px(40.0))
                    .rounded(px(10.0))
                    .bg(alpha(theme.muted, 0.14))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(sized(IconName::Server, 20.0).text_color(color(theme.muted))),
            )
            .child(
                div().text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).text_color(color(theme.text)).child(title),
            )
            .child(div().text_size(px(12.5)).text_color(color(theme.muted)).text_center().child(if quick {
                "To change hosts, choose Host in Settings > Interface > Quick Terminal, then reopen Quick Terminal."
            } else {
                "Disconnected from this host. Your sessions keep running on the server."
            }))
            .child(
                div()
                    .mt(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(can_resume, |d| {
                        d.child(
                            div()
                                .id("paused-resume-btn")
                                .debug_selector(|| "paused-resume-btn".into())
                                .h(px(30.0))
                                .px(px(14.0))
                                .rounded(px(7.0))
                                .bg(color(theme.accent))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(on_accent)
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(cx.listener(move |ws, _, window, cx| match away {
                                    HostAway::Paused => ws.resume_paused_host(window, cx),
                                    HostAway::Disconnected => ws.reconnect_host(window, cx),
                                }))
                                .child(resume_label),
                        )
                    })
                    .when(show_local, |d| {
                        let hover_bg = alpha(theme.text, if theme.dark { 0.12 } else { 0.10 });
                        d.child(
                            div()
                                .id("paused-local-btn")
                                .debug_selector(|| "paused-local-btn".into())
                                .h(px(30.0))
                                .px(px(14.0))
                                .rounded(px(7.0))
                                .bg(alpha(theme.text, if theme.dark { 0.08 } else { 0.06 }))
                                .border_1()
                                .border_color(alpha(theme.faint, 0.25))
                                .text_size(px(12.5))
                                .text_color(color(theme.text))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |ws, _, window, cx| {
                                    ws.switch_host(local_server.clone(), window, cx);
                                }))
                                .child("Switch to This Computer"),
                        )
                    }),
            );

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(color(theme.bg))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
            .into_any_element()
    }
}

/// 0..1, slowly in and out, for things that pulse while they wait.
fn breathe(now: Instant) -> f32 {
    (loop_seconds(now) * 2.4).sin() * 0.5 + 0.5
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marks::test_tones::{ToneProbe, faint_tones};

    #[::core::prelude::v1::test]
    fn chip_labels_read_on_their_tint() {
        for theme in [false, true].map(faint_tones) {
            for ground in [theme.chrome, theme.bg] {
                let theme = theme.clone();
                let seen = ToneProbe::new().swatches(ground, move |_, _| {
                    [theme.accent, theme.danger]
                        .map(|tone| {
                            status_chip(color(tone), "Reconnecting".into(), tone, &theme, ChipSurface::Toolbar)
                                .into_any_element()
                        })
                        .into()
                });
                assert_eq!(seen, 2 * "Reconnecting".len());
            }
        }
    }

    #[::core::prelude::v1::test]
    fn stage_chip_is_solid_and_legible_in_both_modes() {
        for theme in [false, true].map(faint_tones) {
            for (tone, tint) in [(theme.accent, CHIP_TINT), (theme.muted, CHIP_TINT), (theme.ok, 0.14)] {
                let (fill, ink) = ChipSurface::Stage.colors(&theme, tone, tint);
                let rgb = |paint: Hsla| u32::from(paint.to_rgb()) >> 8;
                assert_eq!(fill.a, 1.0, "terminal text must not show through the chip");
                assert_eq!(ink.a, 1.0);
                assert!(crate::contrast::ratio(rgb(ink), rgb(fill)) >= 4.5);
            }
        }
    }

    #[::core::prelude::v1::test]
    fn the_startup_failure_icon_reads_on_its_card() {
        for theme in [false, true].map(faint_tones) {
            let seen = ToneProbe::new().swatches(theme.raised, move |_, _| vec![failure_icon(&theme)]);
            assert_eq!(seen, 1);
        }
    }
}
