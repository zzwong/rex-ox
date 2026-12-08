//! Shared presentation for strip pills and sidebar tab rows. The session
//! header and the Activity list have different jobs and keep their own layout.

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};

use crate::{
    activity::{SummaryMark, TabStatus, TabStatusMark as Mark},
    chrome::progress_pie,
    icons::{IconName, sized},
    motion::{Style, loop_seconds},
    theme::{Theme, color},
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
/// The working dots and the mute speaker together.
pub(crate) const WIDEST_TRAIL: f32 = MARK_W + MARK_GAP + SPEAKER_W;

/// Working and mute always use the trail. Other status marks use it when
/// there is no tile or the leading tile needs to keep its artwork clear.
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

    /// Overlay the trailing marks inside the label column, not between the
    /// column and the close button. Even a squeezed tab keeps its hit targets.
    pub(crate) fn with_status_trail(
        &mut self,
        label: impl IntoElement,
        status: &TabStatus,
        status_in_trail: bool,
        clock: Option<Instant>,
        theme: &Theme,
    ) -> AnyElement {
        self.with_fading_status_trail(label, status, status_in_trail, clock, 1.0, theme)
    }

    /// The same, with the marks drawn at `shown` opacity. The title takes
    /// back their room as they fade.
    pub(crate) fn with_fading_status_trail(
        &mut self,
        label: impl IntoElement,
        status: &TabStatus,
        status_in_trail: bool,
        clock: Option<Instant>,
        shown: f32,
        theme: &Theme,
    ) -> AnyElement {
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
            return label.into_any_element();
        }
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
                    .gap(px(MARK_GAP))
                    .opacity(shown)
                    // The Mac puts the speaker before the working dots; no capture shows its
                    // order next to the other marks, so they keep it after.
                    .when(status.muted && status.mark == Some(Mark::Working), |d| {
                        d.child(sized(IconName::VolumeOff, SPEAKER_W).text_color(color(theme.muted)))
                    })
                    .children(mark)
                    .when(status.muted && status.mark != Some(Mark::Working), |d| {
                        d.child(sized(IconName::VolumeOff, SPEAKER_W).text_color(color(theme.muted)))
                    }),
            )
            .into_any_element()
    }
}

pub(crate) fn icon_mark(mark: Option<Mark>, theme: &Theme) -> Option<AnyElement> {
    let tone = match mark? {
        Mark::Error => theme.danger,
        Mark::Done | Mark::Blocked { .. } => theme.ansi[4],
        Mark::Progress(p) => return Some(progress_pie(f32::from(p) / 100.0, color(theme.ok))),
        Mark::Working => return None,
    };
    Some(
        div()
            .size(px(7.0))
            .rounded_full()
            .border_1()
            .border_color(color(theme.chrome))
            .bg(color(tone))
            .into_any_element(),
    )
}

/// The dot a session's chip, its row in the picker and the Activity button
/// show: blue for what wants the user, red for a failure that is all there
/// is. It doesn't move: work and progress alone raise nothing.
pub(crate) fn summary_dot(mark: SummaryMark, theme: &Theme) -> Div {
    let tone = match mark {
        SummaryMark::Wanted => theme.ansi[4],
        SummaryMark::Failed => theme.danger,
    };
    div().size(px(7.0)).flex_shrink_0().rounded_full().bg(color(tone))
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
