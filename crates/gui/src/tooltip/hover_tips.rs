use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Instant,
};

use gpui_kit::{
    AnyElement, App, Bounds, DispatchPhase, Global, IntoElement, MouseExitEvent, MouseMoveEvent, Pixels, Point, Styled,
    Window, canvas, px,
};

use super::{Body, Hover, MeasuredAnchor, Side, sidebar_card_contains, window_key};

/// Hover arrives in element callbacks that can't reach the workspace, so the app holds it until a frame reads it.
#[derive(Clone, Default)]
pub(crate) struct HoverCallbacks(Rc<RefCell<CallbackState>>);

#[derive(Default)]
struct CallbackState {
    /// In the order the pointer entered; the innermost control is the one shown.
    hovered: Vec<Hover>,
    laid_out: HashMap<u64, HashSet<String>>,
    highlight: Option<String>,
}

struct AppHoverTips(HoverCallbacks);

impl Global for AppHoverTips {}

impl HoverCallbacks {
    pub(crate) fn for_app(cx: &mut App) -> Self {
        if let Some(global) = cx.try_global::<AppHoverTips>() {
            return global.0.clone();
        }
        let callbacks = Self::default();
        cx.set_global(AppHoverTips(callbacks.clone()));
        // Window cleanup must outlive any workspace that occupied it.
        cx.on_window_closed(|cx, closed| {
            cx.global::<AppHoverTips>().0.close_window(closed.as_u64());
        })
        .detach();
        callbacks
    }

    pub(super) fn enter(&self, hover: Hover) {
        let mut state = self.0.borrow_mut();
        // Equal keys replace in place even when the new control is in another window.
        match state.hovered.iter_mut().find(|held| held.key == hover.key) {
            Some(held) => *held = hover,
            None => state.hovered.push(hover),
        }
    }

    pub(crate) fn leave(&self, key: &str) {
        self.0.borrow_mut().hovered.retain(|held| held.key != key);
    }

    fn latest(&self, id: u64) -> Option<Hover> {
        self.0.borrow().hovered.iter().rev().find(|held| held.window == id).cloned()
    }

    fn begin_frame(&self, id: u64) {
        self.prune_unlaid_out(id);
        self.0.borrow_mut().laid_out.remove(&id);
    }

    fn prune_unlaid_out(&self, id: u64) {
        let CallbackState { hovered, laid_out, .. } = &mut *self.0.borrow_mut();
        let keys = laid_out.get(&id);
        // A control that went without a hover-out leaves nothing behind.
        hovered.retain(|held| held.window != id || keys.is_some_and(|keys| keys.contains(&held.key)));
    }

    pub(super) fn mark_laid_out(&self, key: &str, id: u64) {
        self.0.borrow_mut().laid_out.entry(id).or_default().insert(key.to_owned());
    }

    pub(super) fn laid_out(&self, key: &str, id: u64) -> bool {
        self.0.borrow().laid_out.get(&id).is_some_and(|keys| keys.contains(key))
    }

    fn close_window(&self, id: u64) {
        let mut state = self.0.borrow_mut();
        state.laid_out.remove(&id);
        state.hovered.retain(|held| held.window != id);
    }

    pub(crate) fn track_highlight(&self, key: &str, hovered: bool) -> bool {
        let mut state = self.0.borrow_mut();
        if hovered {
            state.highlight = Some(key.to_owned());
            true
        } else if state.highlight.as_deref() == Some(key) {
            state.highlight = None;
            true
        } else {
            false
        }
    }

    fn highlights(&self, key: &str) -> bool {
        self.0.borrow().highlight.as_deref() == Some(key)
    }
}

pub(crate) const SIDEBAR_CLOSE_PREFIX: &str = "sidebar-close:";

pub(crate) struct HoverTips {
    callbacks: HoverCallbacks,
    shown: Option<Shown>,
    dismissed: Option<String>,
    sidebar_tabs: HashSet<(String, String, String)>,
    sidebar_pointer: Rc<SidebarPointer>,
}

#[derive(Default)]
struct SidebarPointer {
    in_window: Cell<bool>,
    held: Cell<Option<Point<Pixels>>>,
}

pub(crate) struct Shown {
    pub(crate) hover: Hover,
    pub(crate) at: Instant,
    sidebar: Option<SidebarTip>,
}

#[derive(Default)]
struct SidebarTip {
    /// The row reports its clipped bounds during prepaint, even after hover-out.
    anchor: MeasuredAnchor,
    card: Option<Bounds<Pixels>>,
    button_tip: Option<(Hover, Instant)>,
}

pub(crate) struct SidebarOverlay {
    pub(crate) anchor: MeasuredAnchor,
    pub(crate) button_tip: Option<(Hover, Instant)>,
}

impl HoverTips {
    pub(crate) fn bind(cx: &mut App) -> Self {
        Self::new(HoverCallbacks::for_app(cx))
    }

    fn new(callbacks: HoverCallbacks) -> Self {
        Self { callbacks, shown: None, dismissed: None, sidebar_tabs: HashSet::new(), sidebar_pointer: Rc::default() }
    }

    pub(crate) fn begin_frame(&self, window: &Window) {
        self.callbacks.begin_frame(window_key(window));
    }

    pub(crate) fn forget(&self, key: &str) {
        self.callbacks.leave(key);
    }

    pub(crate) fn highlights(&self, key: &str) -> bool {
        self.callbacks.highlights(key)
    }

    pub(crate) fn reset(&mut self) {
        self.shown = None;
        self.dismissed = None;
    }

    pub(crate) fn sync(&mut self, window: &Window, sidebar_tabs: bool) -> bool {
        self.reconcile(window_key(window), window.mouse_position(), sidebar_tabs)
    }

    pub(crate) fn track_sidebar_tabs(&mut self, tabs: HashSet<(String, String, String)>, at: Option<Point<Pixels>>) {
        let previous = std::mem::replace(&mut self.sidebar_tabs, tabs);
        let Some(at) = at else { return };
        if previous.is_subset(&self.sidebar_tabs) {
            return;
        }
        self.sidebar_pointer.held.set(Some(at));
        if self.shown.as_ref().is_some_and(|shown| shown.hover.key.starts_with(SIDEBAR_CLOSE_PREFIX)) {
            self.shown = None;
        } else if let Some(sidebar) = self.shown.as_mut().and_then(|shown| shown.sidebar.as_mut()) {
            sidebar.button_tip = None;
        }
    }

    pub(crate) fn clear_sidebar_tabs(&mut self) {
        self.sidebar_tabs.clear();
    }

    pub(crate) fn sidebar_pointer_position(&self, window: &Window) -> Option<Point<Pixels>> {
        (self.sidebar_pointer.in_window.get() || window.is_window_hovered()).then(|| window.mouse_position())
    }

    pub(crate) fn clear_sidebar_close_hold(&self) {
        self.sidebar_pointer.held.set(None);
    }

    pub(crate) fn sidebar_pointer_input(&self) -> AnyElement {
        let pointer = self.sidebar_pointer.clone();
        let callbacks = self.callbacks.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                // A held tooltip has no overlay to prune its anchor this frame.
                if pointer.held.get().is_some() {
                    callbacks.prune_unlaid_out(window_key(window));
                }
                let motion = pointer.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture {
                        motion.in_window.set(true);
                        if motion.held.get().is_some_and(|held| held != ev.position) {
                            motion.held.set(None);
                            window.refresh();
                        }
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        pointer.in_window.set(false);
                        pointer.held.set(None);
                    }
                });
            },
        )
        .absolute()
        .size(px(0.0))
        .into_any_element()
    }

    // A new rest needs a frame when the delay expires, even without pointer motion.
    fn reconcile(&mut self, id: u64, p: Point<Pixels>, sidebar_tabs: bool) -> bool {
        let mut hover = self.callbacks.latest(id);
        if let Some(shown) = &mut self.shown
            && let Some(sidebar) = &shown.sidebar
        {
            let matching = hover.as_mut().filter(|hover| hover.key == shown.hover.key);
            match sidebar.anchor.get().filter(|_| sidebar_tabs) {
                Some(bounds) => {
                    shown.hover.bounds = bounds;
                    if let Some(hover) = matching {
                        hover.bounds = bounds;
                        shown.hover = hover.clone();
                    }
                }
                None => {
                    self.callbacks.leave(&shown.hover.key);
                    self.shown = None;
                    hover = self.callbacks.latest(id);
                }
            }
        }
        if self.sidebar_pointer.held.get() == Some(p)
            && hover.as_ref().is_some_and(|tip| tip.key.starts_with(SIDEBAR_CLOSE_PREFIX))
        {
            hover = None;
        }
        // Keep the card on the way across the close button without taking away the button's tooltip.
        if sidebar_tabs
            && let Some(shown) = &mut self.shown
            && let Some(sidebar) = &mut shown.sidebar
            && let Some(card) = sidebar.card
            && sidebar_card_contains(shown.hover.bounds, card, p)
        {
            let nested = hover.filter(|hover| {
                matches!(hover.body, Body::Text { .. })
                    && hover.bounds.contains(&p)
                    && shown.hover.bounds.contains(&hover.bounds.center())
            });
            match (&mut sidebar.button_tip, nested) {
                (Some((tip, _)), Some(hover)) if tip.key == hover.key => *tip = hover,
                (_, Some(hover)) => {
                    sidebar.button_tip = Some((hover, Instant::now()));
                    return true;
                }
                (_, None) => sidebar.button_tip = None,
            }
            return false;
        }
        let Some(hover) = hover else {
            self.reset();
            return false;
        };
        if !hover.bounds.contains(&p) || (!sidebar_tabs && matches!(hover.body, Body::SidebarTab(_))) {
            self.callbacks.leave(&hover.key);
            self.shown = None;
            return false;
        }
        if self.dismissed.as_deref() == Some(hover.key.as_str()) {
            self.shown = None;
            return false;
        }
        self.dismissed = None;
        match &mut self.shown {
            Some(shown) if shown.hover.key == hover.key => {
                shown.hover = hover;
                false
            }
            _ => {
                let sidebar = matches!(hover.body, Body::SidebarTab(_)).then(SidebarTip::default);
                self.shown = Some(Shown { hover, at: Instant::now(), sidebar });
                true
            }
        }
    }

    pub(crate) fn shown(&self) -> Option<&Shown> {
        self.shown.as_ref()
    }

    pub(crate) fn dismiss_card(&mut self) -> bool {
        let Some(shown) = self.shown.as_ref().filter(|shown| {
            matches!(shown.hover.body, Body::ToolbarTab { .. } | Body::SidebarTab(_) | Body::Activity(_))
        }) else {
            return false;
        };
        self.dismissed = Some(shown.hover.key.clone());
        self.shown = None;
        true
    }

    pub(crate) fn clear_shown(&mut self, key: &str) -> bool {
        self.shown.take_if(|shown| shown.hover.key == key).is_some()
    }

    pub(crate) fn shows_activity(&self) -> bool {
        self.shown.as_ref().is_some_and(|shown| matches!(shown.hover.body, Body::Activity(_)))
    }

    pub(crate) fn measure_sidebar_tab(
        &mut self,
        key: &str,
        tab: &crate::tab_card::Tab,
        side: Side,
    ) -> Option<MeasuredAnchor> {
        let shown = self.shown.as_mut().filter(|shown| shown.hover.key == key)?;
        let sidebar = shown.sidebar.as_ref()?;
        // A title or the live/cache source can change while the pointer is still.
        shown.hover.body = Body::SidebarTab(tab.clone());
        shown.hover.side = side;
        Some(sidebar.anchor.clone())
    }

    pub(crate) fn reset_sidebar_anchor(&self) {
        if let Some(sidebar) = self.shown.as_ref().and_then(|shown| shown.sidebar.as_ref()) {
            sidebar.anchor.set(None);
        }
    }

    pub(crate) fn suppress_sidebar_overlay(&mut self) {
        if let Some(sidebar) = self.shown.as_mut().and_then(|shown| shown.sidebar.as_mut()) {
            sidebar.card = None;
            sidebar.button_tip = None;
        }
    }

    pub(crate) fn fall_back_to_button_tip(&mut self) -> bool {
        let Some((hover, at)) =
            self.shown.as_mut().and_then(|shown| shown.sidebar.as_mut()).and_then(|sidebar| sidebar.button_tip.take())
        else {
            return false;
        };
        // The button still owns the pointer after the last report disappears.
        self.shown = Some(Shown { hover, at, sidebar: None });
        true
    }

    pub(crate) fn update_sidebar_overlay(&mut self, card: Option<Bounds<Pixels>>) -> Option<SidebarOverlay> {
        let sidebar = self.shown.as_mut()?.sidebar.as_mut()?;
        sidebar.card = card;
        Some(SidebarOverlay { anchor: sidebar.anchor.clone(), button_tip: sidebar.button_tip.clone() })
    }

    #[cfg(test)]
    pub(crate) fn make_due_for_test(&mut self) -> Instant {
        let shown = self.shown.as_mut().expect("a tooltip is pending");
        shown.at -= super::DELAY;
        shown.at
    }

    #[cfg(test)]
    pub(crate) fn latest_for_test(&self, window: &Window) -> Option<Hover> {
        self.callbacks.latest(window_key(window))
    }
}

#[cfg(test)]
mod tests;
