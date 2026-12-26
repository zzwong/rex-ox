use std::collections::HashSet;

use gpui_kit::{Context, Window};
use rex_core::{
    session,
    view::{SessionView, first_leaf},
};
use serde_json::json;

use crate::float_shelf::{self, Lent, Tab, Target};

use super::{
    Surface, SurfaceKey, Workspace,
    presenters::{ResolvedScope, Scope, layer_contains},
};

#[cfg(test)]
pub(super) mod tests;

impl Surface {
    pub(super) fn layer_default_pane<'v>(
        &self,
        view: SessionView<'v>,
        layout: &'v serde_json::Value,
    ) -> Option<&'v str> {
        self.initial_layer_pane
            .as_deref()
            .filter(|block| layer_contains(layout, block))
            .and_then(|block| view.block(block)?.id())
    }
}

impl Workspace {
    pub(crate) fn main_tab_id(&self) -> Option<&str> {
        self.main_surface().selected_tab_in(self.snapshot())
    }

    pub(super) fn resolve_quick_tab(&mut self, view: SessionView<'_>) {
        // Only an admitted inventory can retire the original selection. A peer
        // changing focus does not change this window's tab or Rex's layout.
        let tab = self.stage_tab_entry_in(view).and_then(|(_, tab)| tab.id());
        let previous = self.surface.selected_tab.as_deref();
        if previous == tab || (tab.is_none() && view.windows().next().is_some()) {
            return;
        }
        if let Some(generation) = self.quick_generation {
            match super::quick_session::replace_tab(self.endpoint(), self.shown_id(), generation, tab) {
                Ok(next) => self.quick_generation = Some(next),
                Err(_) => self.toast("Could not save the Quick Terminal tab.", true),
            }
        }
        self.surface.selected_tab = tab.map(str::to_owned);
    }

    pub(super) fn choose_main_tab(&mut self, tab: &str) {
        if self.presenters.keeps_main_tab() && self.surface.selected_tab.as_deref() != Some(tab) {
            self.surface.selected_tab = Some(tab.to_owned());
            self.reconcile_size_presenters();
        }
    }

    pub(crate) fn stage_tab(&self) -> Option<rex_core::view::Window<'_>> {
        self.stage_tab_entry().map(|(_, tab)| tab)
    }

    pub(crate) fn stage_tab_entry(&self) -> Option<(usize, rex_core::view::Window<'_>)> {
        self.stage_tab_entry_in(self.snapshot())
    }

    pub(super) fn stage_tab_entry_in<'v>(&self, view: SessionView<'v>) -> Option<(usize, rex_core::view::Window<'v>)> {
        let id = match self.surface.key {
            SurfaceKey::Main => self.surface.selected_tab_in(view)?,
            SurfaceKey::Presenter(token) => match self.presenters.scope(token)? {
                Scope::Tab(tab) | Scope::Layer { tab, .. } => tab,
            },
        };
        view.windows().enumerate().find(|(_, tab)| tab.id() == Some(id))
    }

    fn stage_presenter_scope(&self) -> Option<&Scope> {
        match self.surface.key {
            SurfaceKey::Main => None,
            SurfaceKey::Presenter(token) => self.presenters.scope(token),
        }
    }

    pub(crate) fn is_layer_stage(&self) -> bool {
        matches!(self.stage_presenter_scope(), Some(Scope::Layer { .. }))
    }

    pub(crate) fn stage_layer(&self) -> Option<(&str, &serde_json::Value)> {
        let view = self.snapshot();
        let ResolvedScope::Layer { layer, layout, .. } = self.stage_presenter_scope()?.resolve_in(view)? else {
            return None;
        };
        Some((layer, layout))
    }

    pub(crate) fn stage_focused_block(&self) -> Option<&str> {
        self.stage_focus_in(self.snapshot())
    }

    pub(crate) fn stage_paint_focus(&self, window: &Window) -> Option<&str> {
        if self.is_layer_stage() && !window.is_window_active() {
            return None;
        }
        self.stage_focused_block()
    }

    pub(super) fn stage_focus_in<'v>(&self, view: SessionView<'v>) -> Option<&'v str> {
        if let Some(scope @ Scope::Layer { .. }) = self.stage_presenter_scope() {
            let ResolvedScope::Layer { layout, .. } = scope.resolve_in(view)? else { return None };
            if let Some(choice) = &self.surface.presenter_pane_focus {
                let block = choice.block();
                return view.block(block).and_then(|pane| pane.id()).filter(|b| layer_contains(layout, b));
            }
            return self.surface.layer_default_pane(view, layout);
        }
        self.stage_tab_entry_in(view)?.1.focused_block_id()
    }

    pub(crate) fn stage_lent_layers(&self, tab: &str) -> HashSet<&str> {
        if !self.presenters.has_assignments() {
            return HashSet::new();
        }
        self.presenters.lent_layers(&self.presenter_identity(), self.snapshot(), tab)
    }

    pub(crate) fn shelf_loans(&self, tab: &str) -> Vec<Lent> {
        if !self.presenters.has_assignments() {
            return Vec::new();
        }
        self.presenters
            .pane_windows(&self.presenter_identity(), self.snapshot())
            .filter(|(_, owner, _, _)| *owner == tab)
            .map(|(token, _, layer, _)| Lent { layer: layer.into(), token })
            .collect()
    }

    pub(crate) fn valid_shelf_target(&self, tab: &Tab, target: &Target) -> bool {
        let Some(w) = self.stage_tab().filter(|w| w.fullscreen_zoomed_block_id().is_none()) else { return false };
        let Some(id) = w.id() else { return false };
        if self.stage_shelf_tab(id).as_ref() != Some(tab) {
            return false;
        }
        let minimized = || float_shelf::minimized_layers(w.raw());
        match target {
            Target::Layer(layer) => minimized().any(|l| l.id == layer),
            Target::Lent(lent) => self.lent_shelf_target_is_live(id, lent),
            Target::Overflow => minimized().next().is_some() || !self.shelf_loans(id).is_empty(),
        }
    }

    fn lent_shelf_target_is_live(&self, tab: &str, lent: &Lent) -> bool {
        matches!(self.presenters.scope(lent.token).and_then(|scope| scope.resolve_in(self.snapshot())),
            Some(ResolvedScope::Layer { tab: owner, layer, .. }) if owner == tab && layer == lent.layer)
    }

    pub(crate) fn restore_lent_float(&mut self, tab: &Tab, lent: Lent, cx: &mut Context<Self>) {
        let Some(Scope::Layer { tab: owner, .. }) = self.presenters.scope(lent.token) else { return };
        let current = Tab::new(self.accepted_epoch(), self.endpoint(), self.shown_id(), owner);
        if *tab == current && self.lent_shelf_target_is_live(owner, &lent) {
            self.restore_presenter(lent.token, cx);
        }
    }

    pub(crate) fn lent_title_block(&self, lent: &Lent) -> Option<&str> {
        let ResolvedScope::Layer { layer, layout, .. } =
            self.presenters.scope(lent.token)?.resolve_in(self.snapshot())?
        else {
            return None;
        };
        (layer == lent.layer).then(|| first_leaf(layout)).flatten()
    }

    pub(crate) fn pane_window_loans(&self) -> Vec<(Tab, Lent)> {
        self.presenters
            .pane_windows(&self.presenter_identity(), self.snapshot())
            .map(|(token, tab, layer, _)| {
                let tab = Tab::new(self.accepted_epoch(), self.endpoint(), self.shown_id(), tab);
                (tab, Lent { layer: layer.into(), token })
            })
            .collect()
    }

    pub(crate) fn stage_shelf_tab(&self, tab: &str) -> Option<Tab> {
        match self.surface.key {
            SurfaceKey::Main => self.shelf_tab().filter(|_| self.main_tab_id() == Some(tab)).cloned(),
            SurfaceKey::Presenter(token) => match self.presenters.scope(token)? {
                Scope::Tab(_) => Some(Tab::new(self.forward_connection()?, self.endpoint(), self.shown_id(), tab)),
                Scope::Layer { .. } => None,
            },
        }
    }

    pub(crate) fn shelf_tab(&self) -> Option<&crate::float_shelf::Tab> {
        self.surface.float_shelf.accepted_tab().filter(|tab| self.current_control(tab.connection))
    }

    pub(super) fn sync_main_tab_shelf(&mut self) {
        let view = self.displayed.snapshot();
        let tab = self.surface.selected_tab_in(view).and_then(|id| {
            let window = view.window(id)?;
            let tab = Tab::new(
                self.control_state.accepted_epoch(),
                self.control_state.endpoint(),
                self.displayed.shown_id(),
                id,
            );
            self.surface.float_shelf.note_focus(&tab, window.raw());
            Some(tab)
        });
        self.surface.float_shelf.accept_tab(tab);
    }

    pub(crate) fn move_float_shelf(
        &mut self,
        corner: crate::settings::MinimizedFloatCorner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The shelf's movement already confirms a drop.
        if let Err(err) = self.change_setting(
            crate::setting_actions::MINIMIZED_FLOAT_CORNER_ACTION,
            Some(json!(corner.key())),
            false,
            window,
            cx,
        ) {
            self.toast(err, true);
            cx.notify();
        }
    }

    pub(crate) fn pane_style(&self) -> crate::settings::PaneStyle {
        if self.is_quick_terminal() {
            self.settings.quick_terminal_pane_style.unwrap_or(self.settings.pane_style)
        } else {
            self.settings.pane_style
        }
    }

    /// Space between the panes, around them and inside a float's edge.
    pub fn gap(&self) -> f32 {
        match self.pane_style() {
            crate::settings::PaneStyle::Comfortable => crate::stage::GAP,
            crate::settings::PaneStyle::Compact => crate::stage::GAP_COMPACT,
        }
    }

    pub(super) fn can_split_target(&self, vertical: bool) -> bool {
        let Some(block) = self.target_block() else { return true };
        self.can_split_block(&block, vertical)
    }

    pub(super) fn can_split_block(&self, block: &str, vertical: bool) -> bool {
        let Some(metrics) = &self.surface.metrics else { return true };
        let unzoomed;
        let placement = match self.stage_tab() {
            Some(w)
                if !self.is_layer_stage()
                    && (w.tiled_zoomed_block_id().is_some() || w.fullscreen_zoomed_block_id().is_some()) =>
            {
                unzoomed = crate::split::place_window_unzoomed(w.raw(), self.surface.stage_area, self.gap());
                &unzoomed
            }
            _ => &self.surface.placement,
        };
        let Some(bounds) = placement.bounds_of(block) else { return true };
        let mode = self.settings.pane_headers;
        let top_inset = crate::header::pane_inset(placement, block, bounds, mode);
        // A pane split off below a floating card's top is clear of its bar.
        let lower_inset = if placement.float_of(block).is_some() { 0.0 } else { crate::header::tiled_inset(mode) };
        metrics.can_split(bounds, top_inset, lower_inset, vertical, self.gap())
    }

    // Fullscreen zoom hides the layer geometry without changing membership.
    pub fn floating_layer_id(&self, block: &str) -> Option<&str> {
        let layers = self.floating_pane_tab(block)?.raw()["layers"].as_array()?;
        layers
            .iter()
            .filter(|layer| layer["kind"] != "tiled")
            .find(|layer| {
                layer["blocks"].as_array().is_some_and(|blocks| blocks.iter().any(|b| b["block_id"] == block))
            })?
            .get("layer_id")?
            .as_str()
    }

    fn floating_pane_tab(&self, block: &str) -> Option<rex_core::view::Window<'_>> {
        if self.presenters.has_assignments() { self.snapshot().window_of(block) } else { self.stage_tab() }
    }

    pub fn tiled_anchor(&self, block: &str) -> Option<String> {
        let window = self.floating_pane_tab(block)?;
        window.tiled_zoomed_block_id().map(str::to_owned).or_else(|| session::tab_anchor(window.raw()))
    }

    /// Moves a floating block back into the tiled layout beside a tiled sibling.
    pub fn unfloat_block(&mut self, block: &str) -> bool {
        let Some(anchor) = self.tiled_anchor(block) else { return false };
        self.selecting_focus();
        self.queue_focus_mutation(
            "session.move_block",
            json!({
                "session_id": self.shown_id(),
                "block_id": block,
                "anchor_block_id": anchor,
                "direction": "horizontal",
                "side": "after",
                "ratio": 0.5,
            }),
        );
        true
    }

    /// Moves `block` into the tab `window_id`, to the right of that tab's
    /// focused pane, and focuses it there. False when the tab has no tiled pane.
    pub fn move_block_to_tab(&mut self, block: &str, window_id: &str) -> bool {
        if self.is_quick_terminal() {
            return false;
        }
        let Some(anchor) = self.snapshot().window(window_id).and_then(|w| session::tab_anchor(w.raw())) else {
            return false;
        };
        self.selecting_focus();
        self.call_ordered(
            "session.move_block",
            json!({
                "session_id": self.shown_id(),
                "block_id": block,
                "anchor_block_id": anchor,
                "direction": "horizontal",
                "side": "after",
                "ratio": 0.5,
            }),
        );
        self.queue_moved_pane_focus(window_id, block);
        true
    }
}
