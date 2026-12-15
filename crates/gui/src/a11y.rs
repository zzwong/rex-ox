use gpui_kit::*;

/// A notice can display private details. Announce only a fixed label.
pub(crate) fn notice_status(row: Stateful<Div>, message: &'static str) -> Stateful<Div> {
    row.role(Role::Status)
        .aria_label(message)
        .a11y_synthetic_children(|tree| tree.parent_node().set_live(accesskit::Live::Polite))
}

/// GPUI's Div builder has no disabled accessibility property. Keep the same
/// layout node and interaction handlers when writing the AccessKit flag.
pub(crate) struct Control {
    inner: Stateful<Div>,
    enabled: bool,
}

impl Control {
    pub(crate) fn new(inner: Stateful<Div>, enabled: bool) -> Self {
        Self { inner, enabled }
    }

    pub(crate) fn description(self, description: impl Into<SharedString>) -> Self {
        Self::new(self.inner.aria_description(description), self.enabled)
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn map_element(self, map: impl FnOnce(Stateful<Div>) -> Stateful<Div>) -> Self {
        Self::new(map(self.inner), self.enabled)
    }
}

impl ParentElement for Control {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}

impl Element for Control {
    type RequestLayoutState = <Stateful<Div> as Element>::RequestLayoutState;
    type PrepaintState = <Stateful<Div> as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Element::id(&self.inner)
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.inner.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner.prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(id, inspector, bounds, layout, prepaint, window, cx);
    }

    fn a11y_role(&self) -> Option<Role> {
        self.inner.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.inner.write_a11y_info(node);
        if !self.enabled {
            node.set_disabled();
            node.remove_action(accesskit::Action::Click);
        }
    }
}

/// GPUI traverses the whole window. Skip stops outside the modal before the
/// next frame publishes focus. If there are no stops, keep the card focused.
pub(crate) fn dialog_tab(ev: &KeyDownEvent, scope: &FocusHandle, window: &mut Window, cx: &mut App) -> bool {
    let mut mods = ev.keystroke.modifiers;
    let backwards = std::mem::take(&mut mods.shift);
    if ev.keystroke.key != "tab" || mods != Modifiers::default() {
        return false;
    }
    let advance = if backwards { Window::focus_prev } else { Window::focus_next };
    let mut visited = Vec::new();
    loop {
        advance(window, cx);
        if scope.contains_focused(window, cx) {
            break;
        }
        let focus = window.focused(cx);
        if visited.contains(&focus) {
            scope.focus(window, cx);
            break;
        }
        visited.push(focus);
    }
    window.prevent_default();
    cx.stop_propagation();
    true
}
