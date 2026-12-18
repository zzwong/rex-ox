//! Shared presentation for strip pills and sidebar tab rows. The session
//! header and the Activity list have different jobs and keep their own layout.

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};

use crate::{
    activity::{SummaryMark, TabStatus, TabStatusMark as Mark},
    chrome::progress_pie,
    icons::{IconName, sized},
    motion::{Style, loop_seconds},
    theme::{Theme, alpha, color},
    workspace::Workspace,
};

const HOLD: f32 = 1.05;
const FADE: f32 = 0.24;
const HALF_CYCLE: f32 = HOLD + FADE;
const MARK_W: f32 = 14.0;
const SPEAKER_W: f32 = 13.0;
const MARK_GAP: f32 = 3.0;
/// What the trail keeps clear between itself and the title.
pub(crate) const TRAIL_GAP: f32 = 4.0;
/// How far a scrim over the end of a title fades in, matching the toolbar's title fade.
pub(crate) const SCRIM_FADE: f32 = 14.0;
/// Solid scrim between that fade and what sits on it.
pub(crate) const SCRIM_GAP: f32 = 4.0;
/// The working dots and the mute speaker together.
pub(crate) const WIDEST_TRAIL: f32 = MARK_W + MARK_GAP + SPEAKER_W;

/// Working and mute always use the trail. Other status marks use it when
/// there is no icon tile.
pub(crate) fn trail_width(status: &TabStatus, status_in_trail: bool) -> f32 {
    let mark = status.mark.is_some_and(|m| m == Mark::Working || status_in_trail);
    let speaker = if status.muted { SPEAKER_W + if mark { MARK_GAP } else { 0.0 } } else { 0.0 };
    if mark { MARK_W + speaker } else { speaker }
}

/// The title occupies the same box at both ends of the fade. Empty (or
/// identical) messages never start a clock. Reduced motion favors the
/// actionable text, not the name the user already knows.
fn title_decision(
    title: &str,
    message: Option<&str>,
    enabled: bool,
    moving: bool,
    seconds: f32,
) -> Option<(f32, Option<Duration>)> {
    if !enabled {
        return None;
    }
    message.filter(|m| !m.trim().is_empty() && *m != title)?;
    if !moving {
        return Some((1.0, None));
    }
    let phase = seconds % (2.0 * HALF_CYCLE);
    let blend = ((phase % HALF_CYCLE - HOLD) / FADE).clamp(0.0, 1.0);
    let opacity = if phase < HALF_CYCLE { 1.0 - blend } else { blend };
    // Sleep through the hold; only the short crossfade needs intermediate frames.
    let until_fade = HOLD - seconds % HALF_CYCLE;
    Some((opacity, Some(Duration::from_secs_f32(until_fade.max(FADE / 4.0)))))
}

impl Workspace {
    pub(crate) fn status_title(&mut self, title: &str, label: Div, status: &TabStatus, clock: Option<Instant>) -> Div {
        let message = status.message.as_deref();
        let moving = clock.is_some() && self.motion != Style::Off;
        let seconds = clock.map_or(0.0, loop_seconds);
        let Some((blend, frame)) = title_decision(title, message, self.settings.animate_blocked_tabs, moving, seconds)
        else {
            return label;
        };
        if let Some(frame) = frame {
            self.request_status_frame(frame);
        }
        div()
            .flex_1()
            .min_w_0()
            .relative()
            .overflow_hidden()
            .child(label.opacity(1.0 - blend))
            .child(div().absolute().inset_0().truncate().opacity(blend).child(message.unwrap_or_default().to_owned()))
    }

    /// Trailing marks inside the label column at `shown` opacity, so a squeezed tab keeps its hit targets.
    pub(crate) fn with_fading_status_trail(
        &mut self,
        label: impl IntoElement,
        status: &TabStatus,
        status_in_trail: bool,
        clock: Option<Instant>,
        shown: f32,
        theme: &Theme,
    ) -> AnyElement {
        let Some(marks) = self.trail_marks(status, status_in_trail, clock, theme) else {
            return label.into_any_element();
        };
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(div().flex().pr(px((trail_width(status, status_in_trail) + TRAIL_GAP) * shown)).child(label))
            // Clip the status strip, not the label: the inline editor paints outside its box.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .overflow_hidden()
                    .flex()
                    .justify_end()
                    .items_center()
                    .opacity(shown)
                    .child(marks),
            )
            .into_any_element()
    }

    /// A sidebar row's trail, which moves left of the close button on its own scrim while the button is out.
    pub(crate) fn with_covering_status_trail(
        &mut self,
        label: impl IntoElement,
        status: &TabStatus,
        status_in_trail: bool,
        clock: Option<Instant>,
        cover: TrailCover,
        theme: &Theme,
    ) -> AnyElement {
        let Some(marks) = self.trail_marks(status, status_in_trail, clock, theme) else {
            return label.into_any_element();
        };
        let TrailCover { shift, fill, shown } = cover;
        let moved = shift > 0.0;
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(div().flex().pr(px(trail_width(status, status_in_trail) + TRAIL_GAP)).child(label))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .overflow_hidden()
                    .flex()
                    .justify_end()
                    .items_center()
                    .when(moved, |d| d.child(scrim_fade(fill, shown)))
                    .child(marks.h_full().when(moved, |d| d.bg(alpha(fill, shown))))
                    .when(moved, |d| d.child(div().h_full().w(px(shift)).flex_shrink_0().bg(alpha(fill, shown)))),
            )
            .into_any_element()
    }

    /// The working dots, status mark and mute speaker, or `None` when the tab shows none.
    fn trail_marks(
        &mut self,
        status: &TabStatus,
        status_in_trail: bool,
        clock: Option<Instant>,
        theme: &Theme,
    ) -> Option<Div> {
        let mark = if status.mark == Some(Mark::Working) {
            if clock.is_some() {
                self.status_tick();
            }
            Some(crate::status_motion::working_dots(
                color(theme.muted),
                clock.unwrap_or_else(Instant::now),
                clock.is_some() && self.motion != Style::Off,
            ))
        } else if status_in_trail {
            icon_mark(status.mark, theme)
        } else {
            None
        };
        if mark.is_none() && !status.muted {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(MARK_GAP))
                // No capture shows the Mac's speaker beside the other marks, so it stays after them.
                .when(status.muted && status.mark == Some(Mark::Working), |d| {
                    d.child(sized(IconName::VolumeOff, SPEAKER_W).text_color(color(theme.muted)))
                })
                .children(mark)
                .when(status.muted && status.mark != Some(Mark::Working), |d| {
                    d.child(sized(IconName::VolumeOff, SPEAKER_W).text_color(color(theme.muted)))
                }),
        )
    }
}

/// Where a trail moves while the close button is out: `shift` left, on `fill` at `shown` opacity.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TrailCover {
    pub shift: f32,
    pub fill: u32,
    pub shown: f32,
}

/// The left edge of a scrim, so the letters under it fade out instead of stopping hard.
pub(crate) fn scrim_fade(fill: u32, shown: f32) -> Div {
    div().h_full().w(px(SCRIM_FADE)).flex_shrink_0().bg(linear_gradient(
        90.0,
        linear_color_stop(alpha(fill, 0.0), 0.0),
        linear_color_stop(alpha(fill, shown), 1.0),
    ))
}

pub(crate) fn icon_mark(mark: Option<Mark>, theme: &Theme) -> Option<AnyElement> {
    let badge = match mark? {
        Mark::Blocked { .. } => SummaryMark::Blocked,
        Mark::Error => SummaryMark::Failed,
        Mark::Done => SummaryMark::Done,
        Mark::Progress(p) => return Some(progress_pie(f32::from(p) / 100.0, color(theme.ok))),
        Mark::Working => return None,
    };
    Some(status_badge(badge, theme).border_1().border_color(color(theme.chrome)).into_any_element())
}

/// Use the same silhouettes on the tab and on controls that summarize it.
/// The strokes stay legible even when the theme gives both states one color.
pub(crate) fn status_badge(mark: SummaryMark, theme: &Theme) -> Div {
    let tone = if mark == SummaryMark::Failed { theme.danger } else { theme.ansi[4] };
    let badge = div().flex_shrink_0().bg(color(tone));
    let stroke = |h| div().w(px(1.5)).h(px(h)).bg(Theme::on_color(tone));
    let symbol = badge.size(px(10.0)).flex().items_center().justify_center().gap(px(1.0));
    match mark {
        SummaryMark::Blocked => symbol.rounded(px(2.5)).child(stroke(5.0)).child(stroke(5.0)),
        SummaryMark::Failed => symbol.rounded_full().flex_col().child(stroke(3.5)).child(stroke(1.5)),
        SummaryMark::Done => symbol.size(px(7.0)).rounded_full(),
    }
}

#[cfg(test)]
mod tests {
    use super::{MARK_W, Mark, TabStatus, WIDEST_TRAIL, title_decision, trail_width};

    #[::core::prelude::v1::test]
    fn progress_and_dots_reserve_space_in_the_trail_only_when_routed_there() {
        for mark in [Mark::Progress(50), Mark::Done, Mark::Error] {
            let status = TabStatus { mark: Some(mark), ..TabStatus::default() };
            assert_eq!(trail_width(&status, false), 0.0);
            assert_eq!(trail_width(&status, true), MARK_W);
        }
        let working_and_muted = TabStatus { mark: Some(Mark::Working), muted: true, message: None };
        for status_in_trail in [false, true] {
            assert_eq!(trail_width(&working_and_muted, status_in_trail), WIDEST_TRAIL);
        }
    }

    #[::core::prelude::v1::test]
    fn only_a_distinct_blocked_message_replaces_the_title() {
        for message in [None, Some(""), Some("   "), Some("deploy")] {
            assert_eq!(title_decision("deploy", message, true, true, 0.0), None);
        }
        for moving in [false, true] {
            assert_eq!(title_decision("deploy", Some("Approve?"), false, moving, 0.0), None);
        }
        let opacity = |moving, t| {
            let (opacity, frame) = title_decision("deploy", Some("Approve?"), true, moving, t).unwrap();
            assert_eq!(frame.is_some(), moving);
            opacity
        };
        for t in [0.0, 1.17, 1.5, 2.5, 3.0] {
            assert_eq!(opacity(false, t), 1.0);
        }
        assert_eq!(opacity(true, 0.1), 1.0);
        assert!((0.4..0.6).contains(&opacity(true, 1.17)));
        assert_eq!(opacity(true, 1.5), 0.0);
        assert!((0.4..0.6).contains(&opacity(true, 2.46)));
        assert_eq!(opacity(true, 3.0), 1.0);
    }
}
