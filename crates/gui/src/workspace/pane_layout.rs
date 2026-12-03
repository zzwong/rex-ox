use gpui_kit::{Context, Window};
use rex_core::{session, view::SessionView};
use serde_json::json;

use super::Workspace;

impl Workspace {
    pub(crate) fn shelf_tab(&self) -> Option<&crate::float_shelf::Tab> {
        self.float_shelf.accepted_tab().filter(|tab| self.current_control(tab.connection))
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
        let Some(metrics) = &self.metrics else { return true };
        let unzoomed;
        let placement = match SessionView::of(&self.view).active_window() {
            Some(w) if w.tiled_zoomed_block_id().is_some() || w.fullscreen_zoomed_block_id().is_some() => {
                unzoomed = crate::split::place_window_unzoomed(w.raw(), self.stage_area, self.gap());
                &unzoomed
            }
            _ => &self.placement,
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
        let layers = session::active_window(&self.view)?["layers"].as_array()?;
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
        let window = SessionView::of(&self.view).active_window()?;
        window.tiled_zoomed_block_id().map(str::to_owned).or_else(|| session::tab_anchor(window.raw()))
    }

    /// Moves a floating block back into the tiled layout beside a tiled sibling.
    pub fn unfloat_block(&mut self, block: &str) -> bool {
        let Some(anchor) = self.tiled_anchor() else { return false };
        self.selecting_focus();
        self.call_ordered(
            "session.move_block",
            json!({
                "session_id": self.session_id,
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
        let Some(anchor) = SessionView::of(&self.view).window(window_id).and_then(|w| session::tab_anchor(w.raw()))
        else {
            return false;
        };
        self.selecting_focus();
        self.call_ordered(
            "session.move_block",
            json!({
                "session_id": self.session_id,
                "block_id": block,
                "anchor_block_id": anchor,
                "direction": "horizontal",
                "side": "after",
                "ratio": 0.5,
            }),
        );
        self.call_ordered("session.focus_block", json!({"session_id": self.session_id, "block_id": block}));
        true
    }
}
