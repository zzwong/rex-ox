//! **Show Pane in Its Own Window**, its starting size and the hold that restores the pane if its grid stops fitting.

use std::time::Instant;

use gpui_kit::{prelude::*, *};
use rex_core::view::first_leaf;

use super::{InitialPlacement, PresenterStart};
use crate::workspace::{
    SurfaceKey, Workspace,
    drag_geometry::GeometryCapture,
    presenters::{ResolvedScope, Scope, Token, visit_leaves},
    window_state::x11::DropSizing,
};
use crate::{
    chrome,
    float_resize::{DropPane, HeaderDrag, HeaderDrop},
    header,
    split::{Float, Placement, place_stage_layer},
    stage::Metrics,
    term::TerminalSize,
};

#[derive(Default)]
pub(in crate::workspace) struct DropSizeHold {
    pub(super) misfit: Option<DropMisfit>,
}

#[derive(Clone, PartialEq)]
struct DropFitSample {
    panes: Vec<PaneFit>,
    cell: (u32, u32),
    scale: f32,
}

#[derive(Clone, PartialEq)]
struct PaneFit {
    block: String,
    available: (u16, u16),
    required: Option<(u16, u16)>,
    extent: (f32, f32),
}

pub(super) struct DropMisfit {
    sample: DropFitSample,
    since: Instant,
    _wake: Task<()>,
}

struct PaneDrop<'a> {
    capture: &'a GeometryCapture,
    header: &'a HeaderDrag,
    release: Point<Pixels>,
}

impl Workspace {
    pub(crate) fn pane_window_command_block(&self) -> Option<String> {
        // Other main-window commands must not target a lent pane. This command
        // can name one so an existing window can be raised from the palette.
        self.target_block()
            .or_else(|| self.snapshot().window(self.main_tab_id()?)?.focused_block_id().map(str::to_owned))
    }

    pub(crate) fn pane_window_scope(&self, block: Option<&str>) -> Result<Scope, &'static str> {
        if !self.allows_quick_command(&crate::workspace::Command::ShowPaneWindow) {
            return Err("Quick Terminal keeps its panes in this window.");
        }
        let block = block.ok_or("Choose a floating pane")?;
        let view = self.snapshot();
        let tab = view.window_of(block).and_then(|tab| tab.id()).ok_or("This pane is no longer open")?;
        let scope = self.presenters.pane_loan(&self.presenter_identity(), view, tab, block)?;
        if !self.presenter_open_connected() {
            return Err("Not connected to Rex");
        }
        // Only revisions covered by the addressed-key probe may send keys to an inactive tab.
        if !pane_window_revision(self.current_control_revision()) {
            return Err("Requires addressed keys");
        }
        if self.presenter_open_busy()
            || self.main_window_input_pending()
            || self.announced_after(self.shown_id(), self.view_floor())
        {
            return Err("Wait for Rex to update");
        }
        if self.terminals.is_suppressed(block) || !self.is_terminal_block(block) {
            return Err("Not a terminal pane");
        }
        let Scope::Layer { layer, .. } = &scope else { unreachable!("a pane loan is a layer") };
        if self.presenters.assigned(&self.presenter_identity(), &scope).is_none()
            && (self.main_tab_id() != Some(tab)
                || self.surface.placement.float_of(block).is_none_or(|float| &float.layer != layer)
                || self.painted_bounds(block).is_none_or(|bounds| bounds.is_empty()))
        {
            return Err("Show the floating pane first");
        }
        Ok(scope)
    }

    pub(crate) fn show_pane_window(&mut self, block: Option<&str>, window: &Window, cx: &mut Context<Self>) {
        if self.stage_input_in(window)
            && let Err(why) = self.open_pane_window(block, window, cx)
        {
            self.toast(why, false);
            cx.notify();
        }
    }

    pub(crate) fn show_dragged_pane_window(
        &mut self,
        capture: &GeometryCapture,
        header: &HeaderDrag,
        release: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let drop = PaneDrop { capture, header, release };
        if let Err(why) = self.open_pane_window_at(Some(&header.block), Some(drop), window, cx) {
            self.toast(why, false);
            cx.notify();
        }
    }

    pub(in crate::workspace) fn open_pane_window(
        &mut self,
        block: Option<&str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        self.open_pane_window_at(block, None, window, cx)
    }

    fn open_pane_window_at(
        &mut self,
        block: Option<&str>,
        drop: Option<PaneDrop<'_>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if !self.stage_input_in(window) {
            return Err("Show the floating pane in the main window first");
        }
        let scope = self.pane_window_scope(block)?;
        let block = block.ok_or("Choose a floating pane")?;
        let identity = self.presenter_identity();
        let Some(ResolvedScope::Layer { layout, layer, .. }) = scope.resolve_in(self.snapshot()) else {
            return Err("Show the floating pane first");
        };
        let title = self.block_presentation(first_leaf(layout).unwrap_or(block)).title;
        let start = if self.presenters.assigned(&identity, &scope).is_some() {
            PresenterStart::default()
        } else if let Some(PaneDrop { capture, header, release }) = drop {
            if capture.layer() != Some(layer) {
                return Err("Show the floating pane first");
            }
            // The painted card can still be the held preview, whose drag minimum may be larger.
            let settled = header.drop.as_ref().ok_or("Wait for the floating pane to settle")?;
            let card = self.current_header_float(capture, block).ok_or("Show the floating pane first")?;
            if self.settled_float_drop(&card, block, window).as_ref() != Some(settled) {
                return Err("Wait for the floating pane to settle");
            }
            let metrics = self.surface.metrics.as_ref().expect("settled size has metrics");
            let sizing = PaneDropSizing {
                scale: window.scale_factor(),
                x11: cx.compositor_name() == "X11",
                client_frame: matches!(window.window_decorations(), Decorations::Client { .. }),
                insets: crate::stage::pane_area_insets(self.settings.toolbar_layout, self.settings.pane_style),
                header: crate::header::tiled_inset(self.settings.pane_headers),
            };
            let size = if let [pane] = settled.panes.as_slice() {
                sizing.outer_size(settled.drawn, metrics, pane.size.grid)
            } else {
                let grids = settled
                    .panes
                    .iter()
                    .map(|pane| {
                        let mirror = self.terminal_grid(&pane.block)?;
                        Some((pane.size.grid.0.max(mirror.0), pane.size.grid.1.max(mirror.1)))
                    })
                    .collect::<Option<Vec<_>>>()
                    .ok_or(DROP_SIZE_MISMATCH)?;
                sizing.split_outer_size(settled.drawn, window.viewport_size(), |area| {
                    let placed = place_stage_layer(layer, layout, area, self.gap(), &Default::default());
                    if placed.panes.len() != grids.len() {
                        return (false, false);
                    }
                    placed.panes.iter().zip(&grids).fold((true, true), |(cols, rows), ((_, rect), required)| {
                        let available = metrics.grid_for(*rect, sizing.header);
                        (cols && available.0 >= required.0, rows && available.1 >= required.1)
                    })
                })
            }
            .ok_or(DROP_SIZE_MISMATCH)?;
            PresenterStart {
                placement: Some(InitialPlacement::for_drop(window, release, size, DropSizing::Preserve, cx)),
                initial_pane: Some(block),
                hold_size: true,
            }
        } else {
            let size = self.float_presenter_size(block, window).ok_or("Show the floating pane first")?;
            PresenterStart {
                placement: Some(InitialPlacement::Size(size)),
                initial_pane: Some(block),
                hold_size: false,
            }
        };
        self.open_presenter(scope, identity, title.into(), start, cx)
            .map(|_| ())
            .ok_or("Couldn’t open a window for this pane.")
    }

    pub(crate) fn settled_float_drop(&self, card: &Float, block: &str, window: &Window) -> Option<HeaderDrop> {
        let scope = self.pane_window_scope(Some(block)).ok()?;
        let ResolvedScope::Layer { layer, layout, .. } = scope.resolve_in(self.snapshot())? else { return None };
        if layer != card.layer
            || self.geometry_previews().keys().any(|target| match target {
                crate::drag_resize::Target::Layer(id) | crate::drag_resize::Target::Split { layer: id, .. } => {
                    id == layer
                }
            })
        {
            return None;
        }
        let metrics = self.surface.metrics.as_ref()?;
        let family = self.settings.font_family.as_deref().unwrap_or(crate::stage::FONT_FAMILY);
        // A held preview stops the source's offers, so its last requests alone cannot prove stability.
        if !self.font_size.settled()
            || metrics.needs_measure(family, self.font_size.target(), &self.settings)
            || (metrics.pad_x, metrics.pad_y) != (self.settings.padding_x.into(), self.settings.padding_y.into())
        {
            return None;
        }
        let cell = metrics.device_cell(window.scale_factor());
        let mut placement = place_stage_layer(layer, layout, card.bounds, self.gap(), &Default::default());
        placement.floats.push(card.clone());
        let mut panes = Vec::new();
        let mut count = 0;
        visit_leaves(layout, &mut |block| {
            count += 1;
            if let Some(bounds) = placement.bounds_of(block) {
                let inset = header::pane_inset(&placement, block, bounds, self.settings.pane_headers);
                let size = TerminalSize { grid: metrics.grid_for(bounds, inset), cell };
                if self.terminals.has_ready_sized_mirror(block)
                    && self.terminals.size_is_settled(block, self.surface.key, size)
                {
                    panes.push(DropPane { block: block.to_owned(), bounds, size });
                }
            }
        });
        (panes.len() == count).then_some(HeaderDrop { wire: card.wire_bounds, drawn: card.bounds, panes })
    }

    fn terminal_grid(&self, block: &str) -> Option<(u16, u16)> {
        let terminal = self.terminals.get(block)?.pane.terminal()?;
        Some((terminal.cols().ok()?, terminal.rows().ok()?))
    }

    pub(crate) fn holds_drop_size(&self) -> bool {
        self.surface.drop_size_hold.is_some()
    }

    pub(crate) fn check_drop_grid_fit(
        &mut self,
        placement: &Placement,
        metrics: &Metrics,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        use crate::workspace::terminal_streams::RESIZE_SETTLE;

        let key = self.surface.key;
        let sample = self.drop_misfit_sample(placement, metrics, scale);
        let Some(hold) = &mut self.surface.drop_size_hold else { return };
        let Some(sample) = sample else {
            hold.misfit = None;
            return;
        };
        let SurfaceKey::Presenter(token) = key else { unreachable!("drop size hold on Main") };
        let now = cx.background_executor().now();
        if let Some(misfit) = &hold.misfit
            && misfit.sample == sample
        {
            let since = misfit.since;
            if now.duration_since(since) >= RESIZE_SETTLE {
                let owner = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = owner.update(cx, |ws, cx| {
                        if ws.live_drop_misfit(token, &sample, since) {
                            ws.restore_presenter(token, cx);
                            ws.toast(DROP_SIZE_MISMATCH, false);
                        }
                    });
                });
            }
            return;
        }

        // A changed configure or mirror grid gets its own grace period. The
        // wake can only ask the live presenter for another layout, not restore
        // the pane based on geometry that may have changed since its last draw.
        let timer = cx.background_executor().timer(RESIZE_SETTLE);
        let expected = sample.clone();
        let wake = cx.spawn(async move |owner, cx| {
            timer.await;
            key.update(&owner, cx, |ws, cx| {
                if ws.live_drop_misfit(token, &expected, now) {
                    ws.redraw_entered_stage(cx);
                }
            });
        });
        hold.misfit = Some(DropMisfit { sample, since: now, _wake: wake });
    }

    fn drop_misfit_sample(&self, placement: &Placement, metrics: &Metrics, scale: f32) -> Option<DropFitSample> {
        if !self.presenter_open_connected() || !self.geometry_previews().is_empty() {
            return None;
        }
        let (_, layout) = self.stage_layer()?;
        let mut panes = Vec::new();
        // The actual grid can differ from the local offer. Include every leaf so a resize,
        // a peer layout change or a newly ready mirror restarts the fit grace period.
        visit_leaves(layout, &mut |block| {
            let (available, extent) = placement.bounds_of(block).map_or(((0, 0), (0., 0.)), |rect| {
                let inset = header::pane_inset(placement, block, rect, self.settings.pane_headers);
                (
                    metrics.grid_for(rect, inset),
                    ((rect.size.width.as_f32() * scale).round(), (rect.size.height.as_f32() * scale).round()),
                )
            });
            panes.push(PaneFit { block: block.to_owned(), available, required: self.terminal_grid(block), extent });
        });
        panes
            .iter()
            .any(|p| p.required.is_some_and(|grid| p.available.0 < grid.0 || p.available.1 < grid.1))
            .then(|| DropFitSample { panes, cell: metrics.device_cell(scale), scale })
    }

    fn live_drop_misfit(&self, token: Token, sample: &DropFitSample, since: Instant) -> bool {
        self.presenter_open_connected()
            && self.presenters.scope(token).and_then(|scope| scope.resolve_in(self.snapshot())).is_some()
            && self
                .surface_for(SurfaceKey::Presenter(token))
                .and_then(|surface| surface.drop_size_hold.as_ref())
                .and_then(|hold| hold.misfit.as_ref())
                .is_some_and(|misfit| &misfit.sample == sample && misfit.since == since)
    }

    pub(in crate::workspace) fn release_drop_size_hold(&mut self) -> bool {
        if self.surface.drop_size_hold.take().is_none() {
            return false;
        }
        // The first offer now belongs to ordinary sizing, not to the window handoff.
        if let SurfaceKey::Presenter(token) = self.surface.key
            && let Some(ResolvedScope::Layer { layout, .. }) =
                self.presenters.scope(token).and_then(|scope| scope.resolve_in(self.displayed.snapshot()))
        {
            visit_leaves(layout, &mut |block| self.terminals.finish_size_handoff(block));
        }
        true
    }

    fn float_presenter_size(&self, block: &str, window: &Window) -> Option<Size<Pixels>> {
        let float = self.surface.placement.float_of(block)?;
        let card = if self.snapshot().window_of(block)?.raw()["layers"]
            .as_array()?
            .iter()
            .any(|layer| layer["layer_id"] == float.layer && !layer["layout"]["split"].is_null())
        {
            crate::float_resize::float_drawn_bounds(float, &self.surface.painted, Point::default())
        } else {
            self.painted_bounds(block)?
        };
        if card.is_empty() {
            return None;
        }
        let insets = crate::stage::pane_area_insets(self.settings.toolbar_layout, self.settings.pane_style);
        let tiled_inset = crate::header::tiled_inset(self.settings.pane_headers);
        // The new floating window uses the same decoration mode as Main, but
        // it starts untiled even if Main is tiled. Preserve the terminal area
        // when the card header gives way to the title strip.
        let rim = if matches!(window.window_decorations(), Decorations::Client { .. }) {
            2.0 * (chrome::WINDOW_SHADOW + chrome::WINDOW_BORDER)
        } else {
            0.0
        };
        Some(size(
            px(card.size.width.as_f32().floor() + insets.left + insets.right + rim),
            px(card.size.height.as_f32().floor() - crate::header::HEADER
                + tiled_inset
                + insets.top
                + insets.bottom
                + chrome::TITLE_H
                + rim),
        ))
    }
}

const DROP_SIZE_MISMATCH: &str = "Couldn’t keep the pane’s terminal size in its own window.";

pub(super) struct PaneDropSizing {
    pub(super) scale: f32,
    pub(super) x11: bool,
    pub(super) client_frame: bool,
    pub(super) insets: Edges<f32>,
    pub(super) header: f32,
}

impl PaneDropSizing {
    fn snap(&self, logical: f32) -> f32 {
        (logical * self.scale - 0.5).ceil()
    }

    fn request_scale(&self) -> f32 {
        if self.x11 { self.scale } else { 1. }
    }

    fn frame(&self) -> Size<f32> {
        // GPUI snaps the shadows, border strokes and title height separately.
        let rim = if self.client_frame {
            2. * (self.snap(chrome::WINDOW_SHADOW) + self.snap(chrome::WINDOW_BORDER).max(1.))
        } else {
            0.
        };
        size(rim, rim + self.snap(chrome::TITLE_H))
    }

    fn gutters(&self) -> Size<f32> {
        size(self.insets.left + self.insets.right, self.insets.top + self.insets.bottom)
    }

    fn request_extent(&self, stage: f32, frame: f32, gutters: f32) -> f32 {
        // X11 requests device pixels; Wayland configures whole logical pixels.
        (stage + gutters + frame / self.scale) * self.request_scale()
    }

    fn stage_extent(&self, units: f32, frame: f32, gutters: f32) -> Pixels {
        let device = if self.x11 { units } else { self.snap(units) };
        px((device - frame) / self.scale - gutters)
    }

    pub(super) fn outer_size(&self, card: Bounds<Pixels>, metrics: &Metrics, grid: (u16, u16)) -> Option<Size<Pixels>> {
        let frame = self.frame();
        let gutters = self.gutters();
        let candidates = |pane, frame, gutters| {
            let desired = self.request_extent(pane, frame, gutters);
            [desired.round(), if desired.round() > desired { desired.floor() } else { desired.ceil() }]
        };
        let widths = candidates(card.size.width.as_f32(), frame.width, gutters.width);
        let heights =
            candidates(card.size.height.as_f32() - header::HEADER + self.header, frame.height, gutters.height);
        for width in widths {
            for height in heights {
                let rect = Bounds::new(
                    Point::default(),
                    size(
                        self.stage_extent(width, frame.width, gutters.width),
                        self.stage_extent(height, frame.height, gutters.height),
                    ),
                );
                if metrics.grid_for(rect, self.header) == grid {
                    return Some(size(px(width / self.request_scale()), px(height / self.request_scale())));
                }
            }
        }
        None
    }

    pub(super) fn split_outer_size(
        &self,
        card: Bounds<Pixels>,
        viewport: Size<Pixels>,
        fit: impl Fn(Bounds<Pixels>) -> (bool, bool),
    ) -> Option<Size<Pixels>> {
        let frame = self.frame();
        let gutters = self.gutters();
        let scale = self.request_scale();
        let fits = |w, h| fit(Bounds::new(Point::default(), size(w, h)));
        let find = |source: Pixels, frame, gutters, limit: Pixels, fits: &dyn Fn(Pixels) -> bool| {
            let desired = self.request_extent(source.as_f32(), frame, gutters);
            let (lower, upper) = (desired.floor() as u32, desired.ceil() as u32);
            let nearest = desired.round() as u32;
            let adjacent = if nearest == lower { upper } else { lower };
            let limit = (limit.as_f32() * scale).floor() as u32;
            // A rounded divider can move a whole logical pixel while the window grows by
            // less. Check both bracketing requests, then each wider native extent up to Main's size.
            [nearest, adjacent]
                .into_iter()
                .chain(upper.saturating_add(1)..=limit)
                .find(|&units| fits(self.stage_extent(units as f32, frame, gutters)))
        };
        // Splits partition the axes independently. Use the source for the other axis so
        // a missing leaf from a rounded extent on that axis can't hide a fitting width or height.
        let width =
            find(card.size.width, frame.width, gutters.width, viewport.width, &|w| fits(w, card.size.height).0)?;
        let height =
            find(card.size.height, frame.height, gutters.height, viewport.height, &|h| fits(card.size.width, h).1)?;
        (fits(
            self.stage_extent(width as f32, frame.width, gutters.width),
            self.stage_extent(height as f32, frame.height, gutters.height),
        ) == (true, true))
            .then(|| size(px(width as f32 / scale), px(height as f32 / scale)))
    }
}

pub(super) fn pane_window_revision(revision: Option<u64>) -> bool {
    revision.is_some_and(|revision| rex_core::revision::PANE_WINDOW.contains(revision))
}
