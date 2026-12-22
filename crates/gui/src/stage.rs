//! The panes of a stage's scope, drawn as one scene so the focus ring, the
//! dimming and panes opening or closing can move between them.

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};

use crate::{
    header,
    motion::{BoundsSpring, Spring},
    term::CursorShape,
    workspace::{SurfaceKey, Workspace},
};

mod geometry;
mod hitboxes;
pub(crate) mod note;
mod paint;
mod pinch;
mod pointer;
mod sidebar_swipe;
#[cfg(feature = "terminal-a11y-lab")]
pub(crate) mod terminal_a11y;
#[cfg(any(test, feature = "terminal-a11y-viewport-lab"))]
mod terminal_viewport_fixture;

pub(crate) use crate::float_resize::float_drawn_bounds;
pub use crate::workspace::Surface;
pub use geometry::{GAP, GAP_COMPACT, GridView, Metrics, cursor_bounds, text_origin, usable_family};
pub(crate) use geometry::{pane_area_insets, paper_mask};
use hitboxes::StageCursor;
pub use paint::Trail;
pub(crate) use paint::{PaneFade, Paper, program_header_bg, ready_terminal_frame, set_span};
pub(crate) use pinch::PinchZoom;
pub(crate) use pointer::LinkHoverCell;
pub use pointer::{HeldReports, ScrollRoute, ScrollRows, SelectionClick, terminal_entries};
pub(crate) use sidebar_swipe::SidebarSwipe;

pub const RADIUS: f32 = 10.0;

pub const FONT_FAMILY: &str = "JetBrains Mono";
pub const FONT_SIZE: f32 = 14.0;

/// The cursor's drawn shape. A program's request (vim's insert-mode bar)
/// wins unless the style is forced. libghostty reports a block both by
/// default and when a program asks for one, so a block stands for "no
/// request" and takes the configured style.
pub const fn cursor_shape(
    style: crate::settings::TerminalCursorStyle,
    requested: CursorShape,
    force: bool,
) -> CursorShape {
    if !force && !matches!(requested, CursorShape::Block) {
        return requested;
    }
    match style {
        crate::settings::TerminalCursorStyle::Block => CursorShape::Block,
        crate::settings::TerminalCursorStyle::Bar => CursorShape::Bar,
        crate::settings::TerminalCursorStyle::Underline => CursorShape::Underline,
    }
}

/// Returns `(visible, next_flip_delay)` for the focused cursor after `elapsed` since last reset.
pub fn cursor_blink_state(
    half: Option<Duration>,
    elapsed: Duration,
    motion: crate::motion::Style,
) -> (bool, Option<Duration>) {
    if motion == crate::motion::Style::Off {
        return (true, None);
    }
    let Some(half) = half else {
        return (true, None);
    };
    let half = half.max(Duration::from_millis(1));
    let visible = (elapsed.as_nanos() / half.as_nanos()).is_multiple_of(2);
    let phase = Duration::from_nanos((elapsed.as_nanos() % half.as_nanos()) as u64);
    (visible, Some(half - phase))
}

/// A closed pane's card, folding away where it was.
pub struct Ghost {
    motion: BoundsSpring,
    fade: Spring,
    bg: u32,
}

pub struct StageHits {
    stage: Hitbox,
    cursors: Vec<(Hitbox, StageCursor)>,
    drawn: Vec<(String, Bounds<Pixels>)>,
    shift: Point<Pixels>,
    layout_moving: bool,
}

struct Stage {
    ws: Entity<Workspace>,
    key: SurfaceKey,
    stage_bounds_moving: bool,
}

struct StageFrame {
    hits: StageHits,
    now: Instant,
    moving: bool,
    pointer: Option<Point<Pixels>>,
    nodes: Vec<header::HeaderNode>,
    panes: Vec<(String, accesskit::Node)>,
    actions: Vec<(accesskit::NodeId, header::HeaderAction)>,
    #[cfg(feature = "terminal-a11y-viewport-lab")]
    viewport_fixture: Option<AnyElement>,
}

pub fn stage(ws: Entity<Workspace>, stage_bounds_moving: bool) -> impl IntoElement {
    stage_for_surface(ws, SurfaceKey::Main, stage_bounds_moving)
}

pub(crate) fn stage_for_surface(ws: Entity<Workspace>, key: SurfaceKey, stage_bounds_moving: bool) -> impl IntoElement {
    Stage { ws, key, stage_bounds_moving }
}

impl Element for Stage {
    type RequestLayoutState = ();
    type PrepaintState = Option<StageFrame>;

    fn id(&self) -> Option<ElementId> {
        Some("terminal-stage".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<Role> {
        Some(Role::Group)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_label("Panes");
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = gpui_kit::Style { size: size(relative(1.0).into(), relative(1.0).into()), ..Default::default() };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.ws.update(cx, |ws, cx| {
            ws.with_surface_in(self.key, window, |ws, window| {
                let hits = ws.layout_stage(bounds, self.stage_bounds_moving, window, cx);
                ws.prepare_stage(hits, window, cx)
            })
        })
    }

    fn a11y_synthetic_children(&mut self, frame: &mut Self::PrepaintState, builder: &mut A11ySubtreeBuilder) {
        let Some(frame) = frame.as_mut() else { return };
        for (block, node) in frame.panes.drain(..) {
            builder.push_child(builder.synthetic_node_id(&block), node);
        }
        for header in frame.nodes.drain(..) {
            let id = builder.synthetic_node_id(&header.key);
            if builder.push_child(id, header.node)
                && let Some(action) = header.action
            {
                frame.actions.push((id, action));
            }
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        frame: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(mut frame) = frame.take() else { return };
        self.ws.update(cx, |ws, cx| {
            ws.with_surface_in(self.key, window, |ws, window| {
                #[cfg(feature = "terminal-a11y-viewport-lab")]
                if let Some(mut viewport) = frame.viewport_fixture.take() {
                    viewport.paint(window, cx);
                }
                for (id, action) in frame.actions.drain(..) {
                    let workspace = cx.entity().downgrade();
                    let key = self.key;
                    window.on_a11y_action(id, AccessibleAction::Click, move |_, window, cx| {
                        key.update(&workspace, cx, |ws, cx| ws.activate_header_action(&action, window, cx));
                    });
                }
                ws.paint_stage(bounds, frame, window, cx);
            });
        });
    }
}

impl Workspace {
    fn schedule_cursor_blink(&mut self, due: Option<(Instant, bool)>, window: &Window, cx: &mut Context<Self>) {
        if self.surface.cursor_blink_timer.as_ref().map(|(at, visible, _)| (*at, *visible)) == due {
            return;
        }
        // Dropping the task unregisters its sleep. Only the window that drew
        // this cursor needs a frame, not every observer of the workspace.
        self.surface.cursor_blink_timer = due.map(|(at, visible)| {
            let sleep = {
                let _runtime = self.rt.enter();
                tokio::time::sleep_until(at.into())
            };
            let key = self.surface.key;
            let generation = self.surface.cursor_blink_gen;
            let task = cx.spawn_in(window, async move |owner, cx| {
                sleep.await;
                let _ = cx.update(|window, cx| {
                    key.update(&owner, cx, |ws, _| {
                        if ws.take_cursor_blink(generation, at) && window.is_visible() && window.is_window_active() {
                            window.refresh();
                        }
                    });
                });
            });
            (at, visible, task)
        });
    }

    fn take_cursor_blink(&mut self, generation: u64, at: Instant) -> bool {
        self.surface.cursor_blink_gen == generation
            && self.surface.cursor_blink_timer.take_if(|(due, ..)| *due == at).is_some()
    }

    fn prepare_stage(&mut self, hits: StageHits, window: &mut Window, cx: &mut Context<Self>) -> StageFrame {
        let now = Instant::now();
        self.surface.tiled_drop_presentation.settle_finished(&self.surface.pane_motion);
        // The onboarding overlay is laid out before the stage supplies its bounds.
        let mut moving = hits.drawn.iter().any(|(block, bounds)| {
            !self.surface.painted.iter().any(|(b, r)| b == block && r == bounds)
                && self.block_presentation(block).view == rex_core::block_view::View::Onboarding
        });
        // Clicks go to where panes are drawn, which differs from where
        // they're headed while they move.
        self.surface.painted = hits
            .drawn
            .iter()
            .filter(|(b, _)| {
                self.surface.placement.float_of(b).is_none_or(|f| !self.surface.float_shelf.animating(&f.layer))
            })
            .cloned()
            .collect();
        let over_shelf = self.surface.float_shelf.occludes_point(window.mouse_position());
        if over_shelf {
            self.surface.hover_focus.cancel();
            // The silhouette can cover a hovered or pressed button without any pointer motion.
            moving |= self.update_hovered_button(None, cx);
        }
        let pointer = self.surface.pointer.filter(|_| !over_shelf);
        // Hover is judged against this frame's panes, and the notes are
        // placed again once the bars have moved, as they will be painted.
        self.place_notes(&hits.drawn, window);
        if self.surface.drag.is_none() {
            moving |= self.refresh_header_hover(pointer);
        }
        for (block, _) in &hits.drawn {
            if self.surface.placement.float_of(block).is_none() {
                moving |= self.sample_tiled_header(block, now);
            }
        }
        self.place_notes(&hits.drawn, window);
        let interactive = self.surface.key.allows_stage_input();
        #[cfg(feature = "terminal-a11y-lab")]
        if interactive {
            terminal_a11y::observe_stage(self, &hits, window);
        }
        #[cfg(feature = "terminal-a11y-viewport-lab")]
        let viewport_fixture =
            interactive.then(|| terminal_viewport_fixture::prepaint(self, &hits, window, cx)).flatten();
        let nodes = if interactive && window.is_a11y_active() {
            self.pane_header_nodes(
                &hits.drawn,
                hits.shift,
                pointer,
                window.content_mask().bounds,
                cx.has_active_drag(),
                window,
            )
        } else {
            Vec::new()
        };
        StageFrame {
            hits,
            now,
            moving,
            pointer,
            nodes,
            panes: if window.is_a11y_active() {
                self.pane_nodes(window.content_mask().bounds, window.scale_factor(), interactive)
            } else {
                Vec::new()
            },
            actions: Vec::new(),
            #[cfg(feature = "terminal-a11y-viewport-lab")]
            viewport_fixture,
        }
    }

    fn pane_nodes(&self, clip: Bounds<Pixels>, scale: f32, interactive: bool) -> Vec<(String, accesskit::Node)> {
        let px = |p: Pixels| f64::from(p.as_f32() * scale);
        self.surface
            .painted
            .iter()
            .filter_map(|(block, bounds)| {
                let r = bounds.intersect(&clip);
                if r.is_empty() {
                    return None;
                }
                let availability = self.pane_availability(block);
                if interactive && availability.is_none() {
                    return None;
                }
                let mut node = accesskit::Node::new(Role::Group);
                node.set_label(self.pane_title(block));
                if let Some(availability) = availability {
                    node.set_description(availability.description());
                }
                node.set_bounds(accesskit::Rect {
                    x0: px(r.left()),
                    y0: px(r.top()),
                    x1: px(r.right()),
                    y1: px(r.bottom()),
                });
                Some((block.clone(), node))
            })
            .collect()
    }

    /// Paints again at `due`, when a resize preview ends or its copy may be
    /// taken again, unless a paint is already due earlier.
    fn redraw_preview_at(&mut self, due: Instant, cx: &mut Context<Self>) {
        if self.surface.resize_preview_due.is_some_and(|d| d <= due && d > Instant::now()) {
            return;
        }
        self.surface.resize_preview_due = Some(due);
        let key = self.surface.key;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(due.saturating_duration_since(Instant::now())).await;
            key.update(&this, cx, |ws, cx| {
                if ws.surface.resize_preview_due == Some(due) {
                    ws.surface.resize_preview_due = None;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
pub(crate) use paint::selection_paper_fill;
#[cfg(test)]
mod tests;
