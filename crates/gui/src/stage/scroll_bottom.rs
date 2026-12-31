use gpui_kit::{prelude::*, *};

use super::{StageHits, float_drawn_bounds, geometry::INSET};
use crate::{
    chrome,
    icons::{IconName, sized},
    theme::{alpha, color},
    themes::mix,
    workspace::Workspace,
};

const LABEL: &str = "Scroll to Bottom";
const SIDE: f32 = 30.0;

impl Workspace {
    fn can_scroll_to_bottom(&self, block: &str) -> bool {
        self.terminals
            .get(block)
            .is_some_and(|term| term.pane.ready() && !term.frame.alternate_screen && term.pane.scrolled().is_some())
            && self.surface.copy.as_ref().is_none_or(|copy| copy.block != block)
            && self.is_terminal_block(block)
            && self.pane_availability(block).is_none()
            && self.pointer_pane_current(block)
    }

    fn scroll_button_bounds(&self, block: &str, pane: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        let inset = if self.surface.placement.float_of(block).is_some() { crate::float_resize::GRIP } else { INSET };
        let offset = px(SIDE + inset);
        let extent = offset + px(INSET);
        if pane.size.width < extent || pane.size.height < extent + px(self.pane_inset(block, pane)) {
            return None;
        }
        Some(Bounds { origin: pane.bottom_right() - point(offset, offset), size: size(px(SIDE), px(SIDE)) })
    }

    // Button hitboxes sit above the stage, so don't install one through another layer.
    fn scroll_button_covered(&self, block: &str, bounds: Bounds<Pixels>, hits: &StageHits) -> bool {
        let shelf = &self.surface.float_shelf;
        shelf.slots().iter().any(|slot| shelf.covers(slot) && slot.bounds.intersects(&bounds))
            || shelf.silhouettes().iter().any(|s| s.bounds.intersects(&bounds))
            || self.surface.note_bounds.get(block).is_some_and(|r| r.intersects(&bounds))
            || self.surface.placement.floats.iter().rev().take_while(|f| !f.blocks.iter().any(|b| b == block)).any(
                |f| !shelf.hides_float(&f.layer) && float_drawn_bounds(f, &hits.drawn, hits.shift).intersects(&bounds),
            )
            || self.pane_under(bounds.center()) != Some(block)
    }

    fn scroll_button_blocked(&self, bounds: Bounds<Pixels>, window: &Window, cx: &App) -> bool {
        self.surface.drag.is_some()
            || cx.has_active_drag()
            || window.has_active_prompt()
            || self.surface.menu.is_some()
            || self.surface.has_question_card()
            || (self.surface.key.allows_stage_input()
                && (self.drag_obscured_by_overlay()
                    || self.over_folding_toolbar(bounds.origin, window)
                    || self.over_folding_toolbar(bounds.bottom_right(), window)))
    }

    pub(crate) fn activate_scroll_button(
        &mut self,
        block: &str,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stage_pointer_in(window)
            && self.surface.painted_scroll_buttons.get(block) == Some(&bounds)
            && !self.scroll_button_blocked(bounds, window, cx)
            && self.can_scroll_to_bottom(block)
        {
            self.scroll_to_bottom_on(block, window, cx);
        }
    }

    pub(super) fn scroll_bottom_buttons(
        &mut self,
        hits: &StageHits,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.surface.painted_scroll_buttons.clear();
        let mut buttons = Vec::new();
        if !self.stage_pointer_in(window) {
            return buttons;
        }
        for (block, pane) in &self.surface.painted {
            if !self.can_scroll_to_bottom(block) {
                continue;
            }
            let Some(bounds) = self.scroll_button_bounds(block, *pane) else { continue };
            if self.scroll_button_blocked(bounds, window, cx) || self.scroll_button_covered(block, bounds, hits) {
                continue;
            }
            self.surface.painted_scroll_buttons.insert(block.clone(), bounds);
            let key = self.surface.key;
            let owner = cx.entity().downgrade();
            let theme = self.base_interface_theme();
            let id = SharedString::from(format!("scroll-bottom:{block}"));
            let block = block.clone();
            let activate = move |window: &mut Window, cx: &mut App| {
                key.update(&owner, cx, |ws, cx| ws.activate_scroll_button(&block, bounds, window, cx));
            };
            let accessible = activate.clone();
            let button = div()
                .id(id.clone())
                .debug_selector(|| id.to_string())
                .role(Role::Button)
                .aria_label(LABEL)
                .cursor_pointer()
                .size(px(SIDE))
                .rounded_full()
                .border_1()
                .border_color(alpha(theme.accent, 0.55))
                .bg(color(theme.raised))
                .text_color(color(theme.legible(theme.accent, [theme.raised])))
                .hover(|d| d.bg(color(mix(theme.raised, theme.accent, 0.15))))
                .active(|d| d.bg(color(mix(theme.raised, theme.accent, 0.3))))
                .flex()
                .items_center()
                .justify_center()
                .child(sized(IconName::ArrowDown, 18.0))
                .on_any_mouse_down(|_, window, _| window.prevent_default())
                .on_click(move |event, window, cx| {
                    if let ClickEvent::Mouse(click) = event
                        && (click.down.button != MouseButton::Left || click.up.button != MouseButton::Left)
                    {
                        return;
                    }
                    activate(window, cx);
                })
                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| accessible(window, cx));
            let button = chrome::plain_tip(button, id.clone(), LABEL, true, &theme).block_mouse_except_scroll();
            let mut element = crate::bounds::watching(button, id).into_any_element();
            element.prepaint_as_root(bounds.origin, bounds.size.map(AvailableSpace::Definite), window, cx);
            buttons.push(element);
        }
        buttons
    }
}
