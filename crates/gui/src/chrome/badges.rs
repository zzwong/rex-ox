use std::time::Instant;

use gpui_kit::{prelude::*, *};

use crate::{
    activity::{Record, State},
    icons::{IconName, sized},
    motion::{ease_out_cubic, loop_seconds},
    status_motion::working_dots,
    theme::{Theme, alpha, color},
};

pub(crate) fn tab_shortcut_badge(
    label: &str,
    free: f32,
    right: f32,
    row_height: f32,
    theme: &Theme,
    window: &mut Window,
) -> Option<Div> {
    const TEXT: f32 = 11.0;
    const HEIGHT: f32 = 16.0;
    let width = (crate::toolbar::text_width(window, label, TEXT, FontWeight::SEMIBOLD).ceil() + 8.0).max(16.0);
    // Use only empty chrome: revealing a hint must not reflow or cover tab content.
    (width <= free).then(|| {
        div()
            .absolute()
            .top(px((row_height - HEIGHT) / 2.0))
            .right(px(right))
            .w(px(width))
            .h(px(HEIGHT))
            .rounded(px(4.0))
            .bg(color(crate::themes::mix(theme.raised, theme.text, 0.13)))
            .text_color(color(theme.text))
            .text_size(px(TEXT))
            .font_weight(FontWeight::SEMIBOLD)
            .flex()
            .items_center()
            .justify_center()
            .child(Text::new_inaccessible(label.to_owned().into()))
    })
}

pub(crate) fn tab_title_width(
    title: &str,
    message: Option<&str>,
    size: f32,
    weight: FontWeight,
    window: &mut Window,
) -> Option<f32> {
    // A multiline label isn't a single run of text in the title column.
    if title.contains('\n') || message.is_some_and(|m| m.contains('\n')) {
        return None;
    }
    let title = crate::toolbar::text_width(window, title, size, weight);
    Some(title.max(message.map_or(0.0, |m| crate::toolbar::text_width(window, m, size, weight))))
}

pub fn activity_badge(r: &Record, now: Instant, theme: &Theme, moving: bool) -> AnyElement {
    tab_activity_badge(r, None, now, theme, moving)
}

/// A tab's activity: dots while working, a pulse while blocked, a check
/// that pops in when done, a mark that shakes once on failure.
fn tab_activity_badge(r: &Record, arrived: Option<Instant>, now: Instant, theme: &Theme, moving: bool) -> AnyElement {
    let age = arrived.map_or(10.0, |at| now.duration_since(at).as_secs_f32());
    let size = px(14.0);
    let frame = div().size(size).flex_shrink_0().relative().flex().items_center().justify_center();
    match r.state {
        State::Working => working_dots(color(theme.muted), now, moving),
        State::Blocked => {
            let blue = theme.ansi[4];
            let halo = moving.then(|| {
                let pulse = (loop_seconds(now) * 3.0).sin() * 0.5 + 0.5;
                div().absolute().size(px(10.0 + 4.0 * pulse)).rounded_full().bg(alpha(blue, 0.25 * (1.0 - pulse)))
            });
            let glyph = match r.kind.as_deref() {
                Some("question") => "?",
                Some("auth") => "•",
                _ => "!",
            };
            frame
                .children(halo)
                .child(
                    div()
                        .size(px(12.0))
                        .rounded_full()
                        .bg(color(blue))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(Theme::on_color(blue))
                        .child(glyph),
                )
                .into_any_element()
        }
        State::Done => {
            // Overshoots a little and settles.
            let p = (age / 0.35).min(1.0);
            let scale = 1.0 + 0.35 * (p * std::f32::consts::PI).sin() * (1.0 - p);
            frame
                .child(
                    div()
                        .text_color(color(theme.ok))
                        .child(sized(IconName::Check, 16.0 * scale.max(0.4) * ease_out_cubic(p * 2.0).max(0.3))),
                )
                .into_any_element()
        }
        State::Error => {
            let shake = if moving && age < 0.45 { (age * 40.0).sin() * 3.0 * (1.0 - age / 0.45) } else { 0.0 };
            frame
                .child(
                    div()
                        .ml(px(shake))
                        .size(px(12.0))
                        .rounded_full()
                        .bg(color(theme.danger))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(Theme::on_color(theme.danger))
                        .child("!"),
                )
                .into_any_element()
        }
        State::Idle => frame.child(div().size(px(6.0)).rounded_full().bg(alpha(theme.faint, 0.7))).into_any_element(),
    }
}

/// How far a working program has got, `v` from 0 to 1, in the place the
/// working dots take: a pie filling clockwise from twelve o'clock inside a
/// ring. Unlike the dots it is still while the figure is.
pub fn progress_pie(v: f32, ink: Hsla) -> AnyElement {
    let percent = (v.clamp(0.0, 1.0) * 100.0).round() as u8;
    div()
        .size(px(14.0))
        .flex_shrink_0()
        .rounded_full()
        .border_1()
        .border_color(ink.opacity(0.55))
        .flex()
        .items_center()
        .justify_center()
        .when(percent > 0, |d| d.child(svg().path(pie_path(percent)).size(px(PIE_SIDE)).text_color(ink)))
        .into_any_element()
}

/// The pie's inside, which leaves a pixel of ground between it and the
/// ring so the two stay apart at 1x.
const PIE_SIDE: f32 = 12.0;
const PIE_PREFIX: &str = "progress/pie-";

fn pie_path(percent: u8) -> SharedString {
    format!("{PIE_PREFIX}{}.svg", percent.min(100)).into()
}

/// The pie for a whole percentage, drawn as an SVG rather than a path on
/// the scene: SVGs are rasterized with smooth edges, where a scene path
/// gets only the GPU's multisampling, which leaves a disc this small
/// visibly stepped. Whole percentages keep the images rasterized to 101.
pub fn pie_svg(path: &str) -> Option<Vec<u8>> {
    let percent: u8 = path.strip_prefix(PIE_PREFIX)?.strip_suffix(".svg")?.parse().ok().filter(|p| *p <= 100)?;
    let (c, r) = (PIE_SIDE / 2.0, PIE_SIDE / 2.0 - 1.0);
    let shape = match percent {
        0 => String::new(),
        100 => format!(r#"<circle cx="{c}" cy="{c}" r="{r}"/>"#),
        p => {
            let a = std::f32::consts::TAU * f32::from(p) / 100.0;
            let (x, y) = (c + r * a.sin(), c - r * a.cos());
            let large = u8::from(p > 50);
            format!(r#"<path d="M{c} {c}V{top}A{r} {r} 0 {large} 1 {x:.3} {y:.3}Z"/>"#, top = c - r)
        }
    };
    Some(
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{PIE_SIDE}" height="{PIE_SIDE}" viewBox="0 0 {PIE_SIDE} {PIE_SIDE}">{shape}</svg>"#
        )
        .into_bytes(),
    )
}

#[cfg(test)]
mod tests;
