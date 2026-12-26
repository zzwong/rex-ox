//! GPUI owns direct scrolling. Only the original view applies inertial travel.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{base::ScrollbarHandle, *};

use super::{Flick, capture, finger, interrupt};

pub(crate) fn interruptions() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|_: &MouseDownEvent, phase, _, cx| {
                if phase.capture() {
                    interrupt(cx);
                }
            });
            window.on_mouse_event(|_: &PinchEvent, phase, _, cx| {
                if phase.capture() {
                    interrupt(cx);
                }
            });
            window.on_mouse_event(|event: &ScrollEvent, phase, _, cx| {
                if phase.capture() {
                    capture(event, cx);
                }
            });
        },
    )
    .absolute()
}

#[derive(Clone, Copy, PartialEq)]
enum Route {
    Vertical,
    Horizontal,
    Sidebar,
    Both,
}

#[derive(IntoElement)]
struct Viewport<E: Element + InteractiveElement, H: ScrollbarHandle> {
    view: E,
    handle: H,
    route: Route,
}

pub(crate) fn list<E: Element + InteractiveElement, H: ScrollbarHandle + Clone>(
    view: E,
    handle: &H,
) -> impl IntoElement + use<E, H> {
    Viewport { view, handle: handle.clone(), route: Route::Vertical }
}

pub(crate) fn sidebar(view: Stateful<Div>, handle: &ScrollHandle) -> impl IntoElement + use<> {
    Viewport { view, handle: handle.clone(), route: Route::Sidebar }
}

pub(crate) fn horizontal(view: Stateful<Div>, handle: &ScrollHandle) -> impl IntoElement + use<> {
    Viewport { view, handle: handle.clone(), route: Route::Horizontal }
}

pub(crate) fn both(view: Stateful<Div>, handle: &ScrollHandle) -> impl IntoElement + use<> {
    Viewport { view, handle: handle.clone(), route: Route::Both }
}

#[derive(IntoElement)]
pub(crate) struct Untracked(Stateful<Div>, Route);

pub(crate) fn untracked(view: Stateful<Div>) -> Untracked {
    Untracked(view, Route::Vertical)
}

pub(crate) fn untracked_both(view: Stateful<Div>) -> Untracked {
    Untracked(view, Route::Both)
}

impl RenderOnce for Untracked {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = Element::id(&self.0).expect("scroll region id");
        let state = window.use_keyed_state((id, "scroll-offset"), cx, |_, _| ScrollHandle::new());
        let handle = state.read(cx).clone();
        Viewport { view: self.0.track_scroll(&handle), handle, route: self.1 }
    }
}

impl<E: Element + InteractiveElement, H: ScrollbarHandle> RenderOnce for Viewport<E, H> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { view, handle, route } = self;
        let id = Element::id(&view).expect("scroll region id");
        let state = window.use_keyed_state((id, "coast"), cx, |_, _| Rc::new(RefCell::new((Flick::default(), false))));
        let state = state.read(cx).clone();
        {
            let (flick, horizontal) = &mut *state.borrow_mut();
            if !window.is_window_active() {
                flick.stop();
            }
            if flick.running() {
                let delta = px(flick.step(cx));
                let mut offset = handle.offset();
                let extent = handle.content_size();
                let viewport = handle.viewport_bounds().size;
                let (value, max) = if *horizontal {
                    (&mut offset.x, extent.width - viewport.width)
                } else {
                    (&mut offset.y, extent.height - viewport.height)
                };
                let next = (*value + delta).clamp(-max.max(px(0.)), px(0.));
                if next == *value && delta != px(0.) {
                    flick.stop();
                }
                *value = next;
                handle.set_offset(offset);
                if flick.running() {
                    window.request_animation_frame();
                }
            }
        }
        let owner = window.current_view();
        let line_height = window.line_height();
        view.on_scroll(move |event, _, cx| {
            if !finger(event) {
                return;
            }
            let viewport = handle.viewport_bounds().size;
            let extent = handle.content_size();
            let d = event.delta.pixel_delta(line_height);
            let (flick, axis) = &mut *state.borrow_mut();
            let horizontal = match route {
                Route::Horizontal => true,
                Route::Both if d == Point::default() => *axis,
                Route::Both => d.x.abs() > d.y.abs(),
                _ => false,
            };
            if horizontal != *axis {
                flick.stop();
                *axis = horizontal;
            }
            let overflows = if horizontal { extent.width > viewport.width } else { extent.height > viewport.height };
            if !overflows {
                flick.stop();
                return;
            }
            let pixels = if horizontal {
                if d.x == px(0.) { d.y } else { d.x }
            } else if d.y.abs() >= d.x.abs() {
                if route == Route::Sidebar { d.y * 1.5 } else { d.y }
            } else {
                flick.stop();
                return;
            };
            if flick.input(event, pixels.as_f32(), cx) {
                cx.notify(owner);
            }
            // Nested viewports own the lift. The sidebar's existing handler
            // still needs the event to cancel reveal and apply its extra gain.
            if route != Route::Sidebar {
                cx.stop_propagation();
            }
        })
    }
}
