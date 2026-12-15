use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};

use crate::{
    icons::{IconName, compact, sized},
    motion::{Style as Motion, ease_out_cubic},
    settings::NotificationPosition,
    settings_window::kit::{self, ButtonStyle},
    theme::{Theme, alpha, color},
    updates::notice::{self, Action},
    workspace::Workspace,
};

const CHIP: Duration = Duration::from_millis(1100);
const TOAST: Duration = Duration::from_millis(3600);
const CHIP_TEXT_SIZE: f32 = 12.0;
const CHIP_PADDING: f32 = 10.0;
const CHIP_GAP: f32 = 6.0;

impl Workspace {
    pub(super) fn chip_overlay(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        now: Instant,
        animating: &mut bool,
    ) -> Option<AnyElement> {
        let chip = self.chip.as_ref()?;
        let t = now.duration_since(chip.start);
        if t >= CHIP {
            self.chip = None;
            return None;
        }
        *animating |= self.motion != Motion::Off;
        let presentation = chip_presentation(t, self.motion);
        let text_width = crate::toolbar::text_width(window, &chip.text, CHIP_TEXT_SIZE, FontWeight::SEMIBOLD);
        let bounds = presentation.bounds(chip.at, super::frame::content_frame(window), text_width);
        let fade = presentation.fade;
        let mut ink = theme.on_accent();
        ink.a *= fade;
        Some(
            div()
                .absolute()
                .left(bounds.origin.x)
                .top(bounds.origin.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .flex()
                .items_center()
                .gap(px(CHIP_GAP))
                .px(px(CHIP_PADDING))
                .rounded_full()
                .bg(alpha(theme.accent, 0.95 * fade))
                .text_color(ink)
                .text_size(px(CHIP_TEXT_SIZE))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .shadow(vec![BoxShadow {
                    color: alpha(theme.accent, 0.35 * fade),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(14.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(compact(chip.icon))
                .child(div().min_w_0().truncate().child(chip.text.clone()))
                .into_any_element(),
        )
    }

    /// `bars` are the heights the toolbar takes along the top and the
    /// bottom of the window.
    pub(super) fn toast_overlay(
        &mut self,
        theme: &Theme,
        bars: (f32, f32),
        now: Instant,
        animating: &mut bool,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let max_w = (viewport.width.as_f32() - 36.0).clamp(160.0, 640.0);
        let switching = self.session_switch_notice(theme, max_w, cx);
        let card = self.transfer_card(theme, now, animating, max_w, cx);
        let remote = self.remote_control_notices(theme, max_w);
        let update = self.update_notice(theme, max_w, cx);
        self.prune_toast(now, TOAST);
        self.schedule_feedback_expiry(CHIP, TOAST, cx);
        let Some(toast) = self.question_notices.toast.as_ref().or(self.toast.as_ref()) else {
            // A transfer's card on its own sits where a settled toast does.
            let (v_anchor, h_align) = toast_anchor(self.settings.notification_position, bars, 1.0);
            return (switching.is_some() || card.is_some() || !remote.is_empty() || update.is_some()).then(|| {
                notices(v_anchor, h_align)
                    .children(switching)
                    .children(card)
                    .children(remote)
                    .children(update)
                    .into_any_element()
            });
        };
        let (shown, toast_animating) =
            toast_presentation(now.duration_since(toast.start), toast.host_switch_seq.is_some(), self.motion);
        *animating |= toast_animating;
        let tone = if toast.danger { theme.danger } else { theme.accent };
        let accessible_message = toast.accessible_message;
        let question_grant = toast.question_grant.clone();
        let go = match (&toast.session, &toast.block) {
            (Some(s), Some(b)) => Some(Go::Program { session: s.clone(), block: b.clone() }),
            (Some(s), None) => Some(Go::Session(s.clone())),
            (None, Some(b)) => Some(Go::Block(b.clone())),
            (None, None) => None,
        };
        // Beside a transfer's card the toast only fades: the card keeps its
        // place, and the toast takes the next one in from the edge.
        let settled = switching.is_some() || card.is_some() || update.is_some();
        let (v_anchor, h_align) =
            toast_anchor(self.settings.notification_position, bars, if settled { 1.0 } else { shown });
        let container = notices(v_anchor, h_align).children(switching).children(card).children(remote).children(update);
        Some(
            container
                .child(
                    div()
                        .occlude()
                        .max_w(px(max_w))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(10.0))
                        .bg(alpha(theme.raised, 0.97 * shown))
                        .border_1()
                        .border_color(alpha(tone, 0.45 * shown))
                        .text_color(alpha(theme.text, shown))
                        .shadow(vec![BoxShadow {
                            color: alpha(0x000000, 0.3 * shown),
                            offset: point(px(0.0), px(6.0)),
                            blur_radius: px(20.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .child(if toast.copied {
                            sized(IconName::Check, 15.0).text_color(alpha(theme.ok, shown)).into_any_element()
                        } else {
                            div().flex_shrink_0().size(px(7.0)).rounded_full().bg(alpha(tone, shown)).into_any_element()
                        })
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .id("toast-status")
                                        .when_some(accessible_message, crate::a11y::notice_status)
                                        .when(!toast.wrap, |d| d.truncate())
                                        .child(toast.text.clone()),
                                )
                                .children(toast.detail.clone().map(|detail| {
                                    div()
                                        .when(!toast.wrap, |d| d.truncate())
                                        .text_size(px(11.5))
                                        .text_color(alpha(theme.muted, shown))
                                        .child(detail)
                                })),
                        )
                        .when(toast.copied, |d| {
                            d.child(
                                div()
                                    .id("toast-close")
                                    .role(Role::Button)
                                    .aria_label("Dismiss Notice")
                                    .on_a11y_action(accesskit::Action::Click, {
                                        let workspace = cx.weak_entity();
                                        move |_, _, cx| {
                                            let _ = workspace.update(cx, |ws, cx| ws.dismiss_toast(cx));
                                        }
                                    })
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(18.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .hover(|d| d.bg(alpha(theme.muted, 0.16 * shown)))
                                    .on_click(cx.listener(|ws, _, _, cx| ws.dismiss_toast(cx)))
                                    .child(compact(IconName::X).text_color(alpha(theme.muted, shown))),
                            )
                        })
                        .id("toast")
                        .map(|d| {
                            #[cfg(feature = "terminal-bench")]
                            let d = if toast.text.as_ref() == "Restore the other tab to this window first." {
                                // Don't expose arbitrary toast text through the lab bounds file.
                                crate::bounds::watching(d, "tab-window-refusal-toast")
                            } else {
                                d
                            };
                            crate::bounds::watching(d, "toast")
                        })
                        .when_some(question_grant, |d, grant| {
                            crate::bounds::watching(
                                d.cursor_pointer()
                                    .hover(|d| d.border_color(color(theme.accent)))
                                    .on_click(cx.listener(move |ws, _, _, cx| ws.grant_script_questions(&grant, cx))),
                                "allow-script-questions-toast",
                            )
                        })
                        .when_some(go, |d, go| {
                            d.cursor_pointer().on_click(cx.listener(move |ws, _, _, cx| {
                                match &go {
                                    Go::Program { session, block } => ws.go_to_program(session, block, cx),
                                    Go::Session(s) => ws.switch_to(s.clone()),
                                    Go::Block(b) => ws.go_to_block(b, cx),
                                }
                                ws.dismiss_toast(cx);
                            }))
                        }),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn activate_refresh_retry(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event, ClickEvent::Keyboard(_))
            && !self.overlay_has_keys(window, cx)
            && !self.question_modal(window)
        {
            self.surface.focus.focus(window, cx);
        }
        self.retry_refresh(cx);
    }

    fn session_switch_notice(&mut self, theme: &Theme, max_w: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (choice, message) = if let Some((choice, name)) = self.session_switch_progress(cx) {
            (Some(choice), format!("Opening {name}…"))
        } else {
            (None, self.refresh_notice(cx)?.to_owned())
        };
        let retry = (choice.is_none() && self.refresh_stalled()).then(|| {
            kit::dialog_button(
                "retry-session-refresh",
                "Retry",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(Self::activate_refresh_retry),
            )
            // The button can disappear between the press and release.
            .map_element(|button| button.capture_any_mouse_down(|_, window, _| window.prevent_default()))
        });
        let cancel = choice.filter(|&choice| self.can_cancel_choice(choice)).map(|choice| {
            kit::dialog_button(
                "cancel-session-switch",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(move |ws, _, window, cx| {
                    if ws.cancel_session_choice(choice, cx) {
                        ws.surface.focus.focus(window, cx);
                    }
                }),
            )
            .map_element(|button| crate::bounds::watching(button.flex_shrink_0(), "cancel-session-switch"))
        });
        Some(
            div()
                .id("session-switch")
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .max_w(px(max_w.min(440.)))
                .flex()
                .items_center()
                .gap(px(14.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(10.))
                .bg(color(theme.raised))
                .border_1()
                .border_color(alpha(theme.accent, 0.45))
                .text_color(color(theme.text))
                .child(
                    div()
                        .id("session-switch-status")
                        .role(Role::Status)
                        .aria_label(format!("{message} Terminal input paused."))
                        .a11y_synthetic_children(|tree| tree.parent_node().set_live(accesskit::Live::Polite))
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(message))
                        .child(div().text_size(px(11.5)).text_color(color(theme.muted)).child("Terminal input paused")),
                )
                .children(cancel)
                .children(retry)
                .into_any_element(),
        )
    }

    fn update_notice(&self, theme: &Theme, max_w: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = notice::card(self.surface.window_handle, cx)?;
        let message = card.message.clone();
        let status = div()
            .id("update-notice-status")
            .role(Role::Status)
            .aria_label(message.clone())
            .a11y_synthetic_children(|tree| tree.parent_node().set_live(accesskit::Live::Polite))
            .child(message);
        // The step that changes this copy leads when the card has one.
        let primary = if card.actions.contains(&Action::Install) { Action::Install } else { Action::WhatsNew };
        let actions =
            div().flex().flex_wrap().justify_end().gap(px(6.)).children(card.actions.iter().copied().map(|action| {
                let version = card.version.clone();
                let style = if action == primary { ButtonStyle::Primary } else { ButtonStyle::Neutral };
                kit::dialog_button(
                    action.id(),
                    action.label(),
                    style,
                    true,
                    theme,
                    cx.listener(move |ws, _, window, cx| {
                        if notice::dispatch(window.window_handle(), action, &version, cx) {
                            match action {
                                Action::Install => {
                                    if ws.open_about_and_check(&version, window, cx) {
                                        notice::retire(&version, cx);
                                        ws.surface.focus.focus(window, cx);
                                    }
                                }
                                Action::Copy => {
                                    ws.toast("Copied update command.", false);
                                    cx.notify();
                                }
                                Action::Later => ws.surface.focus.focus(window, cx),
                                Action::WhatsNew => (),
                            }
                        }
                    }),
                )
                .map_element(|button| {
                    let focus = color(theme.text);
                    crate::bounds::watching(
                        button
                            .focus_visible(move |button| button.border_color(focus))
                            .debug_selector(move || action.id().into()),
                        action.id(),
                    )
                })
            }));
        Some(
            crate::bounds::watching(
                div()
                    .id("update-notice")
                    .track_focus(&card.focus)
                    .occlude()
                    .max_w(px(max_w.min(360.)))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(color(theme.raised))
                    .border_1()
                    .border_color(alpha(theme.accent, 0.45))
                    .text_color(color(theme.text))
                    .shadow(vec![BoxShadow {
                        color: alpha(0x000000, 0.3),
                        offset: point(px(0.), px(6.)),
                        blur_radius: px(20.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(status)
                    .child(div().text_color(color(theme.muted)).child(card.detail))
                    .child(actions),
                "update-notice",
            )
            .into_any_element(),
        )
    }
}

#[derive(Debug, PartialEq)]
struct ChipPresentation {
    rise: f32,
    fade: f32,
    height: f32,
}

impl ChipPresentation {
    /// Pointer positions include the frame inset. The overlay's coordinates start inside it.
    fn bounds(&self, at: Point<Pixels>, frame: Bounds<Pixels>, text_width: f32) -> Bounds<Pixels> {
        let at = at - frame.origin;
        let margin = px(6.0);
        let width = px(text_width.ceil() + crate::icons::COMPACT + CHIP_GAP + 2.0 * CHIP_PADDING)
            .min((frame.size.width - margin * 2.0).max(px(0.0)));
        let height = px(self.height);
        let left = (at.x - width / 2.0).clamp(margin, (frame.size.width - width - margin).max(margin));
        let top = (at.y - px(34.0 + self.rise)).clamp(margin, (frame.size.height - height - margin).max(margin));
        Bounds { origin: point(left, top), size: size(width, height) }
    }
}

fn chip_presentation(age: Duration, motion: Motion) -> ChipPresentation {
    const RISE: f32 = 22.0;
    const HEIGHT: f32 = 24.0;
    if motion == Motion::Off {
        return ChipPresentation { rise: RISE, fade: 1.0, height: HEIGHT };
    }
    let p = age.as_secs_f32() / CHIP.as_secs_f32();
    let rise = ease_out_cubic(p * 2.5) * RISE;
    let fade = 1.0 - ease_out_cubic((p - 0.55) / 0.45);
    let pop = ease_out_cubic(p * 6.0);
    ChipPresentation { rise, fade, height: HEIGHT * (0.85 + 0.15 * pop) }
}

fn toast_presentation(age: Duration, pending_switch: bool, motion: Motion) -> (f32, bool) {
    if motion == Motion::Off {
        return (1.0, false);
    }
    const ENTRANCE: Duration = Duration::from_millis(280);
    let t = age.as_secs_f32();
    let enter = ease_out_cubic((t / ENTRANCE.as_secs_f32()).min(1.0));
    if pending_switch {
        return (enter, age < ENTRANCE);
    }
    let exit = ease_out_cubic(((t - (TOAST.as_secs_f32() - 0.35)) / 0.35).max(0.0));
    (enter * (1.0 - exit), true)
}

#[cfg(test)]
mod presentation_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn reduced_motion_keeps_notices_and_chips_fully_shown_until_expiry() {
        for age in [Duration::ZERO, Duration::from_millis(100), TOAST - Duration::from_millis(1)] {
            for pending in [false, true] {
                assert_eq!(toast_presentation(age, pending, Motion::Off), (1.0, false));
            }
        }
        let settled = ChipPresentation { rise: 22.0, fade: 1.0, height: 24.0 };
        for age in [Duration::ZERO, CHIP / 2, CHIP - Duration::from_millis(1)] {
            assert_eq!(chip_presentation(age, Motion::Off), settled);
        }
    }

    #[::core::prelude::v1::test]
    fn copy_confirmation_fits_at_the_first_row_and_both_sides_of_the_frame() {
        let frame = Bounds { origin: point(px(20.0), px(20.0)), size: size(px(480.0), px(320.0)) };
        let chip = chip_presentation(Duration::ZERO, Motion::Off);
        for x in [1.0, 479.0] {
            let at = frame.origin + point(px(x), px(12.0));
            let b = chip.bounds(at, frame, 140.0);
            assert_eq!(b.top(), px(6.0));
            assert!(b.left() >= px(6.0) && b.right() <= frame.size.width - px(6.0));
            assert!(b.size.width > px(140.0));
        }
        let long = chip.bounds(frame.center(), frame, 700.0);
        assert_eq!(long.left(), px(6.0));
        assert_eq!(long.right(), frame.size.width - px(6.0));
        assert_eq!(long.top(), px(104.0));
    }

    #[::core::prelude::v1::test]
    fn enabled_styles_animate_chips_and_toasts_and_keep_pending_switches_visible() {
        for style in [Motion::Snappy, Motion::Natural] {
            let first = chip_presentation(Duration::ZERO, style);
            let settled = chip_presentation(CHIP / 2, style);
            assert!(first.rise < settled.rise && first.height < settled.height);
            assert!(chip_presentation(CHIP - Duration::from_millis(100), style).fade < settled.fade);

            assert_eq!(toast_presentation(Duration::ZERO, true, style), (0.0, true));
            let (opacity, animating) = toast_presentation(Duration::from_millis(100), true, style);
            assert!(opacity > 0.0 && opacity < 1.0 && animating);
            for age in [Duration::from_millis(280), TOAST - Duration::from_millis(1), TOAST * 5] {
                assert_eq!(toast_presentation(age, true, style), (1.0, false));
            }
            let (opacity, animating) = toast_presentation(TOAST - Duration::from_millis(100), false, style);
            assert!(opacity > 0.0 && opacity < 1.0 && animating);
        }
    }
}

/// Where toasts and a transfer's card stack, the first nearest the edge
/// they are anchored to.
fn notices(v_anchor: VerticalAnchor, h_align: HorizontalAlign) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .px(px(18.0))
        .flex()
        .gap(px(8.0))
        .map(|d| match v_anchor {
            VerticalAnchor::Top(y) => d.top(px(y)).flex_col(),
            VerticalAnchor::Bottom(y) => d.bottom(px(y)).flex_col_reverse(),
        })
        .map(|d| match h_align {
            HorizontalAlign::Left => d.items_start(),
            HorizontalAlign::Center => d.items_center(),
            HorizontalAlign::Right => d.items_end(),
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HorizontalAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum VerticalAnchor {
    Top(f32),
    Bottom(f32),
}

fn toast_anchor(pos: NotificationPosition, (top, bottom): (f32, f32), shown: f32) -> (VerticalAnchor, HorizontalAlign) {
    let v = match pos {
        NotificationPosition::TopLeft | NotificationPosition::TopCenter | NotificationPosition::TopRight => {
            VerticalAnchor::Top(top + 8.0 + 10.0 * shown)
        }
        NotificationPosition::BottomLeft | NotificationPosition::BottomCenter | NotificationPosition::BottomRight => {
            VerticalAnchor::Bottom(bottom + 18.0 + 14.0 * shown)
        }
    };
    let h = match pos {
        NotificationPosition::TopLeft | NotificationPosition::BottomLeft => HorizontalAlign::Left,
        NotificationPosition::TopCenter | NotificationPosition::BottomCenter => HorizontalAlign::Center,
        NotificationPosition::TopRight | NotificationPosition::BottomRight => HorizontalAlign::Right,
    };
    (v, h)
}

/// Where clicking a toast goes.
enum Go {
    Program { session: String, block: String },
    Session(String),
    Block(String),
}

#[cfg(test)]
mod tests;
