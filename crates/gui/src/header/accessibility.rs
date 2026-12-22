use super::*;
use crate::{commands::TOGGLE_SIDEBAR, float_resize::float_drawn_bounds};

#[derive(Clone, Copy, Hash)]
enum Item {
    Title,
    Sidebar,
    Button(HeaderBtn),
}

#[derive(Hash)]
pub(crate) struct NodeKey(String, bool, Item);

#[derive(Clone, Copy)]
enum Action {
    Sidebar,
    Button(HeaderBtn),
}

pub(crate) struct HeaderAction {
    key: String,
    block: String,
    action: Action,
    at: Point<Pixels>,
}

pub(crate) struct HeaderNode {
    pub key: NodeKey,
    pub node: accesskit::Node,
    pub action: Option<HeaderAction>,
}

impl HeaderNode {
    fn new(
        surface: Surface<'_>,
        item: Item,
        name: &str,
        bounds: Bounds<Pixels>,
        toggled: Option<bool>,
        action: Option<HeaderAction>,
        scale: f32,
    ) -> Self {
        let mut node = if matches!(item, Item::Title) {
            let mut label = accesskit::Node::new(Role::Label);
            label.set_value(name);
            label
        } else {
            let mut button = accesskit::Node::new(Role::Button);
            button.set_label(name);
            button
        };
        // AccessKit uses physical pixels, including on Wayland.
        let px = |v: Pixels| f64::from(v.as_f32() * scale);
        node.set_bounds(accesskit::Rect {
            x0: px(bounds.left()),
            y0: px(bounds.top()),
            x1: px(bounds.right()),
            y1: px(bounds.bottom()),
        });
        if let Some(on) = toggled {
            node.set_toggled(if on { Toggled::True } else { Toggled::False });
        }
        if action.is_some() {
            node.add_action(AccessibleAction::Click);
        } else if !matches!(item, Item::Title) {
            node.set_disabled();
        }
        Self { key: NodeKey(surface.key().into(), matches!(surface, Surface::Floating(_)), item), node, action }
    }
}

impl Workspace {
    pub(crate) fn pane_header_nodes(
        &self,
        drawn: &[(String, Bounds<Pixels>)],
        shift: Point<Pixels>,
        pointer: Option<Point<Pixels>>,
        frame_clip: Bounds<Pixels>,
        active_drag: bool,
        window: &mut Window,
    ) -> Vec<HeaderNode> {
        let mut nodes = Vec::new();
        let focused = self.stage_focused_block();
        let hovered = self.hovered_pane_header(pointer);
        let mut append = |surface: Surface<'_>,
                          block: &str,
                          clip,
                          layout: HeaderLayout,
                          (reserve_icon, pill_pointer): (bool, Option<Point<Pixels>>),
                          window: &mut Window| {
            let clip = frame_clip.intersect(&clip);
            let scale = window.scale_factor();
            let key = surface.key();
            let base = self.block_presentation(block).title;
            let title = HeaderTitle { base: &base, host: self.pane_host_label(block) };
            let max = layout.title_max();
            let line = title_line(layout.title, title, [transparent_black(); 2], max, reserve_icon, window);
            let pill = pill_pointer.and_then(|p| {
                drag_pill_rect(&layout, line.as_ref())
                    .filter(|&pill| pill_hit_area(layout.title, clip, pill).contains(&p))
            });
            let title_bounds = pill
                .or_else(|| line.map(|label| Bounds::new(label.at, size(label.line.width, layout.title.size.height))))
                .or_else(|| {
                    (max >= TITLE_MIN)
                        .then(|| tile_paint::centered(title_icon(layout.title), size(px(ICON), px(ICON)), window))
                });
            let visible = |bounds: Bounds<Pixels>| {
                let bounds = bounds.intersect(&clip);
                let at = bounds.center();
                (!bounds.is_empty()
                    && !self.surface.float_shelf.occludes_point(at)
                    && !self.over_folding_toolbar(at, window)
                    && self.header_surface_at(at).is_some_and(|(s, _)| s.key() == key))
                .then_some(bounds)
            };
            if let Some(bounds) = title_bounds.and_then(visible) {
                let mut node = HeaderNode::new(surface, Item::Title, &title.full(), bounds, None, None, scale);
                // The card in the pane is painted, so the title carries it for screen readers.
                if let Some(availability) = self.pane_availability(block) {
                    node.node.set_description(availability.description());
                }
                nodes.push(node);
            }
            if let Some(bounds) = layout.toggle.and_then(visible) {
                let at = bounds.center();
                let action = self.sidebar_toggle_at(at, window).is_some_and(|b| b == block).then(|| HeaderAction {
                    key: key.into(),
                    block: block.into(),
                    action: Action::Sidebar,
                    at,
                });
                nodes.push(HeaderNode::new(surface, Item::Sidebar, TOGGLE_SIDEBAR, bounds, None, action, scale));
            }
            if layout.buttons.is_empty() {
                return;
            }
            let zoomed = self.header_allow(block).zoomed;
            for (btn, bounds) in layout.buttons {
                let Some(bounds) = visible(bounds) else { continue };
                let at = bounds.center();
                let action = self
                    .button_at(at)
                    .is_some_and(|hit| hit.enabled && hit.key == key && hit.block == block && hit.btn == btn)
                    .then(|| HeaderAction { key: key.into(), block: block.into(), action: Action::Button(btn), at });
                let toggled = match btn {
                    FloatButton => Some(false),
                    Dock => Some(true),
                    Zoom => Some(zoomed),
                    _ => None,
                };
                let mut button =
                    HeaderNode::new(surface, Item::Button(btn), btn.label(zoomed), bounds, toggled, action, scale);
                if let Some(hint) = btn.hint(&self.keys) {
                    button.node.set_description(hint);
                }
                nodes.push(button);
            }
        };
        for (block, r) in drawn {
            if self.surface.placement.float_of(block).is_none()
                && let Some(hb) = self.painted_tiled_bar(block, *r)
            {
                let show_buttons = focused == Some(block) || hovered == Some(block);
                let allow = show_buttons.then(|| self.header_allow(block));
                let layout = self.tiled_header_layout(block, hb, allow);
                let p = self.pill_pointer(block, pointer.filter(|_| hovered == Some(block)), window, active_drag);
                append(
                    Surface::Tiled(block),
                    block,
                    *r,
                    layout,
                    (show_buttons && self.can_drag_tiled(block), p),
                    window,
                );
            }
        }
        for f in &self.surface.placement.floats {
            if self.surface.float_shelf.hides_float(&f.layer) || self.surface.float_shelf.animating(&f.layer) {
                continue;
            }
            let r = float_drawn_bounds(f, drawn, shift);
            let show_buttons = f.blocks.iter().any(|b| focused == Some(b)) || hovered == Some(&f.layer);
            append(
                Surface::Floating(f),
                &self.float_target(f),
                r,
                self.float_header_layout(bar(r), show_buttons),
                (false, None),
                window,
            );
        }
        nodes
    }

    pub(crate) fn activate_header_action(
        &mut self,
        target: &HeaderAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A queued action can arrive after the pane moved, or after a prompt or drag took over.
        if !self.stage_input_in(window)
            || self.surface.drag.is_some()
            || cx.has_active_drag()
            || window.has_active_prompt()
            || self.drag_obscured_by_overlay()
            || self.surface.float_shelf.occludes_point(target.at)
            || self.over_folding_toolbar(target.at, window)
            || !self.stage_tab().is_some_and(|w| w.blocks().any(|b| b.id() == Some(&target.block)))
        {
            return;
        }
        let hit = match target.action {
            Action::Sidebar if self.sidebar_toggle_at(target.at, window).as_deref() == Some(&target.block) => None,
            Action::Button(btn) => {
                let Some(hit) = self
                    .button_at(target.at)
                    .filter(|hit| hit.enabled && hit.key == target.key && hit.block == target.block && hit.btn == btn)
                else {
                    return;
                };
                Some(hit)
            }
            Action::Sidebar => return,
        };
        self.surface.focus.focus(window, cx);
        self.surface.hover_focus.cancel();
        self.close_find(window, cx);
        if let Some(hit) = hit {
            self.run_header_button(&hit, window, cx);
        } else {
            self.command(Command::ToggleSidebar, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn nodes_use_painted_button_rectangles_and_tooltip_names() {
        let hb = Bounds::new(point(px(12.0), px(50.0)), size(px(400.0), px(HEADER)));
        for (buttons, zoomed) in [(TILED, false), (ZOOMED, true), (FLOATING, false)] {
            for (btn, bounds) in button_rects(hb, buttons) {
                let name = btn.label(zoomed);
                let id = Surface::Tiled("pane");
                let n = HeaderNode::new(id, Item::Button(btn), name, bounds, None, None, 2.0).node;
                assert_eq!(n.role(), Role::Button);
                assert!(!n.label().unwrap().is_empty());
                assert_eq!(n.label(), Some(name));
                let r = n.bounds().unwrap();
                assert_eq!(r.x0 / 2.0, f64::from(bounds.left().as_f32()));
                assert_eq!(r.y0 / 2.0, f64::from(bounds.top().as_f32()));
                assert_eq!(r.x1 / 2.0, f64::from(bounds.right().as_f32()));
                assert_eq!(r.y1 / 2.0, f64::from(bounds.bottom().as_f32()));
                assert!(n.is_disabled());
                assert!(!n.supports_action(AccessibleAction::Click));
            }
        }
    }

    #[::core::prelude::v1::test]
    fn title_and_sidebar_are_named_and_only_the_sidebar_is_an_action() {
        let r = Bounds::new(point(px(8.0), px(2.0)), size(px(24.0), px(24.0)));
        let surface = Surface::Tiled("pane");
        let title = HeaderNode::new(surface, Item::Title, "Pane title", r, None, None, 1.0).node;
        assert_eq!(title.role(), Role::Label);
        assert_eq!(title.value(), Some("Pane title"));
        assert!(!title.is_disabled());
        assert!(!title.supports_action(AccessibleAction::Click));
        let action = HeaderAction { key: "pane".into(), block: "pane".into(), action: Action::Sidebar, at: r.center() };
        let sidebar = HeaderNode::new(surface, Item::Sidebar, TOGGLE_SIDEBAR, r, None, Some(action), 1.0).node;
        assert_eq!(sidebar.label(), Some("Toggle Sidebar"));
        assert_eq!(sidebar.bounds(), Some(accesskit::Rect { x0: 8.0, y0: 2.0, x1: 32.0, y1: 26.0 }));
        assert!(sidebar.supports_action(AccessibleAction::Click));
    }
}
