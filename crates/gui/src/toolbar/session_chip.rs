//! The session chip and its host subtitle.

use std::time::Instant;

use gpui_kit::{prelude::*, *};

use super::{CHANGE_SESSION, CHIP_GLYPH, CHIP_H, CHIP_MAX_LABEL, Claim, HOST_LABEL_SIZE};
use crate::{
    activity::SummaryMark,
    chrome,
    icons::{IconName, icon},
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::{Command, Workspace},
};

impl Workspace {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn session_chip(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        width: f32,
        session: String,
        host: Option<String>,
        renaming: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let open = self.switcher_is_open();
        let hover = self.hover_amount("chip", now, animating);
        let press = self.toolbar.chip_press.step(self.motion, now).clamp(0.0, 1.0);
        *animating |= !self.toolbar.chip_press.settled();
        let elsewhere = self.elsewhere_summary();
        let lit = open || hover > 0.5;
        let ink = if lit { theme.text } else { theme.muted };
        let glyph = if rex_core::server::same_server(self.endpoint(), &self.local_server) {
            IconName::Monitor
        } else if host.is_some() {
            IconName::Globe
        } else {
            IconName::Layers2
        };
        let stacked = host.is_some() && !renaming;
        let session_name = session.clone();
        let label = div()
            .min_w_0()
            .when(!stacked, |d| d.flex_1())
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(if stacked { theme.text } else { ink }))
            .child(session);
        let key = format!("s:{}", self.shown_id());
        let here = !self.settings.toolbar_layout.has_sidebar();
        let chip_alpha = if open { 1.0 } else { 0.6 * hover };
        let fill = mix(theme.chrome, theme.raised, chip_alpha);
        let label = self.label_or_editor(&key, label, here, theme, [fill, theme.chrome, fill], now, animating, cx);
        // The inline editor needs the chip's height to itself.
        let label = match host.filter(|_| stacked) {
            Some(host) => remote_session_labels(label, host, theme).flex_1().into_any_element(),
            None => label,
        };
        div()
            .id("session-chip")
            .role(Role::Button)
            .aria_label(CHANGE_SESSION)
            .aria_description(session_name)
            .aria_expanded(open)
            .flex_shrink_0()
            .w(px(width))
            .overflow_hidden()
            .h(px(CHIP_H - 4.0 * press))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(9.0))
            .bg(alpha(theme.raised, chip_alpha))
            .when(!renaming, |d| self.focusable_toolbar_button(d, theme))
            .cursor_pointer()
            .on_hover(chrome::hover_tracker("chip".into()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, _, _, cx| {
                    ws.toolbar.claim = Some(Claim::Chip);
                    ws.toolbar.chip_press.snap(1.0);
                    ws.toolbar.chip_press.set(0.0);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|ws, _, window, cx| {
                    cx.stop_propagation();
                    ws.settle_open(window, cx);
                    ws.open_switcher(window, cx);
                }),
            )
            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_switcher(window, cx)))
            .child(session_glyph(glyph, theme, ink, elsewhere))
            .child(label)
            .map(|d| crate::bounds::watching(d, "session-chip"))
            // The picker hangs from the chip, so the chip keeps its tooltip
            // out of the way while the picker is open.
            .map(|d| {
                if open {
                    d
                } else {
                    chrome::command_tip(
                        d,
                        "session-chip",
                        CHANGE_SESSION,
                        &Command::OpenSessions,
                        &self.keys,
                        self.settings.toolbar_layout.is_below(),
                        theme,
                    )
                }
            })
    }
}

pub(crate) fn remote_session_labels(label: AnyElement, host: String, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .justify_center()
        .min_w_0()
        .max_w(px(CHIP_MAX_LABEL))
        .line_height(px(15.0))
        .child(label)
        .child(
            div()
                .truncate()
                .text_size(px(HOST_LABEL_SIZE))
                .line_height(px(12.0))
                .text_color(color(theme.muted))
                .child(host),
        )
}

/// The session's icon, with a badge when another session has something for
/// the user.
fn session_glyph(glyph: IconName, theme: &Theme, ink: u32, news: Option<SummaryMark>) -> impl IntoElement {
    let dot = news.map(|mark| {
        crate::tab_status::status_badge(mark, theme)
            .absolute()
            .top(px(-3.0))
            .right(px(-4.0))
            .border_1()
            .border_color(color(theme.chrome))
    });
    div()
        .relative()
        .w(px(CHIP_GLYPH))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .text_color(color(ink))
        .child(icon(glyph))
        .children(dot)
}
