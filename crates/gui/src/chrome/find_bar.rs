use std::time::Instant;

use gpui_kit::{component::input::Input, prelude::*, *};

use super::{TITLE_H, command_tip, plain_tip};
use crate::{
    a11y::Control,
    find::{FindDirection, MatchCount},
    icons::{IconName, compact},
    motion::ease_out_cubic,
    theme::{Theme, alpha, color},
    workspace::{SurfaceKey, Workspace},
};

pub const FIND_BAR_H: f32 = 38.0;
pub const FIND_INSET: f32 = 12.0;
const FIND_ARROWS: [(&str, IconName, &str, FindDirection); 2] = [
    ("find-up", IconName::ChevronUp, "Find Previous", FindDirection::Previous),
    ("find-down", IconName::ChevronDown, "Find Next", FindDirection::Next),
];

impl Workspace {
    /// The find bar, anchored inside the pane it searches while avoiding its
    /// corners when the selected match sits under one.
    pub(crate) fn find_overlay(
        &mut self,
        theme: &Theme,
        frame_origin: Point<Pixels>,
        now: Instant,
        animating: &mut bool,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let f = self.active_find()?;
        let surface = self.pane_overlay_surface(&f.block);
        let since = now.duration_since(f.opened).as_secs_f32();
        let enter = if self.motion == crate::motion::Style::Off { 1.0 } else { ease_out_cubic(since / 0.2) };
        *animating |= enter < 1.0;
        let empty = f.input.read(cx).value().is_empty();
        let count = find_count(empty || !f.has_search(), f.total, f.selected);
        let none = f.total == 0 && !count.is_empty();
        let (status, live) = if empty {
            ("Enter text to find".into(), false)
        } else if let Some((count, live)) = f.match_feedback() {
            (find_status(count), live)
        } else {
            ("Searching for matches".into(), false)
        };
        let input = f.input.entity_id();
        let mut pane = self.painted_bounds(&f.block).unwrap_or(self.surface.stage_area);
        let top_inset = self.pane_inset(&f.block, pane);
        pane.origin -= frame_origin;
        let bar_w = find_bar_width(pane, viewport);
        let avoid = f.hits.iter().find(|h| h.selected).and_then(|h| {
            let m = self.surface.metrics.as_ref()?;
            let o = crate::stage::text_origin(m, pane, top_inset, self.settings.terminal_anchoring);
            let cols = f32::from(h.to.saturating_sub(h.from) + 1);
            Some(Bounds {
                origin: o + point(m.cell_w * f32::from(h.from), m.line_h * f32::from(h.row)),
                size: size(m.cell_w * cols, m.line_h),
            })
        });
        let pos = find_bar_origin(
            pane,
            top_inset,
            size(px(bar_w), px(FIND_BAR_H)),
            avoid,
            viewport,
            if self.surface.key == SurfaceKey::Main {
                self.settings.toolbar_layout
            } else {
                crate::settings::ToolbarLayout::Left
            },
        );
        let enabled = f.can_step();
        let key = self.surface.key;
        let radius = px(10.0);
        let arrows = FIND_ARROWS.map(|(id, glyph, label, direction)| {
            let button = find_button(id, glyph, label, enabled, theme).when(enabled, |button| {
                let button = find_action(button, input, key, cx, move |ws, _, cx| ws.find_step(direction, cx));
                command_tip(button, id, label, &direction.command(), &self.keys, false, theme)
            });
            Control::new(button, enabled)
        });
        let done = find_action(
            find_button("find-close", IconName::X, "Done", true, theme),
            input,
            key,
            cx,
            |ws, window, cx| {
                ws.close_find(window, cx);
            },
        );
        let counter = div()
            .id("find-count")
            .flex_shrink_0()
            .text_size(px(12.0))
            .text_color(color(if none { theme.danger } else { theme.muted }))
            .whitespace_nowrap()
            .child(count)
            // Keep the status node through edits so a reader can follow changes to it.
            .role(Role::Status)
            .aria_label(status)
            .when(live, |counter| {
                counter.a11y_synthetic_children(|builder| builder.parent_node().set_live(accesskit::Live::Polite))
            });
        Some(
            div()
                .absolute()
                .top(pos.y - px(10.0 * (1.0 - enter)))
                .left(pos.x)
                .opacity(enter)
                .child(
                    div()
                        .id(("find", input))
                        .occlude()
                        .overflow_hidden()
                        .w(px(bar_w))
                        .h(px(FIND_BAR_H))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .rounded(radius)
                        .bg(color(theme.raised))
                        .border_1()
                        .border_color(if none { alpha(theme.danger, 0.6) } else { alpha(theme.faint, 0.22) })
                        .when(key == SurfaceKey::Main, |frame| frame.capture_key_down(cx.listener(Self::find_key)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&f.input).appearance(false).bordered(false).h(px(30.0))),
                        )
                        .child(if enabled && self.is_layer_stage() {
                            crate::bounds::watching(counter, "pane-window-find-match").into_any_element()
                        } else {
                            counter.into_any_element()
                        })
                        .children(arrows)
                        .child(plain_tip(done, "find-close", "Done", false, theme))
                        .map(|frame| {
                            crate::text_field_chrome::field_frame(frame, f.input.clone(), radius, theme, surface, true)
                                .with_overlay_shadow()
                        }),
                )
                .into_any_element(),
        )
    }
}

fn find_button(id: &'static str, glyph: IconName, label: &'static str, enabled: bool, theme: &Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .size(px(22.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .text_color(color(if enabled { theme.muted } else { theme.faint }))
        .child(compact(glyph))
        .when(enabled, |button| {
            button.cursor_pointer().hover(|s| s.bg(color(theme.raised)).text_color(color(theme.text)))
        })
}

fn find_action(
    button: Stateful<Div>,
    input: EntityId,
    key: SurfaceKey,
    cx: &Context<Workspace>,
    run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + Copy + 'static,
) -> Stateful<Div> {
    let workspace = cx.weak_entity();
    let run = move |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
        ws.with_surface_in(key, window, |ws, window| {
            if ws.active_find().is_some_and(|find| find.input.entity_id() == input) {
                run(ws, window, cx);
                if matches!(ws.surface.key, SurfaceKey::Presenter(_)) {
                    ws.redraw_entered_stage(cx);
                }
            }
        });
    };
    button.on_click(cx.listener(move |ws, _, window, cx| run(ws, window, cx))).on_a11y_action(
        accesskit::Action::Click,
        move |_, window, cx| {
            let _ = workspace.update(cx, |ws, cx| run(ws, window, cx));
        },
    )
}

fn rects_overlap(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    a.origin.x < b.right() && a.right() > b.origin.x && a.origin.y < b.bottom() && a.bottom() > b.origin.y
}

fn find_top_clamp(layout: crate::settings::ToolbarLayout) -> f32 {
    if layout.is_below() || layout.has_sidebar() { FIND_INSET } else { TITLE_H + 4.0 }
}

/// The find bar's counter: the match it is on and how many there are, as
/// "1/4". Hide the counter without a search; a search with nothing found
/// shows "0/0". While a search catches up there may be no match to be on
/// yet, which reads "0/4".
fn find_count(hidden: bool, total: usize, selected: Option<usize>) -> String {
    if hidden {
        return String::new();
    }
    let MatchCount { position, total } = MatchCount::new(total, selected);
    format!("{position}/{total}")
}

fn find_status(MatchCount { position, total }: MatchCount) -> String {
    match (position, total) {
        (_, 0) => "No matches".into(),
        (0, 1) => "1 match".into(),
        (0, _) => format!("{total} matches"),
        _ => format!("Match {position} of {total}"),
    }
}

fn find_bar_width(pane: Bounds<Pixels>, viewport: Size<Pixels>) -> f32 {
    let vp_room = (viewport.width.as_f32() - 2.0 * FIND_INSET).max(0.0);
    if pane.size.width.as_f32() > 0.0 {
        let pane_room = (pane.size.width.as_f32() - 2.0 * FIND_INSET).max(0.0);
        340.0_f32.min(pane_room).min(vp_room)
    } else {
        340.0_f32.min(vp_room)
    }
}

/// Places the find bar in one of `pane`'s corners (preferring top-right) while
/// avoiding `avoid` and keeping the bar within `pane` and the window viewport.
fn find_bar_origin(
    pane: Bounds<Pixels>,
    top_inset: f32,
    bar: Size<Pixels>,
    avoid: Option<Bounds<Pixels>>,
    viewport: Size<Pixels>,
    layout: crate::settings::ToolbarLayout,
) -> Point<Pixels> {
    let mut min_x = FIND_INSET;
    let mut max_x = (viewport.width.as_f32() - FIND_INSET - bar.width.as_f32()).max(min_x);
    if pane.size.width > px(0.0) && bar.width <= pane.size.width {
        let pane_min_x = FIND_INSET.max(pane.origin.x.as_f32());
        let pane_max_x = max_x.min(pane.right().as_f32() - bar.width.as_f32());
        if pane_min_x <= pane_max_x {
            min_x = pane_min_x;
            max_x = pane_max_x;
        }
    }
    let min_y = find_top_clamp(layout);
    let max_y = (viewport.height.as_f32() - FIND_INSET - bar.height.as_f32()).max(min_y);
    let clamp = |p: Point<Pixels>| point(px(p.x.as_f32().clamp(min_x, max_x)), px(p.y.as_f32().clamp(min_y, max_y)));
    let top_y = pane.origin.y + px(top_inset + FIND_INSET);
    let bottom_y = pane.bottom() - bar.height - px(FIND_INSET);
    let left_x = pane.origin.x + px(FIND_INSET);
    let right_x = pane.right() - bar.width - px(FIND_INSET);
    let candidates = [
        clamp(point(right_x, top_y)),
        clamp(point(right_x, bottom_y)),
        clamp(point(left_x, top_y)),
        clamp(point(left_x, bottom_y)),
    ];
    if let Some(hit) = avoid {
        for pos in candidates {
            let bar_box = Bounds { origin: pos, size: bar }.dilate(px(4.0));
            if !rects_overlap(bar_box, hit) {
                return pos;
            }
        }
    }
    candidates[0]
}

#[cfg(test)]
mod tests;
