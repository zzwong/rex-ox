use std::collections::HashSet;

use gpui_kit::{Context, Window};
use rex_core::session;
use serde_json::json;

use crate::float_shelf::{self, Lent, Tab, Target};

use super::{
    Workspace,
    presenters::{Identity, ResolvedScope, Scope},
};

#[cfg(test)]
mod tests;

impl Workspace {
    pub(crate) fn stage_tab(&self) -> Option<rex_core::view::Window<'_>> {
        self.stage_tab_entry().map(|(_, tab)| tab)
    }

    pub(crate) fn stage_tab_entry(&self) -> Option<(usize, rex_core::view::Window<'_>)> {
        let view = self.snapshot();
        let id = match &self.stage_scope {
            None => view.active_window_id()?,
            Some(Scope::Tab(tab) | Scope::Layer { tab, .. }) => tab,
        };
        view.windows().enumerate().find(|(_, tab)| tab.id() == Some(id))
    }

    pub(crate) fn is_layer_stage(&self) -> bool {
        matches!(self.stage_scope, Some(Scope::Layer { .. }))
    }

    pub(crate) fn stage_layer(&self) -> Option<(&str, &serde_json::Value)> {
        let view = self.snapshot();
        let ResolvedScope::Layer { tab, layer, .. } = self.stage_scope.as_ref()?.resolve_in(view)? else {
            return None;
        };
        let raw = view.window(tab)?.raw()["layers"].as_array()?.iter().find(|l| l["layer_id"] == layer)?;
        Some((layer, &raw["layout"]))
    }

    pub(crate) fn stage_focused_block(&self) -> Option<&str> {
        if self.is_layer_stage() {
            return self.stage_layer()?.1["block_id"].as_str();
        }
        self.stage_tab()?.focused_block_id()
    }

    pub(crate) fn stage_lent_layers(&self, tab: &str) -> HashSet<&str> {
        if !self.presenters.has_assignments() {
            return HashSet::new();
        }
        let identity = Identity::new(self.incarnation(), self.endpoint(), self.shown_id());
        self.presenters.lent_layers(&identity, self.snapshot(), tab)
    }

    pub(crate) fn shelf_loans(&self, tab: &str) -> Vec<Lent> {
        if !self.presenters.has_assignments() {
            return Vec::new();
        }
        let identity = Identity::new(self.incarnation(), self.endpoint(), self.shown_id());
        self.presenters
            .lent_layer_windows(&identity, self.snapshot(), tab)
            .map(|(layer, block, token)| Lent { layer: layer.into(), block: block.into(), token })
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
        let identity = Identity::new(self.incarnation(), self.endpoint(), self.shown_id());
        self.presenters.lent_layer_windows(&identity, self.snapshot(), tab).any(|(layer, block, token)| {
            (layer, block, token) == (lent.layer.as_str(), lent.block.as_str(), lent.token)
        })
    }

    pub(crate) fn restore_lent_float(&mut self, tab: &Tab, lent: Lent, cx: &mut Context<Self>) {
        if self.valid_shelf_target(tab, &Target::Lent(lent.clone())) {
            self.restore_presenter(lent.token, cx);
        }
    }

    pub(crate) fn stage_shelf_tab(&self, tab: &str) -> Option<Tab> {
        match self.stage_scope {
            None => self.shelf_tab().cloned(),
            Some(Scope::Tab(_)) => {
                Some(crate::float_shelf::Tab::new(self.forward_connection()?, self.endpoint(), self.shown_id(), tab))
            }
            Some(Scope::Layer { .. }) => None,
        }
    }

    pub(crate) fn shelf_tab(&self) -> Option<&crate::float_shelf::Tab> {
        self.surface.float_shelf.accepted_tab().filter(|tab| self.current_control(tab.connection))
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

    /// Space between the panes, around them and inside a float's edge.
    pub fn gap(&self) -> f32 {
        match self.settings.pane_style {
            crate::settings::PaneStyle::Comfortable => crate::stage::GAP,
            crate::settings::PaneStyle::Compact => crate::stage::GAP_COMPACT,
        }
    }

    pub(super) fn can_split_target(&self, vertical: bool) -> bool {
        let Some(block) = self.target_block() else { return true };
        let Some(metrics) = &self.surface.metrics else { return true };
        let unzoomed;
        let placement = match self.snapshot().active_window() {
            Some(w) if w.tiled_zoomed_block_id().is_some() || w.fullscreen_zoomed_block_id().is_some() => {
                unzoomed = crate::split::place_window_unzoomed(w.raw(), self.surface.stage_area, self.gap());
                &unzoomed
            }
            _ => &self.surface.placement,
        };
        let Some(bounds) = placement.bounds_of(&block) else { return true };
        let mode = self.settings.pane_headers;
        let top_inset = crate::header::pane_inset(placement, &block, bounds, mode);
        // A pane split off below a floating card's top is clear of its bar.
        let lower_inset = if placement.float_of(&block).is_some() { 0.0 } else { crate::header::tiled_inset(mode) };
        metrics.can_split(bounds, top_inset, lower_inset, vertical, self.gap())
    }

    // Fullscreen zoom hides the layer geometry without changing membership.
    pub fn floating_layer_id(&self, block: &str) -> Option<&str> {
        let layers = self.snapshot().active_window()?.raw()["layers"].as_array()?;
        layers
            .iter()
            .filter(|layer| layer["kind"] != "tiled")
            .find(|layer| {
                layer["blocks"].as_array().is_some_and(|blocks| blocks.iter().any(|b| b["block_id"] == block))
            })?
            .get("layer_id")?
            .as_str()
    }

    pub fn tiled_anchor(&self) -> Option<String> {
        let window = self.snapshot().active_window()?;
        window.tiled_zoomed_block_id().map(str::to_owned).or_else(|| session::tab_anchor(window.raw()))
    }

    /// Moves a floating block back into the tiled layout beside a tiled sibling.
    pub fn unfloat_block(&mut self, block: &str) -> bool {
        let Some(anchor) = self.tiled_anchor() else { return false };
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
        true
    }

    /// Moves `block` into the tab `window_id`, to the right of that tab's
    /// focused pane, and focuses it there. False when the tab has no tiled pane.
    pub fn move_block_to_tab(&mut self, block: &str, window_id: &str) -> bool {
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
        self.call_ordered("session.focus_block", json!({"session_id": self.shown_id(), "block_id": block}));
        true
    }
}
