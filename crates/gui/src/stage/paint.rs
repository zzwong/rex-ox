//! Paints the prepared stage, terminal grids, and pane overlays in draw order.
//! The stage Element calls this during its paint phase.

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};

use super::{
    GridView, Metrics, RADIUS, StageFrame, cursor_blink_state, cursor_shape, float_drawn_bounds,
    geometry::{INSET, PaddingPaper, TAB_VEIL_CUTOFF, badge_origin, padding_regions, preedit_bounds, progress_track},
    hitboxes::StageCursor,
    note, paper_mask, text_origin,
};
use crate::{
    float_resize,
    float_shelf::{self, Target as ShelfTarget},
    header::{self, ShelfTitle},
    images::{self, Layer, Textures},
    links::Rows,
    motion::{Feel, Spring, Style, ease_out_cubic, loop_seconds},
    pane_decor::{Bar, PaneDecor},
    selection_paint::{self, RowRuns},
    settings::{PanePaddingColor, SelectionColorSource, Settings},
    split::Divider,
    term::{CursorShape, Frame, RowPaint, Span, Term},
    theme::{Theme, alpha, color},
    workspace::{Drag, Workspace},
};

const SHINE: Duration = Duration::from_millis(520);
const LINK_FLASH: Duration = Duration::from_millis(480);

/// How a pane steps back when it or its window loses focus. The shared fade
/// goes over the whole pane; any extra fade applies only to surface or ink.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PaneFade {
    pub(crate) surface: f32,
    content: f32,
    pub(crate) veil: f32,
}

impl PaneFade {
    fn new(settings: &Settings, dark: bool, focus_dim: f32, window_dim: f32) -> Self {
        // Light themes take less of the set amount, since chrome over paper
        // reads stronger than over charcoal.
        let theme_share = if dark { 1.0 } else { 0.6 };
        let strength = |opacity| {
            let amount = f32::from(100 - opacity) / 100.0 * theme_share;
            (focus_dim.max(window_dim) * amount).clamp(0.0, 1.0)
        };
        let surface = strength(settings.inactive_surface_opacity);
        let content = strength(settings.inactive_content_opacity);
        let veil = surface.min(content);
        // Apply the remainder before the shared veil, which also reduces that remainder.
        let extra = |amount| if veil < 1.0 { (amount - veil) / (1.0 - veil) } else { 0.0 };
        Self { surface: extra(surface), content: extra(content), veil }
    }

    pub(crate) fn header_veil(self) -> f32 {
        // Keep still-usable header controls legible under the veil.
        self.veil.min(0.6)
    }
}

fn sample_window_fade(
    spring: &mut Spring,
    enabled: bool,
    visible_focus: Option<bool>,
    style: Style,
    now: Instant,
) -> f32 {
    let Some(active) = visible_focus else {
        // A queued paint can run after suspension. Keep the last visible fade
        // without carrying spring velocity into the first frame back.
        let value = spring.value();
        spring.snap(value);
        return value;
    };
    spring.set(if enabled && !active { 1.0 } else { 0.0 });
    spring.step(style, now)
}

/// The terminal a pane is drawn from: its resize preview while the pane's
/// grid view is projected, otherwise the mirror.
fn shown_term(t: &Term, projected: bool) -> &Term {
    if projected { t.resize_preview.term().unwrap_or(t) } else { t }
}

pub(crate) fn ready_terminal_frame(term: Option<&Term>, terminal: bool) -> Option<&Frame> {
    let t = term.filter(|t| terminal && t.pane.ready())?;
    (t.frame.cols > 0 && !t.frame.rows.is_empty()).then_some(&t.frame)
}

fn extends_paper(frame: &Frame, mode: PanePaddingColor) -> bool {
    match mode {
        PanePaddingColor::Off => false,
        PanePaddingColor::Automatic => frame.alternate_screen,
        PanePaddingColor::Always => true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Paper {
    Surface(u32),
    Cell(u32),
}

impl Paper {
    pub(crate) fn rgb(self) -> u32 {
        match self {
            Self::Surface(rgb) | Self::Cell(rgb) => rgb,
        }
    }

    pub(super) fn opacity(self, window_opacity: f32) -> f32 {
        match self {
            Self::Surface(_) => window_opacity,
            Self::Cell(_) => 1.0,
        }
    }

    fn faded(self, chrome: u32, surface_fade: f32) -> u32 {
        if surface_fade > 0.0 { crate::themes::mix(self.rgb(), chrome, surface_fade) } else { self.rgb() }
    }

    pub(super) fn fill(self, chrome: u32, surface_fade: f32, window_opacity: f32) -> Hsla {
        alpha(self.faded(chrome, surface_fade), self.opacity(window_opacity))
    }
}

pub(crate) fn selection_paper_fill(
    rgb: u32,
    opacity: f32,
    source: SelectionColorSource,
    chrome: u32,
    surface_fade: f32,
) -> Hsla {
    match source {
        SelectionColorSource::Theme => alpha(rgb, opacity),
        SelectionColorSource::CellForeground | SelectionColorSource::CellBackground => {
            Paper::Cell(rgb).fill(chrome, surface_fade, 1.0)
        }
    }
}

pub(crate) fn program_header_bg(frame: Option<&Frame>, mode: PanePaddingColor, include: bool) -> Option<Paper> {
    let f = frame.filter(|f| include && extends_paper(f, mode) && f.cols > 0)?;
    let row = f.rows.first()?;
    // A solid header can extend a single run of cell paper, or the live default.
    Some(match row.bgs.as_slice() {
        &[(0, n, paper)] if n == f.cols => Paper::Cell(paper),
        _ => Paper::Surface(f.bg),
    })
}

/// The smear a jumping cursor leaves behind it.
pub struct Trail {
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    start: Instant,
}

const TRAIL: Duration = Duration::from_millis(150);

impl Workspace {
    /// Redraws at `due`, when an image animation's next frame is, unless a
    /// redraw is already waiting for an earlier time.
    pub(crate) fn redraw_images_at(&mut self, due: Instant, cx: &mut Context<Self>) {
        if self.surface.images_due.is_some_and(|d| d <= due) {
            return;
        }
        self.surface.images_due = Some(due);
        let key = self.surface.key;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(due.saturating_duration_since(Instant::now())).await;
            let _ = this.update(cx, |ws, cx| ws.redraw_surface_images(key, due, cx));
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_pane(
        &mut self,
        block: &str,
        r: Bounds<Pixels>,
        m: &Metrics,
        theme: &crate::theme::Theme,
        chrome: u32,
        is_focus: bool,
        hovered: bool,
        show_header_artwork: bool,
        opacity: f32,
        decor: &PaneDecor,
        window_dim: f32,
        style: crate::motion::Style,
        now: Instant,
        moving: &mut bool,
        hint_pointer: Option<Point<Pixels>>,
        blink_due: &mut Option<(Instant, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let presentation = self.block_presentation(block);
        let unavailable = self.pane_availability(block);
        let grid = self.surface.painted_grids.get(block).copied();
        let projected = grid.is_some_and(|g| g.projected);
        let terminal_view = presentation.view == rex_core::block_view::View::Terminal;
        // A pane drawn from a resize preview takes its paper from the
        // preview too, so its padding matches the rows beside it.
        let frame = ready_terminal_frame(self.terminals.get(block).map(|t| shown_term(t, projected)), terminal_view);
        let tiled = self.surface.placement.float_of(block).is_none();
        let focus_dim = match self.surface.dim.get_mut(block) {
            Some(step) => {
                let d = step.step(style, now);
                *moving |= !step.settled();
                d
            }
            None => 0.0,
        };
        let fade = PaneFade::new(&self.settings, theme.dark, focus_dim, window_dim);
        let mode = self.settings.pane_padding_color;
        let tint =
            tiled.then(|| program_header_bg(frame, mode, self.settings.pane_padding_program_background)).flatten();
        let header = tint.unwrap_or(Paper::Surface(theme.bg));
        let top_inset = self.pane_inset(block, r);
        // Content stays put at its own size while the card moves, and the
        // card's edge (and any float header) clips it.
        let origin = text_origin(m, r, top_inset, self.settings.terminal_anchoring);
        let content_mask = Bounds {
            origin: point(r.origin.x, r.origin.y + px(top_inset)),
            size: size(r.size.width, (r.size.height - px(top_inset)).max(px(0.0))),
        };
        let paint_paper = |paper: Paper, window: &mut Window| {
            let fill_color = paper.fill(theme.chrome, fade.surface, opacity);
            match decor.tile_edge.filter(|_| tiled) {
                Some(edge) => window.paint_quad(quad(
                    r,
                    px(RADIUS),
                    fill_color,
                    px(1.0),
                    alpha(edge.rgb, edge.alpha * opacity),
                    BorderStyle::Solid,
                )),
                None => window.paint_quad(fill(r, fill_color).corner_radii(px(RADIUS))),
            }
        };
        match padding_regions(
            r,
            content_mask,
            (origin, size(m.cell_w, m.line_h), grid.map_or(0.0, |g| g.fraction)),
            frame,
            if frame.is_some_and(|f| extends_paper(f, mode)) { mode } else { PanePaddingColor::Off },
            theme.bg,
            header,
        ) {
            PaddingPaper::Solid(paper) => paint_paper(paper, window),
            PaddingPaper::Regions(regions) => {
                for (region, paper) in regions {
                    if let Some(mask) = paper_mask(region, window) {
                        window.with_content_mask(Some(mask), |window| paint_paper(paper, window));
                    }
                }
            }
        }
        let links = self.link_paint(block, style, now, moving);
        let shown_cursor = self.terminals.get(block).and_then(|t| shown_term(t, projected).frame.cursor);
        let requested = shown_cursor.map_or(CursorShape::Block, |c| c.shape);
        let shape = cursor_shape(self.settings.cursor_style, requested, self.settings.force_cursor_style);
        let preedit = if is_focus
            && unavailable.is_none()
            && window.is_window_active()
            && self.surface.focus.is_focused(window)
            && self.surface.copy.is_none()
        {
            self.surface.marked_text.as_deref()
        } else {
            None
        };
        match self
            .terminals
            .get(block)
            .filter(|t| t.pane.ready() && presentation.view == rex_core::block_view::View::Terminal)
        {
            Some(t) if !t.frame.images.is_empty() || self.surface.images.contains_key(block) => {
                if let Some(term) = t.pane.terminal() {
                    self.surface.images.entry(block.to_owned()).or_default().sync(term, &t.frame.images, |image| {
                        let _ = window.drop_image(image);
                    });
                }
            }
            Some(_) => {}
            None => {
                if let Some(textures) = self.surface.images.get_mut(block) {
                    textures.clear(|image| {
                        let _ = window.drop_image(image);
                    });
                }
            }
        }
        let terms = &self.terminals;
        window.with_content_mask(Some(ContentMask { bounds: content_mask }), |window| match terms.get(block) {
            _ if presentation.view != rex_core::block_view::View::Terminal => {
                if let Some(availability) = &unavailable {
                    paint_unavailable(availability, false, content_mask, theme, window, cx);
                } else if let Some(text) = &presentation.placeholder {
                    paint_placeholder(text, content_mask, theme, window, cx);
                }
            }
            Some(t) if t.pane.ready() => {
                // The preview is the mirror reflowed: Find's and copy mode's
                // marks, links, the input method's text and the copy cursor
                // are all at mirror cells, and the preview never shows
                // while one of them would be drawn.
                let preview = if projected { t.resize_preview.term() } else { None };
                let marks = self
                    .surface
                    .find
                    .as_ref()
                    .filter(|f| f.block == block && preview.is_none())
                    .map(|f| {
                        let bloom = 1.0 - ease_out_cubic(now.duration_since(f.changed).as_secs_f32() / 0.45);
                        crate::match_paint::Marks {
                            hits: f.hits.as_slice(),
                            bloom: bloom.max(0.0),
                            dim: !f.needle.is_empty(),
                        }
                    })
                    .or_else(|| {
                        let hits =
                            self.surface.copy.as_ref().filter(|c| c.block == block && preview.is_none())?.hits()?;
                        Some(crate::match_paint::Marks { hits, bloom: 0.0, dim: false })
                    });
                *moving |= marks.is_some_and(|m| m.bloom > 0.0);
                let shifted = grid.filter(|grid| grid.fraction > 0.0);
                let row_origin = shifted.map_or(origin, GridView::translated_origin);
                window.with_content_mask(shifted.map(|grid| ContentMask { bounds: grid.clip }), |window| {
                    let mut cursor_visible = preedit.is_none();
                    if cursor_visible
                        && is_focus
                        && unavailable.is_none()
                        && self.surface.copy.is_none()
                        && window.is_window_active()
                        && window.is_visible()
                        && let Some(cursor) = shown_cursor
                    {
                        let cell = Bounds {
                            origin: row_origin
                                + point(m.cell_w * f32::from(cursor.col), m.line_h * f32::from(cursor.row)),
                            size: size(m.cell_w * if cursor.wide { 2.0 } else { 1.0 }, m.line_h),
                        };
                        if window.content_mask().bounds.intersects(&cell) {
                            let (visible, delay) = cursor_blink_state(
                                self.settings.blink_speed.half_period(self.settings.blink_interval_ms),
                                now.saturating_duration_since(self.surface.cursor_blink_at),
                                style,
                            );
                            cursor_visible = visible;
                            *blink_due = delay.map(|delay| (now + delay, visible));
                        }
                    }
                    paint_term(
                        preview.unwrap_or(t),
                        self.surface.images.get(block).filter(|_| preview.is_none()),
                        r,
                        row_origin,
                        shifted.is_some(),
                        m,
                        is_focus,
                        shape,
                        cursor_visible,
                        self.settings.improve_text_contrast,
                        self.settings.force_theme_palette,
                        fade,
                        theme,
                        (self.settings.selection_foreground, self.settings.selection_background),
                        marks,
                        window,
                        cx,
                    );
                    for (rows, show, flash) in links.iter().filter(|_| preview.is_none()) {
                        paint_link(rows, row_origin, m, theme.accent, *show, *flash, window);
                    }
                });
                self.paint_badges(block, t, r, m, window, cx);
                if preview.is_some() {
                    return;
                }
                if let (Some(text), Some(cursor)) = (preedit, t.frame.cursor) {
                    let at = origin + point(m.cell_w * f32::from(cursor.col), m.line_h * f32::from(cursor.row));
                    paint_preedit(text, at, content_mask, m, theme, window, cx);
                }
                if let Some(copy) = self.surface.copy.as_ref().filter(|c| c.block == block) {
                    let find_height = self.surface.find.as_ref().filter(|f| f.block == block).map(|f| {
                        crate::chrome::find_bar_layout(r, crate::chrome::frame_viewport(window), f.total, window)
                            .size
                            .height
                    });
                    paint_copy_cursor(copy, t, origin, r, top_inset, find_height, m, theme, window, cx);
                }
            }
            // The unavailable card below takes the place of the waiting spinner.
            _ if unavailable.is_some() => {}
            _ => {
                let interactive = self.surface.key.allows_stage_input();
                let note = self
                    .term_error(block)
                    .map(|why| if interactive { why } else { "No output. Restore the tab to check it." }.to_owned());
                let waiting = note.is_none();
                let paper = header.faded(theme.chrome, fade.surface);
                let backdrop =
                    header::HeaderBackdrop::translucent(paper, chrome, opacity).veiled(theme.chrome, fade.veil);
                paint_waiting(note, r, now, backdrop, theme, m, window, cx);
                *moving |= interactive && waiting;
            }
        });
        if terminal_view && let Some(availability) = &unavailable {
            // Keep the last output readable under a veil while the pane can't take input.
            window.with_content_mask(Some(ContentMask { bounds: content_mask }), |window| {
                window.paint_quad(fill(content_mask, alpha(theme.bg, UNAVAILABLE_VEIL * opacity)));
                paint_unavailable(availability, true, content_mask, theme, window, cx);
            });
        }
        *moving |= self.paint_progress(block, r, top_inset, origin.y, decor.progress, now, window);
        let header_veil = fade.header_veil();
        let artwork = if tiled {
            let paper = header.faded(theme.chrome, fade.surface);
            let contrast_bg = tint.map(|tint| {
                let alpha = tint.opacity(opacity);
                let mut backdrop = if top_inset > 0.0 && alpha < 1.0 {
                    header::HeaderBackdrop::translucent(paper, chrome, alpha)
                } else {
                    header::HeaderBackdrop::solid(paper)
                };
                backdrop.veil = (header_veil > 0.0).then_some((theme.chrome, header_veil));
                backdrop
            });
            self.paint_pane_header(
                block,
                r,
                paper,
                contrast_bg,
                is_focus,
                hovered,
                show_header_artwork,
                now,
                moving,
                window,
                cx,
            )
        } else {
            None
        };
        if fade.veil > 0.0 {
            let paint_veil = |window: &mut Window, amount| {
                window.paint_quad(fill(r, alpha(theme.chrome, amount)).corner_radii(px(RADIUS)));
            };
            if tiled
                && fade.veil > header_veil
                && let Some(bar) = self.painted_tiled_bar(block, r)
            {
                let header = bar.intersect(&r);
                let body = Bounds::from_corners(point(r.left(), header.bottom()), r.bottom_right());
                for (region, amount) in [(header, header_veil), (body, fade.veil)] {
                    if let Some(mask) = paper_mask(region, window) {
                        window.with_content_mask(Some(mask), |window| paint_veil(window, amount));
                    }
                }
            } else {
                paint_veil(window, fade.veil);
            }
        }
        if self.highlight_asking_pane(block) {
            window.paint_quad(quad(
                r,
                px(RADIUS),
                transparent_black(),
                px(2.0),
                color(theme.accent),
                BorderStyle::Solid,
            ));
        }
        // Keep the artwork on this pane's layer so later panes can still cover it.
        if let Some(artwork) = artwork {
            artwork.paint(window, cx);
        }
        if let Some(pointer) = hint_pointer
            && let Some(site) =
                self.surface.hovered_link.as_ref().filter(|h| h.block == block).and_then(|h| h.site.as_ref())
            && self
                .terminals
                .get(block)
                .is_some_and(|t| t.frame.edge_selection.is_none() && t.frame.selection.iter().all(Option::is_none))
        {
            let mut space = content_mask;
            if let Some(bar) = tiled.then(|| self.painted_tiled_bar(block, r)).flatten() {
                if bar.contains(&pointer) {
                    return;
                }
                let extra = (bar.bottom() - space.top()).clamp(px(0.0), space.size.height);
                space.origin.y += extra;
                space.size.height -= extra;
            }
            let first_above = self
                .surface
                .placement
                .floats
                .iter()
                .position(|f| f.blocks.iter().any(|b| b == block))
                .map_or(0, |index| index + 1);
            let mut floats_above = self.surface.placement.floats[first_above..]
                .iter()
                .filter(|f| !self.surface.float_shelf.hides_float(&f.layer))
                .map(|f| float_drawn_bounds(f, &self.surface.painted, Point::default()));
            // A split float's background covers the pointer even between its panes.
            if floats_above.clone().any(|bounds| bounds.contains(&pointer)) {
                return;
            }
            let covered = |bounds: Bounds<Pixels>| {
                // A later layer must not leave a partial site visible.
                floats_above.any(|f| f.intersects(&bounds))
                    || self
                        .surface
                        .float_shelf
                        .slots()
                        .iter()
                        .any(|slot| slot.bounds.intersects(&bounds) && self.surface.float_shelf.covers(slot))
            };
            crate::link_hint::paint(site, space, pointer, &self.interface_theme(), covered, window, cx);
        }
    }

    pub(super) fn paint_stage(
        &mut self,
        bounds: Bounds<Pixels>,
        frame: StageFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let StageFrame { hits, now, mut moving, pointer, .. } = frame;
        self.surface.painted_drag_pills.clear();
        self.surface.painted_header_buttons.clear();
        self.surface.title_hover.painted.clear();
        let style = self.motion;
        let Some(m) = self.surface.metrics.clone() else {
            self.surface.cursor_blink_timer = None;
            return;
        };
        let theme = self.theme.clone();
        let interface = self.base_interface_theme();
        let opacity = self.window_opacity();
        let window_dim = sample_window_fade(
            &mut self.surface.window_fade,
            self.settings.fade_inactive_windows,
            window.is_visible().then(|| window.is_window_active()),
            style,
            now,
        );
        let interactive = self.surface.key.allows_stage_input();
        moving |= (interactive && self.font_moving) || self.surface.find_busy || !self.surface.window_fade.settled();
        moving |= hits.layout_moving || !self.surface.tab_fade.settled();
        let focused = self
            .stage_paint_focus(window)
            .filter(|block| self.surface.placement.bounds_of(block).is_some())
            .map(str::to_owned);
        let shift = hits.shift;
        let drawn = &hits.drawn;
        let tab_veil = (1.0 - self.surface.tab_fade.value()).max(0.0);
        let tab_veiled = tab_veil > TAB_VEIL_CUTOFF;
        let raised =
            self.surface.tiled_drop_presentation.raised().and_then(|block| drawn.iter().position(|(b, _)| b == block));
        self.note_tiled_drag_stage_painted();
        let over_shelf = self.surface.float_shelf.occludes_point(window.mouse_position());
        let previews = self.update_painted_grids(&m, window.content_mask().bounds, window.scale_factor(), now);
        if let Some(due) = previews.wake {
            self.redraw_preview_at(due, cx);
        }
        moving |= previews.again;
        let link_pointer = self.surface.link_pointer.filter(|_| !over_shelf);
        self.update_link_hover(link_pointer, self.surface.link_ctrl, true);
        let hint_pointer = link_pointer.filter(|&p| {
            self.surface.link_ctrl
                && window.is_window_active()
                && p == window.mouse_position()
                && self.surface.menu.is_none()
                && self.tab_menu.is_none()
                && self.palette.is_none()
                && self.switcher.is_none()
                && self.activity_panel.is_none()
                && !cx.has_active_drag()
        });

        let pane_cursor =
            if self.surface.hovered_link.is_some() { CursorStyle::PointingHand } else { CursorStyle::IBeam };
        let mouse = window.mouse_position();
        let hovered_divider = self.divider_at(mouse).cloned();
        let tiled_divider =
            hovered_divider.as_ref().is_none_or(|d| self.surface.placement.float_of(&d.before).is_none());
        let divider_hover_blocked = self.divider_hover_blocked_for_drop(mouse, tiled_divider);
        let dragging = match &self.surface.drag {
            Some(Drag::Tiled(_) | Drag::File) => Some(CursorStyle::ClosedHand),
            Some(Drag::Divider { divider, .. }) => {
                Some(if divider.is_vertical_line() { CursorStyle::ResizeLeftRight } else { CursorStyle::ResizeUpDown })
            }
            Some(Drag::Float { action, .. }) => Some(action.cursor()),
            Some(Drag::MinimizedFloat(press)) if press.preview.is_some() => Some(CursorStyle::ClosedHand),
            _ => None,
        };
        // A drag's cursor holds wherever the pointer goes, over panes too,
        // whose hitboxes sit above the stage's.
        window.set_cursor_style(dragging.unwrap_or(CursorStyle::Arrow), &hits.stage);
        for (hit, cursor) in &hits.cursors {
            let style = match (dragging, cursor) {
                (Some(style), _) => style,
                (None, StageCursor::Fixed(style)) => *style,
                (None, StageCursor::Terminal) => pane_cursor,
                (None, StageCursor::Divider(style)) if !divider_hover_blocked => *style,
                (None, StageCursor::Divider(_)) => continue,
            };
            window.set_cursor_style(style, hit);
        }

        let hovered_header = self.hovered_pane_header(pointer).map(str::to_owned);
        let terminals = &self.terminals;
        self.surface.images.retain(|block, textures| {
            let keep = terminals.contains(block) && drawn.iter().any(|(b, _)| b == block);
            if !keep {
                textures.clear(|image| {
                    let _ = window.drop_image(image);
                });
            }
            keep
        });

        self.surface.ghosts.retain_mut(|g| {
            let r = g.motion.step(style, now);
            let f = g.fade.step(style, now);
            if f <= 0.01 {
                return false;
            }
            moving = true;
            window.paint_quad(fill(r, alpha(g.bg, f * opacity)).corner_radii(px(RADIUS)));
            true
        });

        let decor = PaneDecor::new(&self.settings, &theme);
        let (rings, ring_moving) = self.surface.ring.step(drawn, style, now);
        moving |= ring_moving;
        // The glow goes under the cards, so it lights the chrome around the
        // focused pane and not the text in it.
        if let Some(glow) = decor.glow {
            for (r, strength) in &rings {
                let shadow = BoxShadow {
                    color: alpha(glow.rgb, glow.alpha * strength),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(16.0),
                    spread_radius: px(1.0),
                    inset: false,
                };
                window.paint_drop_shadows(r.dilate(px(1.5)), Corners::all(px(RADIUS + 1.5)), &[shadow]);
            }
        }

        // Floats cast their shadow over the layout, so it's drawn with them
        // rather than here.
        if let Some(s) = decor.tile_shadow
            && !self.is_layer_stage()
        {
            for (_, r) in drawn.iter().filter(|(b, _)| self.surface.placement.float_of(b).is_none()) {
                window.paint_drop_shadows(*r, Corners::all(px(RADIUS)), &[drop_shadow(s)]);
            }
        }

        // Movement resets the phase before we sample it, even without a trail animation.
        self.update_trail(drawn, &m, focused.as_deref(), now);
        let mut blink_due = None;
        let mut paint_tile = |ws: &mut Workspace, block: &str, r, window: &mut Window, cx: &mut Context<Self>| {
            ws.paint_pane(
                block,
                r,
                &m,
                &theme,
                interface.chrome,
                focused.as_deref() == Some(block),
                hovered_header.as_deref() == Some(block),
                !tab_veiled,
                opacity,
                &decor,
                window_dim,
                style,
                now,
                &mut moving,
                hint_pointer,
                &mut blink_due,
                window,
                cx,
            );
        };
        for (index, (block, r)) in drawn.iter().enumerate() {
            if Some(index) != raised && self.surface.placement.float_of(block).is_none() {
                paint_tile(self, block, *r, window, cx);
            }
        }

        // The highlight belongs to its pane's layer: around a tiled pane it
        // goes under the floating cards, which may cover that pane.
        let ring_over_floats = focused.as_deref().is_some_and(|b| self.surface.placement.float_of(b).is_some());
        let paint_rings = |window: &mut Window| {
            let Some(ink) = decor.ring else { return };
            for (r, strength) in &rings {
                window.paint_quad(quad(
                    r.dilate(px(1.5)),
                    px(RADIUS + 1.5),
                    transparent_black(),
                    px(1.5),
                    alpha(ink.rgb, ink.alpha * strength),
                    BorderStyle::Solid,
                ));
            }
        };
        if !ring_over_floats {
            paint_rings(window);
        }
        // The source crosses the other tiles, not the floating layers.
        // Keep this paint-only so overlapping rectangles pick the same drop target.
        if let Some(index) = raised {
            let (block, r) = &drawn[index];
            paint_tile(self, block, *r, window, cx);
        }
        self.paint_tiled_drop(hits.stage.is_hovered(window), window);
        let file_drop = (hits.stage.id.should_handle_scroll(window), theme.dark);
        moving |= self.paint_file_drop(false, file_drop, style, now, window);
        moving |= self.paint_desktop_drag(false, file_drop, style, now, window, cx);

        // The shared float header already indicates pane focus through its ink.
        let header_fade = PaneFade::new(&self.settings, theme.dark, 0.0, window_dim);
        // Floating cards stay solid at any window opacity: a see-through
        // card would show its own lift shadow and the panes beneath it.
        let opacity = 1.0;
        if crate::bounds::enabled() {
            crate::bounds::painted("float-stage", self.surface.stage_area, window);
            for (block, grid) in &self.surface.painted_grids {
                crate::bounds::painted(format!("pane-grid:{block}"), grid.clip, window);
                crate::bounds::painted(
                    format!("pane-cell:{block}"),
                    Bounds { origin: grid.origin, size: size(grid.cell_w, grid.line_h) },
                    window,
                );
            }
            for divider in &self.surface.placement.dividers {
                crate::bounds::painted(format!("pane-divider:{}", divider.before), divider.bounds, window);
            }
        }
        for f in self.surface.placement.floats.clone() {
            if self.surface.float_shelf.hides_float(&f.layer) {
                continue;
            }
            let f_b = float_drawn_bounds(&f, drawn, shift);
            self.surface.float_shelf.note_painted_float(&f.layer, f_b);
            if crate::bounds::enabled() && !self.surface.float_shelf.animating(&f.layer) {
                crate::bounds::painted(format!("float-card:{}", f.layer), f_b, window);
                crate::bounds::painted(format!("float-header:{}", f.layer), header::bar(f_b), window);
                if self.float_resize_enabled(&f) {
                    for (handle, region) in float_resize::regions(f_b) {
                        crate::bounds::painted(handle.bounds_id(&f.layer), region, window);
                    }
                }
            }
            window.paint_drop_shadows(f_b, Corners::all(px(RADIUS)), &[drop_shadow(decor.float_shadow)]);
            if f.blocks.len() > 1 {
                window.paint_quad(fill(f_b, alpha(interface.chrome, opacity)).corner_radii(px(RADIUS)));
            }
            for (block, r) in drawn {
                if f.blocks.iter().any(|fb| fb == block) {
                    let is_focus = focused.as_deref() == Some(block.as_str());
                    self.paint_pane(
                        block,
                        *r,
                        &m,
                        &theme,
                        interface.chrome,
                        is_focus,
                        false,
                        false,
                        opacity,
                        &decor,
                        window_dim,
                        style,
                        now,
                        &mut moving,
                        hint_pointer,
                        &mut blink_due,
                        window,
                        cx,
                    );
                }
            }
            let any_focus = focused.as_ref().is_some_and(|b| f.blocks.contains(b));
            let hovered = hovered_header.as_deref() == Some(f.layer.as_str());
            self.paint_float_header(
                &f,
                f_b,
                header_fade,
                any_focus,
                hovered,
                !tab_veiled,
                now,
                &mut moving,
                window,
                cx,
            );

            let border = if any_focus { decor.float_border_focused } else { decor.float_border };
            let border_c = alpha(border.rgb, border.alpha);
            window.paint_quad(quad(f_b, px(RADIUS), transparent_black(), px(1.0), border_c, BorderStyle::Solid));
            // Three dots at the bottom-right corner mark the resize handle.
            let dot = px(2.0);
            let step = px(4.0);
            let base = f_b.bottom_right() - point(px(5.0), px(5.0));
            for (dx, dy) in [(0.0, 0.0), (-1.0, 0.0), (0.0, -1.0)] {
                let p = base + point(step * dx - dot, step * dy - dot);
                window.paint_quad(
                    fill(Bounds { origin: p, size: size(dot, dot) }, alpha(theme.muted, 0.55)).corner_radii(px(1.0)),
                );
            }
        }

        moving |= self.paint_file_drop(true, file_drop, style, now, window);
        moving |= self.paint_desktop_drag(true, file_drop, style, now, window, cx);
        self.schedule_cursor_blink(blink_due, window, cx);
        moving |= self.paint_trail(focused.as_deref(), now, window);

        if interactive && let Some(shine) = &self.shine {
            let t = now.duration_since(shine.start).as_secs_f32() / SHINE.as_secs_f32();
            if t >= 1.0 {
                self.shine = None;
            } else if let Some((_, r)) = drawn.iter().find(|(b, _)| *b == shine.block) {
                let top_inset = self.pane_inset(&shine.block, *r);
                let grid = self.surface.painted_grids.get(&shine.block).copied().filter(|grid| grid.fraction > 0.0);
                let origin = grid.map_or_else(
                    || text_origin(&m, *r, top_inset, self.settings.terminal_anchoring),
                    GridView::translated_origin,
                );
                window.with_content_mask(grid.map(|g| ContentMask { bounds: g.clip }), |window| {
                    paint_shine(shine, origin, &m, ease_out_cubic(t), &theme, window);
                });
                moving = true;
            }
        }

        if ring_over_floats {
            paint_rings(window);
        }

        // An incoming tab fades up out of the chrome.
        if tab_veiled {
            // The stage reaches the window's bottom corners, which a client
            // frame rounds; the veil follows them rather than squaring them off.
            let frame = crate::chrome::frame_corner_radii(window.window_decorations());
            let insets = crate::chrome::client_frame_insets(window.window_decorations());
            let vp = window.viewport_size();
            let at_left = bounds.origin.x <= insets.left + px(1.5);
            let at_right = bounds.right() >= vp.width - insets.right - px(1.5);
            let radii = Corners {
                top_left: px(0.0),
                top_right: px(0.0),
                bottom_right: if at_right { frame.bottom_right } else { px(0.0) },
                bottom_left: if at_left { frame.bottom_left } else { px(0.0) },
            };
            window.paint_quad(fill(bounds, alpha(interface.chrome, tab_veil.min(1.0) * opacity)).corner_radii(radii));
        }

        let hot = match &self.surface.drag {
            // The dragged divider moves with the panes, so its stored position
            // is only the fallback for one that has left the layout.
            Some(Drag::Divider { divider, .. }) => self
                .surface
                .placement
                .dividers
                .iter()
                .find(|d| d.before == divider.before && d.after == divider.after)
                .cloned()
                .or_else(|| Some(divider.clone())),
            _ => None,
        };
        if let Some(d) = hot {
            paint_divider(&d, &interface, window);
        }

        moving |= self.paint_float_shelf(window, cx);
        if hits.stage.is_hovered(window) {
            moving |= self.paint_lent_float_tooltip(now, &interface, window, cx);
        }
        // An animated header can put a button under the pointer without a mouse event.
        let hovered_button = pointer.and_then(|p| self.button_at(p));
        if dragging.is_none() && hovered_button.as_ref().is_some_and(|hit| hit.enabled && !hit.float) {
            window.set_cursor_style(CursorStyle::PointingHand, &hits.stage);
        }
        if self.surface.drag.is_none() {
            moving |= self.update_hovered_button(hovered_button.map(|hit| (hit.key, hit.btn)), cx);
        }
        if pointer.is_some() {
            self.paint_tooltip(bounds, &interface, now, &mut moving, window, cx);
        }
        self.paint_title_card(&hits.stage, &interface, &mut moving, window, cx);
        self.register_mouse(&hits, window, cx);
        if self.stage_input_in(window) {
            let handle_ws = cx.entity();
            window.handle_input(&self.surface.focus, ElementInputHandler::new(bounds, handle_ws.clone()), cx);
            // The sidebar's Activity list can have the keys, for Esc; what is
            // typed still goes to the pane under it.
            if self.activity_sidebar {
                let list = self.sidebar_activity.scroll.bounds();
                window.handle_input(&self.activity_focus, ElementInputHandler::new(list, handle_ws), cx);
            }
        }
        if moving {
            self.animate_stage_window(window);
        }
        self.note_view_painted(focused, window, cx);
        if interactive {
            self.trim_after_initial_paint(window, drawn, !moving);
        }
        #[cfg(feature = "terminal-bench")]
        crate::terminal_bench::finish_frame(window.window_handle().window_id());
    }

    fn paint_float_shelf(&self, window: &mut Window, cx: &mut App) -> bool {
        let shelf = &self.surface.float_shelf;
        let Some(tab) = shelf.tab() else { return false };
        let Some(w) = self.stage_tab().map(|w| w.raw()) else { return false };
        let block = |id| float_shelf::layers(w).find(|l| l.id == id).map(|l| shelf.representative(tab, &l));
        let hovered = self.palette.is_none() && self.surface.menu.is_none();
        let mouse = window.mouse_position();
        let theme = &self.base_interface_theme();
        window.with_content_mask(Some(ContentMask { bounds: self.surface.stage_area }), |window| {
            let paint = |r, radius, title, opacity, show_artwork, hot, window: &mut Window, cx: &mut App| {
                if opacity <= 0.0 {
                    return;
                }
                let ground = if hot { crate::themes::mix(theme.raised, theme.accent, 0.12) } else { theme.raised };
                window.paint_quad(quad(
                    r,
                    radius,
                    alpha(ground, opacity),
                    px(1.0),
                    alpha(if hot { theme.accent } else { theme.faint }, 0.55 * opacity),
                    BorderStyle::Solid,
                ));
                self.paint_shelf_title(r, title, opacity, show_artwork, window, cx);
            };
            for s in shelf.slots() {
                let (title, opacity, show_artwork) = match &s.target {
                    ShelfTarget::Layer(id) => {
                        let Some(block) = block(id.as_str()) else { continue };
                        (ShelfTitle::Block(block), shelf.chip_opacity(id), !shelf.animating(id))
                    }
                    ShelfTarget::Lent(lent) => {
                        let Some(block) = self.lent_title_block(lent) else { continue };
                        (ShelfTitle::Lent(block), 1.0, false)
                    }
                    ShelfTarget::Overflow => (ShelfTitle::Overflow(s.hidden), 1.0, false),
                };
                if crate::bounds::enabled() && shelf.hit(s.bounds.center()).is_some() {
                    let name = match &s.target {
                        ShelfTarget::Layer(id) => format!("minimized-float:{id}"),
                        ShelfTarget::Lent(lent) => format!("lent-float:{}", lent.layer),
                        ShelfTarget::Overflow => "minimized-floats-overflow".to_owned(),
                    };
                    crate::bounds::painted(name, s.bounds, window);
                }
                paint(
                    s.bounds,
                    s.bounds.size.height / 2.0,
                    title,
                    opacity,
                    show_artwork,
                    hovered && s.bounds.contains(&mouse),
                    window,
                    cx,
                );
            }
            for m in shelf.silhouettes() {
                let Some(block) = block(m.layer.as_str()) else { continue };
                paint(m.bounds, px(RADIUS), ShelfTitle::Block(block), m.opacity, false, false, window, cx);
            }
        });
        !shelf.silhouettes().is_empty()
    }

    fn paint_lent_float_tooltip(&self, now: Instant, theme: &Theme, window: &mut Window, cx: &mut App) -> bool {
        if self.surface.drag.is_some()
            || self.palette.is_some()
            || self.surface.menu.is_some()
            || !window.is_window_active()
        {
            return false;
        }
        let Some((bounds, since)) = self.surface.float_shelf.lent_tooltip(window.mouse_position()) else {
            return false;
        };
        use crate::tooltip::{Card, DELAY, Side, place, show_for};
        let Some(show) = show_for(now.duration_since(since).as_secs_f32() - DELAY.as_secs_f32(), self.motion) else {
            return false;
        };
        let card = Card::new(float_shelf::RESTORE_LENT, None, show, theme, window);
        let placed = place(bounds, card.size, self.surface.stage_area, Side::Above);
        card.paint(placed, show, theme.raised, theme.faint, window, cx);
        if crate::bounds::enabled() {
            crate::bounds::painted("lent-float-tooltip", Bounds { origin: placed.origin, size: card.size }, window);
        }
        show < 1.0
    }

    /// A thin bar along the top of a pane whose program is working: filled
    /// to its progress, or a light sweeping across when it gives none.
    /// Returns whether it's moving.
    #[allow(clippy::too_many_arguments)]
    fn paint_progress(
        &mut self,
        block: &str,
        r: Bounds<Pixels>,
        top_inset: f32,
        grid_top: Pixels,
        mode: crate::settings::PaneProgress,
        now: Instant,
        window: &mut Window,
    ) -> bool {
        use crate::activity::State;
        let shown = self
            .activity
            .terminals
            .get(block)
            .and_then(|t| t.headline_where(|r| crate::notify::activity_state_enabled(&self.settings, r.state)))
            .and_then(|h| crate::pane_decor::pane_bar(mode, h.state, h.progress).map(|bar| (h.state, bar)));
        let Some((state, bar)) = shown else {
            self.surface.progress.remove(block);
            return false;
        };
        let theme = &self.theme;
        let tone = if state == State::Blocked { theme.ansi[4] } else { theme.accent };
        let track = progress_track(r, top_inset, grid_top);
        if let Some(track) = track {
            window.paint_quad(fill(track, alpha(tone, 0.15)).corner_radii(px(1.0)));
        }
        match bar {
            Bar::Fill(p) => {
                let s = self.surface.progress.entry(block.to_owned()).or_insert_with(|| Spring::new(0.0, Feel::Move));
                s.set(f32::from(p) / 100.0);
                let v = s.step(self.motion, now).clamp(0.0, 1.0);
                let Some(track) = track else { return false };
                let bar = Bounds { size: size(track.size.width * v, track.size.height), ..track };
                window.paint_quad(fill(bar, color(tone)).corner_radii(px(1.0)));
                !s.settled()
            }
            Bar::Sweep => {
                let Some(track) = track else { return false };
                let t = (loop_seconds(now) * 0.8).fract();
                let band = track.size.width * 0.25;
                let x = track.origin.x - band + (track.size.width + band) * ease_out_cubic(t);
                window.with_content_mask(Some(ContentMask { bounds: track }), |window| {
                    let b = Bounds { origin: point(x, track.origin.y), size: size(band, track.size.height) };
                    let clear = alpha(tone, 0.0);
                    window.paint_quad(fill(
                        b,
                        linear_gradient(90.0, linear_color_stop(clear, 0.0), linear_color_stop(color(tone), 1.0)),
                    ));
                });
                if self.surface.key.allows_stage_input() {
                    self.stage_ambient = true;
                    false
                } else {
                    true
                }
            }
        }
    }

    fn update_trail(&mut self, drawn: &[(String, Bounds<Pixels>)], m: &Metrics, focused: Option<&str>, now: Instant) {
        if focused.is_some_and(|b| self.surface.painted_grids.get(b).is_some_and(|g| g.fraction > 0.0 || g.projected)) {
            // Moving the view is not cursor motion, and neither is text
            // reflowing around it.
            self.surface.cursor_at = None;
            self.surface.trail = None;
            return;
        }
        let here = focused.and_then(|b| {
            let (_, r) = drawn.iter().find(|(d, _)| d == b)?;
            let c = self.terminals.get(b)?.frame.cursor?;
            let top_inset = self.pane_inset(b, *r);
            let o = text_origin(m, *r, top_inset, self.settings.terminal_anchoring);
            let at = o + point(m.cell_w * f32::from(c.col), m.line_h * f32::from(c.row));
            Some((b.to_owned(), (c.col, c.row), Bounds { origin: at, size: size(m.cell_w, m.line_h) }))
        });
        let moved = matches!(
            (&here, &self.surface.cursor_at),
            (Some((block, cell, _)), Some((was_block, was_cell, _))) if block != was_block || cell != was_cell
        );
        // Only the cursor moving between cells leaves a trail; a pane that
        // moves or a text size that eases carries the cursor along.
        if let (Some((block, _, to)), Some((was_block, _, from))) = (&here, &self.surface.cursor_at)
            && moved
            && block == was_block
            && self.settings.cursor_trail
            && self.motion != crate::motion::Style::Off
        {
            self.surface.trail = Some(Trail { from: *from, to: *to, start: now });
        }
        self.surface.cursor_at = here;
        if moved {
            self.reset_cursor_blink_at(now);
        }
    }

    /// The smear tapers from the old position to the full cell at the new one.
    fn paint_trail(&mut self, focused: Option<&str>, now: Instant, window: &mut Window) -> bool {
        let Some(trail) = &self.surface.trail else { return false };
        let t = now.duration_since(trail.start).as_secs_f32() / TRAIL.as_secs_f32();
        if t >= 1.0 {
            self.surface.trail = None;
            return false;
        }
        let e = ease_out_cubic(t);
        // The tail catches up with the head as the smear fades.
        let tail = trail.from.center() + (trail.to.center() - trail.from.center()) * e;
        let (to, half) = (trail.to, trail.to.size.height / 2.0 * (1.0 - e * 0.6));
        let dx = (to.center().x - tail.x).as_f32();
        let dy = (to.center().y - tail.y).as_f32();
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 {
            return true;
        }
        // Across the direction of travel, wide at the head and pointed at the tail.
        let (nx, ny) = (-dy / len, dx / len);
        let w = half.as_f32().max(to.size.width.as_f32() / 2.0);
        let head = to.center();
        let mut path = PathBuilder::fill();
        path.move_to(tail);
        path.line_to(head + point(px(nx * w), px(ny * w)));
        path.line_to(head - point(px(nx * w), px(ny * w)));
        path.close();
        if let Ok(path) = path.build() {
            let c = focused.and_then(|b| self.terminals.get(b)?.frame.cursor?.color);
            window.paint_path(path, alpha(c.unwrap_or(self.theme.cursor), 0.45 * (1.0 - e)));
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_badges(&self, block: &str, t: &Term, r: Bounds<Pixels>, m: &Metrics, window: &mut Window, cx: &mut App) {
        let theme = &self.theme;
        // Copy mode's badge takes the bottom right corner while it's on, so
        // the scroll position gives way rather than sit under it.
        let copying = self.surface.copy.as_ref().is_some_and(|c| c.block == block);
        if let Some((above, _)) = t.pane.scrolled().filter(|_| !copying) {
            let text = format!("↑ {above}");
            let side = pill_size(&text, m, window);
            pill(
                &text,
                point(r.right() - px(INSET) - side.width, r.bottom() - px(INSET) - side.height),
                side,
                theme.accent,
                theme,
                m,
                window,
                cx,
            );
        }
        // Drawn where this frame's layout put it, which hover and presses use too.
        if let (Some(note), Some(b)) = (self.pane_note(block, t.pane.exit_code), self.surface.note_bounds.get(block)) {
            note::paint_note(&note, *b, theme, window, cx);
        }
    }

    /// Where each drawn pane's note goes this frame, from the panes' current
    /// bounds and their headers as far as they have slid in.
    pub(super) fn place_notes(&mut self, drawn: &[(String, Bounds<Pixels>)], window: &Window) {
        let placed = drawn
            .iter()
            .filter_map(|(block, r)| {
                if self.block_presentation(block).view != rex_core::block_view::View::Terminal {
                    return None;
                }
                let t = self.terminals.get(block).filter(|t| t.pane.ready())?;
                let note = self.pane_note(block, t.pane.exit_code)?;
                Some((block.clone(), note::note_bounds(&note, *r, self.pane_note_top(block, *r), window)))
            })
            .collect();
        self.surface.note_bounds = placed;
    }

    /// The part of `block`'s note that a press or hover can reach, inside
    /// the pane's drawn bounds `r`.
    pub(crate) fn note_hit(&self, block: &str, r: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        self.surface.note_bounds.get(block).map(|b| b.intersect(&r)).filter(|b| !b.is_empty())
    }

    /// What the note at `block`'s top right says: how its program ended,
    /// or else why its terminal stopped.
    pub(crate) fn pane_note(&self, block: &str, exit_code: Option<i64>) -> Option<note::Note> {
        match (exit_code, self.term_error(block)) {
            (Some(code), _) => Some(note::exit_note(code, self.terminals.exit_error(block))),
            (None, Some(why)) => Some(note::error_note(why)),
            _ => None,
        }
    }

    /// How far below the top of `block`, drawn at `r`, its note sits: under
    /// the reserved space for a header, and under a tiled pane's bar where
    /// it is painted now, so a sliding bar never lies over it.
    pub(super) fn pane_note_top(&self, block: &str, r: Bounds<Pixels>) -> f32 {
        let bar = self
            .surface
            .placement
            .float_of(block)
            .is_none()
            .then(|| self.painted_tiled_bar(block, r))
            .flatten()
            .map_or(0.0, |hb| (hb.bottom() - r.origin.y).as_f32());
        note::note_top(self.pane_inset(block, r), bar)
    }

    /// What to draw for links in `block`: the rows of each, how far the
    /// hover underline has faded in, and how much of the open flash is left.
    fn link_paint(
        &mut self,
        block: &str,
        style: crate::motion::Style,
        now: Instant,
        moving: &mut bool,
    ) -> Vec<(Rows, f32, f32)> {
        let mut out = Vec::new();
        let instant = style == crate::motion::Style::Off;
        if let Some(h) = &self.surface.opened_link
            && h.block == block
        {
            let t = now.duration_since(h.since).as_secs_f32() / LINK_FLASH.as_secs_f32();
            if t >= 1.0 || instant {
                self.surface.opened_link = None;
            } else {
                *moving = true;
                out.push((h.rows.clone(), 0.0, 1.0 - ease_out_cubic(t)));
            }
        }
        if let Some(h) = self.surface.hovered_link.as_ref().filter(|h| h.block == block) {
            let show =
                if instant { 1.0 } else { ease_out_cubic(now.saturating_duration_since(h.since).as_secs_f32() / 0.09) };
            *moving |= show < 1.0;
            out.push((h.rows.clone(), show, 0.0));
        }
        out
    }
}

fn drop_shadow(s: crate::pane_decor::Shadow) -> BoxShadow {
    BoxShadow {
        color: alpha(0x000000, s.alpha),
        offset: point(px(0.0), px(s.offset_y)),
        blur_radius: px(s.blur),
        spread_radius: px(0.0),
        inset: false,
    }
}

fn text_run(span: &Span, m: &Metrics, c: Hsla) -> TextRun {
    let mut font = m.font.clone();
    (font.weight, font.style) =
        crate::typeset::face(m.base, span.look.bold, span.look.italic, m.bold_italic, m.bold_weight);
    TextRun {
        len: span.text.len(),
        font,
        color: c,
        background_color: None,
        underline: span.look.underline.then_some(UnderlineStyle { thickness: px(1.0), color: Some(c), wavy: false }),
        strikethrough: span.look.strike.then_some(StrikethroughStyle { thickness: px(1.0), color: Some(c) }),
    }
}

/// `span` shaped in its look, with each glyph on its cell.
pub(crate) fn set_span(span: &Span, m: &Metrics, c: Hsla, ts: &WindowTextSystem) -> ShapedLine {
    let mut line = ts.shape_line(span.text.clone().into(), m.size, &[text_run(span, m, c)], None);
    let mut layout = LineLayout {
        font_size: line.font_size,
        width: line.width,
        ascent: line.ascent,
        descent: line.descent,
        runs: line.runs.clone(),
        len: line.len,
    };
    crate::typeset::place_on_grid(&mut layout, &span.starts, m.cell_w, span.cells);
    *line = std::sync::Arc::new(layout);
    line
}

fn span_color(span: &Span, fg: u32) -> Hsla {
    let mut c = color(fg);
    if span.look.faint {
        c.a = 0.55;
    }
    c
}

/// `ink` drawn at less opacity, for a pane whose content steps back while
/// its surface keeps its color.
fn faded(ink: Hsla, amount: f32) -> Hsla {
    if amount > 0.0 { Hsla { a: ink.a * (1.0 - amount), ..ink } } else { ink }
}

/// Thickness of a bar or underline cursor, in logical pixels.
const CURSOR_THICKNESS: f32 = 2.0;

/// The bounds a cursor fills inside `cell`, and its corner radius. Only the
/// block rounds its corners: a radius of 2 px on a shape 2 px thick leaves no
/// full-strength pixel at the ends of an underline in a small cell.
fn cursor_geometry(shape: CursorShape, cell: Bounds<Pixels>) -> (Bounds<Pixels>, Pixels) {
    let thickness = px(CURSOR_THICKNESS);
    match shape {
        CursorShape::Block => (cell, px(2.0)),
        CursorShape::Bar => (Bounds { size: size(thickness, cell.size.height), ..cell }, px(0.0)),
        CursorShape::Underline => (
            Bounds {
                origin: cell.origin + point(px(0.0), cell.size.height - thickness),
                size: size(cell.size.width, thickness),
            },
            px(0.0),
        ),
    }
}

/// The color of a one-pixel edge to draw around a cursor whose color is too
/// close to what it sits on to stand out there, such as a bar inside a
/// selection that uses the cursor's own color. `None` when it already stands out.
fn cursor_edge(cursor: u32, behind: u32) -> Option<u32> {
    use crate::contrast::{MIN_RATIO, ratio};
    if ratio(cursor, behind) >= MIN_RATIO {
        return None;
    }
    Some(if ratio(0xffffff, cursor) >= ratio(0x000000, cursor) { 0xffffff } else { 0x000000 })
}

/// The color of the character under a block cursor. Text keeps the theme's
/// choice unless **Improve text contrast** is on and the character could not
/// be read on the cursor's color, as with a program that sets a cursor color
/// close to the terminal background.
fn cursor_ink(preferred: u32, cursor: u32, improve_contrast: bool) -> u32 {
    if improve_contrast { crate::contrast::readable(preferred, cursor) } else { preferred }
}

fn paint_sprite_cell(
    sp: &crate::term::SpriteCell,
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    fg: Hsla,
    window: &mut Window,
) {
    if let Some(sprite) = crate::sprites::Sprite::lookup(sp.ch) {
        sprite.paint(origin, cell, fg, window);
    }
    if sp.underline {
        let u = Bounds {
            origin: origin + point(px(0.0), (cell.height - px(2.0)).max(px(0.0))),
            size: size(cell.width, px(1.0)),
        };
        window.paint_quad(fill(u, fg));
    }
    if sp.strike {
        let s = Bounds {
            origin: origin + point(px(0.0), px((cell.height.as_f32() / 2.0).floor())),
            size: size(cell.width, px(1.0)),
        };
        window.paint_quad(fill(s, fg));
    }
}

/// A pane's images in one layer. Each is drawn over its destination,
/// cropped to its source rectangle, and clipped to the cells of the grid,
/// as text is: an image half scrolled out of view doesn't show in the
/// pane's padding.
fn paint_images(
    t: &Term,
    textures: Option<&Textures>,
    layer: Layer,
    origin: Point<Pixels>,
    fractional: bool,
    m: &Metrics,
    window: &mut Window,
) {
    let Some(textures) = textures else { return };
    let cols = t.pane.terminal().and_then(|term| term.cols().ok()).unwrap_or(0);
    let grid = Bounds { origin, size: size(m.cell_w * f32::from(cols), m.line_h * t.frame.rows.len() as f32) };
    // A fractional frame already has the fixed grid mask; the translated
    // image origin must not move that mask or clip away the edge row.
    window.with_content_mask((!fractional).then_some(ContentMask { bounds: grid }), |window| {
        for p in t.frame.images.iter().filter(|p| p.layer == layer) {
            let Some(image) = textures.get(p.image) else { continue };
            let dest = Bounds {
                origin: origin + point(m.cell_w * p.dest.x, m.line_h * p.dest.y),
                size: size(m.cell_w * p.dest.w, m.line_h * p.dest.h),
            };
            // An image larger than the GPU's largest texture can't be
            // stored, and is left out.
            let _ =
                window.paint_image(dest, images::image_bounds(dest, p), Corners::default(), image.clone(), 0, false);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_term(
    t: &Term,
    textures: Option<&Textures>,
    pane: Bounds<Pixels>,
    origin: Point<Pixels>,
    fractional: bool,
    m: &Metrics,
    focused: bool,
    cursor_shape: CursorShape,
    cursor_visible: bool,
    improve_contrast: bool,
    force_palette: bool,
    fade: PaneFade,
    theme: &crate::theme::Theme,
    selection_sources: (SelectionColorSource, SelectionColorSource),
    marks: Option<crate::match_paint::Marks<'_>>,
    window: &mut Window,
    cx: &mut App,
) {
    #[cfg(feature = "terminal-bench-atlas")]
    let _atlas_workload = gpui_linux::atlas_workload();
    #[cfg(feature = "terminal-bench")]
    let _timer = crate::terminal_bench::Phase::Paint.start();
    let f = &t.frame;
    let (cw, lh) = (m.cell_w, m.line_h);
    let at = |col: u16, row: usize| origin + point(cw * f32::from(col), lh * row as f32);
    let rows = || f.rows.iter().chain(f.edge.as_ref().filter(|_| fractional));
    paint_images(t, textures, Layer::BelowBg, origin, fractional, m, window);
    for (y, row) in rows().enumerate() {
        for &(x, n, c) in &row.bgs {
            let c = Paper::Cell(c).fill(theme.chrome, fade.surface, 1.0);
            let paper = Bounds::new(at(x, y), size(cw * f32::from(n), lh));
            // With zero padding, an explicit cell background can reach the
            // card's corners, where the rectangular terminal mask isn't enough.
            let near = px(RADIUS);
            let at_corner = (paper.top() < pane.top() + near || paper.bottom() > pane.bottom() - near)
                && (paper.left() < pane.left() + near || paper.right() > pane.right() - near);
            if at_corner {
                if let Some(mask) = paper_mask(paper.intersect(&pane), window) {
                    window.with_content_mask(Some(mask), |window| {
                        window.paint_quad(fill(pane, c).corner_radii(near));
                    });
                }
            } else {
                window.paint_quad(fill(paper, c));
            }
        }
    }
    paint_images(t, textures, Layer::BelowText, origin, fractional, m, window);
    let selection_at = |y| selection_paint::row_runs(f, y, theme, selection_sources);
    for (y, _) in rows().enumerate() {
        let Some(selection) = selection_at(y) else { continue };
        let bounds = |window: &Window, cols: std::ops::Range<u16>| {
            let origin = at(cols.start, y);
            let left = window.pixel_snap(origin.x);
            let right = window.pixel_snap(at(cols.end, y).x);
            Bounds { origin: point(left, origin.y), size: size(right - left, lh) }
        };
        let whole = bounds(window, selection.cols.clone());
        let radius = px(m.selection_radius);
        for (cols, rgb) in selection.paper() {
            let run = bounds(window, cols);
            if run.size.width <= px(0.0) {
                continue;
            }
            let fill_color =
                selection_paper_fill(rgb, selection.opacity, selection_sources.1, theme.chrome, fade.surface);
            if radius > px(0.0) && (run.left() < whole.left() + radius || run.right() > whole.right() - radius) {
                let cap = fill(whole, fill_color).corner_radii(radius);
                if run == whole {
                    window.paint_quad(cap);
                } else {
                    // A narrow run can end partway into the cap. Clip the
                    // row's shape and inset the snapped mask horizontally so
                    // GPUI's outward rounding lands on the same shared edge.
                    let quarter_pixel = px(0.25 / window.scale_factor());
                    let mask = Bounds::from_corners(
                        point(run.left() + quarter_pixel, run.top()),
                        point(run.right() - quarter_pixel, run.bottom()),
                    );
                    window.with_content_mask(Some(ContentMask { bounds: mask }), |window| window.paint_quad(cap));
                }
            } else {
                window.paint_quad(fill(run, fill_color));
            }
        }
    }
    // Matches glow brighter for a moment when the search changes. The
    // current one takes a strong fill, so its text can stand out cleanly,
    // and the others an outline that leaves the text as it is.
    if let Some(marks) = marks {
        for h in marks.hits {
            let r = Bounds {
                origin: at(h.from, usize::from(h.row)),
                size: size(cw * f32::from(h.to.saturating_sub(h.from) + 1), lh),
            };
            if h.selected {
                let fill_alpha = (0.92 + 0.08 * marks.bloom).min(1.0);
                window.paint_quad(fill(r, alpha(theme.accent, fill_alpha)).corner_radii(px(3.0)));
                window.paint_quad(quad(
                    r.dilate(px(1.5)),
                    px(4.0),
                    transparent_black(),
                    px(1.5),
                    alpha(theme.accent, 0.9),
                    BorderStyle::Solid,
                ));
            } else {
                let edge = (0.7 + 0.3 * marks.bloom).min(1.0);
                window.paint_quad(quad(
                    r,
                    px(3.0),
                    transparent_black(),
                    px(1.0),
                    alpha(theme.fg, edge),
                    BorderStyle::Solid,
                ));
            }
        }
    }
    let cursor = f.cursor;
    let cuts = |y: usize, row: &RowPaint, selection: Option<&RowRuns<'_>>| {
        let under = cursor.filter(|c| usize::from(c.row) == y).map(|c| (c.col, if c.wide { 2 } else { 1 }));
        let mut cuts = if m.ligatures { crate::typeset::cuts(row, under) } else { Vec::new() };
        if let Some(selection) = selection {
            selection.cut_ink(&mut cuts);
        }
        cuts
    };
    let cell_size = size(cw, lh);
    let palette = force_palette.then(|| {
        let mut p = theme.ansi.to_vec();
        p.push(theme.fg);
        p
    });
    let grid_ink = |y, row| crate::terminal_icons::GridInk {
        row,
        cols: f.cols,
        row_index: y,
        // The blink phase changes the cursor's paint, not the room its glyph gets.
        cursor_col: cursor.filter(|c| usize::from(c.row) == y).map(|c| c.col),
        selection: selection_at(y),
        hits: marks.map_or(&[], |m| m.hits),
        cell: cell_size,
    };
    for (y, row) in rows().enumerate() {
        let grid_ink = grid_ink(y, row);
        let cuts = cuts(y, row, grid_ink.selection.as_ref());
        let selected_ink = |col| grid_ink.selection.as_ref().and_then(|s| s.ink_at(col));
        for span in &row.spans {
            #[cfg(feature = "terminal-bench")]
            crate::terminal_bench::observe(&span.text);
            let mut fg = span.look.fg;
            if let Some(palette) = &palette {
                fg = crate::contrast::nearest(fg, palette);
            }
            if improve_contrast {
                fg = crate::contrast::readable(fg, row.bg_at(span.col).unwrap_or(f.bg));
            }
            let ink = faded(span_color(span, fg), fade.content);
            let mut paint_piece = |cells, dim| {
                let piece = crate::typeset::sub_span(span, cells);
                let ink = selected_ink(piece.col).map_or(ink, |rgb| faded(span_color(span, rgb), fade.content));
                // While Find has a query, the text it didn't match steps back.
                let ink = if dim { crate::match_paint::dim(ink) } else { ink };
                let line = set_span(&piece, m, ink, window.text_system());
                grid_ink.paint(&line, &piece, at(piece.col, y), window, cx);
            };
            // Keep unrelated row cuts out of the shaper and Find's scratch space.
            let cuts = span.interior_cuts(&cuts);
            match marks.filter(|m| m.dim) {
                Some(marks) => {
                    for (cells, in_match) in crate::match_paint::pieces(span, cuts, marks.hits, y as u16) {
                        paint_piece(cells, !in_match);
                    }
                }
                None => {
                    for cells in crate::typeset::pieces(span, cuts) {
                        paint_piece(cells, false);
                    }
                }
            }
        }
        for sp in &row.sprites {
            let ink = selected_ink(sp.col).map_or(sp.fg, |rgb| alpha(rgb, sp.fg.a));
            let ink = match marks.filter(|m| m.dim && !crate::match_paint::covered(m.hits, y as u16, sp.col)) {
                Some(_) => crate::match_paint::dim(ink),
                None => ink,
            };
            paint_sprite_cell(sp, at(sp.col, y), cell_size, faded(ink, fade.content), window);
        }
    }
    // The selected match's text is set as it was drawn and clipped to the
    // match, so a ligature the match only partly covers keeps its shape.
    if let Some(marks) = marks {
        let ink = theme.on_accent();
        for h in marks.hits.iter().filter(|h| h.selected) {
            let y = usize::from(h.row);
            let Some(row) = f.rows.get(y) else { continue };
            let grid_ink = grid_ink(y, row);
            let cuts = cuts(y, row, grid_ink.selection.as_ref());
            let lit = Bounds { origin: at(h.from, y), size: size(cw * f32::from(h.to.saturating_sub(h.from) + 1), lh) };
            window.with_content_mask(Some(ContentMask { bounds: lit }), |window| {
                for span in &row.spans {
                    for cells in crate::typeset::pieces(span, span.interior_cuts(&cuts)) {
                        let piece = crate::typeset::sub_span(span, cells);
                        if piece.cells == 0 || piece.col + piece.cells <= h.from || piece.col > h.to {
                            continue;
                        }
                        let line = set_span(&piece, m, ink, window.text_system());
                        grid_ink.paint(&line, &piece, at(piece.col, y), window, cx);
                    }
                }
                for sp in &row.sprites {
                    if h.from <= sp.col && sp.col <= h.to {
                        paint_sprite_cell(sp, at(sp.col, y), cell_size, ink, window);
                    }
                }
            });
        }
    }
    // An image above the text covers the selection and find highlights
    // under that text as well; the cursor stays on top so input over an
    // image still shows where it goes.
    paint_images(t, textures, Layer::AboveText, origin, fractional, m, window);
    let Some(cur) = cursor else { return };
    let cursor_rgb = cur.color.unwrap_or(theme.cursor);
    let cc = color(cursor_rgb);
    let width = if cur.wide { cw * 2.0 } else { cw };
    let cell = Bounds { origin: at(cur.col, usize::from(cur.row)), size: size(width, lh) };
    if !focused {
        window.paint_quad(quad(
            cell,
            px(2.0),
            transparent_black(),
            px(1.0),
            alpha(theme.cursor, 0.7),
            BorderStyle::Solid,
        ));
        return;
    }
    if !cursor_visible {
        return;
    }
    let (shape, radius) = cursor_geometry(cursor_shape, cell);
    let glow = BoxShadow {
        color: Hsla { a: 0.35, ..cc },
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(8.0),
        spread_radius: px(0.0),
        inset: false,
    };
    window.paint_drop_shadows(shape, Corners::all(radius), &[glow]);
    window.paint_quad(fill(shape, cc).corner_radii(radius));
    let cursor_row = if fractional && usize::from(cur.row) == f.rows.len() {
        f.edge.as_ref()
    } else {
        f.rows.get(usize::from(cur.row))
    };
    let behind = selection_at(usize::from(cur.row)).and_then(|selection| {
        let (_, paper) = selection.paper().find(|(cols, _)| cols.contains(&cur.col))?;
        let under = cursor_row.and_then(|row| row.bg_at(cur.col)).unwrap_or(f.bg);
        Some(crate::contrast::mix(under, paper, selection.opacity))
    });
    if let Some(edge) = behind.and_then(|behind| cursor_edge(cursor_rgb, behind)) {
        window.paint_quad(quad(
            shape.dilate(px(1.0)),
            radius + px(1.0),
            transparent_black(),
            px(1.0),
            color(edge),
            BorderStyle::Solid,
        ));
    }
    if cursor_shape == CursorShape::Block {
        let ink = color(cursor_ink(theme.cursor_text_for(f.bg), cursor_rgb, improve_contrast));
        if let Some(row) = cursor_row {
            if let Some(span) = row.spans.iter().find(|s| s.col <= cur.col && cur.col < s.col + s.cells) {
                let ch: String = if span.wide {
                    span.text.clone()
                } else {
                    span.cell_text(usize::from(cur.col - span.col)).to_owned()
                };
                if !ch.trim().is_empty() {
                    let cells = if span.wide { 2 } else { 1 };
                    let one = Span { text: ch, cells, col: cur.col, starts: vec![0], ..span.clone() };
                    let line = set_span(&one, m, ink, window.text_system());
                    grid_ink(usize::from(cur.row), row).paint(&line, &one, cell.origin, window, cx);
                }
            } else if let Some(sp) = row.sprites.iter().find(|s| s.col == cur.col) {
                paint_sprite_cell(sp, cell.origin, size(width, lh), ink, window);
            }
        }
    }
}

fn paint_preedit(
    text: &str,
    at: Point<Pixels>,
    pane: Bounds<Pixels>,
    m: &Metrics,
    theme: &crate::theme::Theme,
    window: &mut Window,
    cx: &mut App,
) {
    // Shape as one line so IME text can use the terminal's font fallbacks
    // without being constrained to the widths of existing terminal cells.
    let text = text.replace('\n', " ");
    let run = TextRun {
        len: text.len(),
        font: m.font.clone(),
        color: theme.on_accent(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(text.into(), m.size, &[run], None);
    let bounds = preedit_bounds(at, pane, line.width.ceil().max(m.cell_w), m.line_h);
    window.paint_quad(fill(bounds, color(theme.accent)));
    let _ = line.paint(bounds.origin, m.line_h, TextAlign::Left, None, window, cx);
}

/// A link's accent underline, faded in by `show`, under a fill that blooms
/// and fades by `flash` when it opens.
fn paint_link(
    rows: &Rows,
    origin: Point<Pixels>,
    m: &Metrics,
    accent: u32,
    show: f32,
    flash: f32,
    window: &mut Window,
) {
    let (cw, lh) = (m.cell_w, m.line_h);
    for &(y, from, to) in rows {
        let cells = Bounds {
            origin: origin + point(cw * f32::from(from), lh * f32::from(y)),
            size: size(cw * f32::from(to - from + 1), lh),
        };
        if flash > 0.0 {
            window.paint_quad(fill(cells, alpha(accent, 0.30 * flash)).corner_radii(px(3.0)));
        }
        let strength = show.max(flash);
        if strength > 0.0 {
            let thick = 1.0 + flash;
            let line = Bounds {
                origin: cells.origin + point(px(0.0), lh - px(1.0 + thick)),
                size: size(cells.size.width, px(thick)),
            };
            window.paint_quad(fill(line, alpha(accent, strength)));
        }
    }
}

/// A light that sweeps once across the copied text, left to right.
fn paint_shine(
    shine: &crate::workspace::Shine,
    origin: Point<Pixels>,
    m: &Metrics,
    t: f32,
    theme: &crate::theme::Theme,
    window: &mut Window,
) {
    let (Some(left), Some(right)) = (shine.rows.iter().map(|r| r.1).min(), shine.rows.iter().map(|r| r.2).max()) else {
        return;
    };
    let band = m.cell_w * 6.0;
    let span = m.cell_w * f32::from(right - left + 1) + band * 2.0;
    let center = origin.x + m.cell_w * f32::from(left) - band + span * t;
    let fade = 1.0 - t * t;
    let glint = if theme.dark { 0xfff4e0 } else { 0xffffff };
    for &(y, a, b) in &shine.rows {
        let row = Bounds {
            origin: origin + point(m.cell_w * f32::from(a), m.line_h * f32::from(y)),
            size: size(m.cell_w * f32::from(b - a + 1), m.line_h),
        };
        window.with_content_mask(Some(ContentMask { bounds: row }), |window| {
            let half = size(band / 2.0, m.line_h);
            let left_half = Bounds { origin: point(center - band / 2.0, row.origin.y), size: half };
            let right_half = Bounds { origin: point(center, row.origin.y), size: half };
            let bright = alpha(glint, 0.55 * fade);
            let clear = alpha(glint, 0.0);
            window.paint_quad(fill(
                left_half,
                linear_gradient(90.0, linear_color_stop(clear, 0.0), linear_color_stop(bright, 1.0)),
            ));
            window.paint_quad(fill(
                right_half,
                linear_gradient(90.0, linear_color_stop(bright, 0.0), linear_color_stop(clear, 1.0)),
            ));
        });
    }
}

fn paint_divider(d: &Divider, theme: &crate::theme::Theme, window: &mut Window) {
    let b = d.bounds;
    let line = if d.is_vertical_line() {
        Bounds {
            origin: point(b.center().x - px(1.0), b.origin.y + px(RADIUS)),
            size: size(px(2.0), b.size.height - px(2.0 * RADIUS)),
        }
    } else {
        Bounds {
            origin: point(b.origin.x + px(RADIUS), b.center().y - px(1.0)),
            size: size(b.size.width - px(2.0 * RADIUS), px(2.0)),
        }
    };
    window.paint_quad(fill(line, alpha(theme.accent, 0.75)).corner_radii(px(1.0)));
}

/// How much of a terminal's last output an unavailable pane covers.
const UNAVAILABLE_VEIL: f32 = 0.82;

fn paint_placeholder(
    text: &str,
    bounds: Bounds<Pixels>,
    theme: &crate::theme::Theme,
    window: &mut Window,
    cx: &mut App,
) {
    paint_centered(text, &[ui_run(text.len(), font(".SystemUIFont"), theme.muted)], bounds, window, cx);
}

/// A heading and the server's reason, centered like a placeholder.
fn paint_unavailable(
    availability: &rex_core::availability::Availability,
    takes_input: bool,
    bounds: Bounds<Pixels>,
    theme: &crate::theme::Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let heading = format!("{}\n", rex_core::availability::HEADING);
    let details = availability.details(takes_input).join("\n");
    let strong = Font { weight: FontWeight::SEMIBOLD, ..font(".SystemUIFont") };
    let runs = [ui_run(heading.len(), strong, theme.text), ui_run(details.len(), font(".SystemUIFont"), theme.muted)];
    paint_centered(&(heading + &details), &runs, bounds, window, cx);
}

fn ui_run(len: usize, font: Font, rgb: u32) -> TextRun {
    TextRun { len, font, color: color(rgb), background_color: None, underline: None, strikethrough: None }
}

fn paint_centered(text: &str, runs: &[TextRun], bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let width = (bounds.size.width - px(24.0)).max(px(1.0));
    let Ok(lines) = window.text_system().shape_text(text.to_owned().into(), px(13.0), runs, Some(width), None) else {
        return;
    };
    let line_height = px(20.0);
    let height = |line: &WrappedLine| line_height * (line.wrap_boundaries().len() + 1) as f32;
    let mut y = bounds.center().y - lines.iter().map(height).fold(px(0.0), |a, b| a + b) / 2.0;
    for line in &lines {
        let at = point(bounds.center().x - width / 2.0, y);
        let _ = line.paint(at, line_height, TextAlign::Center, None, window, cx);
        y += height(line);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_waiting(
    note: Option<String>,
    r: Bounds<Pixels>,
    now: Instant,
    backdrop: header::HeaderBackdrop,
    theme: &crate::theme::Theme,
    m: &Metrics,
    window: &mut Window,
    cx: &mut App,
) {
    let center = r.center();
    match note {
        Some(why) => {
            let run = TextRun {
                len: why.len(),
                font: m.font.clone(),
                color: color(backdrop.legible(theme, theme.danger)),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(why.into(), m.size, &[run], None);
            let o = point(center.x - line.width / 2.0, center.y - m.line_h / 2.0);
            let _ = line.paint(o, m.line_h, TextAlign::Left, None, window, cx);
        }
        None => {
            // Three dots breathing in turn.
            let t = loop_seconds(now);
            for i in 0..3 {
                let phase = (t * 3.2 - i as f32 * 0.55).sin() * 0.5 + 0.5;
                let d = px(6.0);
                let o = point(center.x + px((i as f32 - 1.0) * 14.0) - d / 2.0, center.y - d / 2.0);
                window.paint_quad(
                    fill(Bounds { origin: o, size: size(d, d) }, alpha(theme.muted, 0.25 + 0.6 * phase))
                        .corner_radii(d / 2.0),
                );
            }
        }
    }
}

/// A pill's size for `text`, so it can be placed before it is drawn.
fn pill_size(text: &str, m: &Metrics, window: &Window) -> Size<Pixels> {
    let small = m.size * 0.86;
    let run = TextRun {
        len: text.len(),
        font: m.font.clone(),
        color: color(0xffffff),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(text.to_owned().into(), small, &[run], None);
    size(line.width + px(16.0), small * 1.7)
}

/// How much of the pane shows through a pill.
const PILL_SHEER: f32 = 0.08;

/// A small label with a border in `tone`, drawn from its top left corner.
#[allow(clippy::too_many_arguments)]
fn pill(
    text: &str,
    origin: Point<Pixels>,
    side: Size<Pixels>,
    tone: u32,
    theme: &crate::theme::Theme,
    m: &Metrics,
    window: &mut Window,
    cx: &mut App,
) {
    let small = m.size * 0.86;
    // A program can put any color behind the pill.
    let grounds = [0x000000, 0xffffff].map(|behind| crate::themes::mix(theme.chrome, behind, PILL_SHEER));
    let ink = theme.legible(tone, grounds);
    let run = TextRun {
        len: text.len(),
        font: m.font.clone(),
        color: color(ink),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(text.to_owned().into(), small, &[run], None);
    let b = Bounds { origin, size: side };
    window.paint_quad(quad(
        b,
        side.height / 2.0,
        alpha(theme.chrome, 1.0 - PILL_SHEER),
        px(1.0),
        alpha(tone, 0.35),
        BorderStyle::Solid,
    ));
    let _ = line.paint(point(b.origin.x + px(8.0), b.origin.y), side.height, TextAlign::Left, None, window, cx);
}

/// Copy mode's cursor, and a badge saying which mode the pane is in and
/// where the cursor is.
#[allow(clippy::too_many_arguments)]
fn paint_copy_cursor(
    copy: &crate::copymode::CopyMode,
    t: &Term,
    origin: Point<Pixels>,
    r: Bounds<Pixels>,
    top_inset: f32,
    find_height: Option<Pixels>,
    m: &Metrics,
    theme: &crate::theme::Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let cursor = copy.in_view(&t.pane).map(|(col, row)| {
        let wide = t.frame.rows.get(usize::from(row)).is_some_and(|r| r.spans.iter().any(|s| s.wide && s.col == col));
        Bounds {
            origin: origin + point(m.cell_w * f32::from(col), m.line_h * f32::from(row)),
            size: size(m.cell_w * if wide { 2.0 } else { 1.0 }, m.line_h),
        }
    });
    if let Some(cell) = cursor {
        window.paint_quad(fill(cell, alpha(theme.accent, 0.35)).corner_radii(px(2.0)));
        window.paint_quad(quad(cell, px(2.0), transparent_black(), px(1.5), color(theme.accent), BorderStyle::Solid));
    }
    let text = copy.badge();
    let side = pill_size(&text, m, window);
    let at = badge_origin(r, side, top_inset, find_height, cursor);
    pill(&text, at, side, theme.accent, theme, m, window, cx);
}

#[cfg(test)]
mod tests;
