use gpui_kit::{
    Context, DispatchPhase, IntoElement, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, Styled, canvas, px,
};

use super::{GeometryCapture, SurfaceKey, Workspace, tiled_drag};

pub enum Drag {
    Divider {
        divider: crate::split::Divider,
        gap: f32,
        minimum: f32,
        capture: GeometryCapture,
    },
    Select(Box<SelectionDrag>),
    Report {
        block: String,
        held: crate::stage::HeldReports,
        selection: Option<Box<SelectionDrag>>,
    },
    Float {
        start: [f64; 4],
        action: crate::float_resize::FloatDrag,
        capture: GeometryCapture,
        header: Option<crate::float_resize::HeaderDrag>,
    },
    Tiled(Box<tiled_drag::Capture>),
    /// A file browser row past the drag threshold. `Surface::file_drag` holds the rest.
    File,
    MinimizedFloat(crate::float_shelf::Press),
    /// A press held on a header button, which acts if it's let go over it.
    HeaderButton {
        /// The tiled block or floating layer whose bar holds the button.
        key: String,
        block: String,
        btn: crate::header::HeaderBtn,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReleaseSuppression {
    Held,
    UnknownButton,
    Released,
}

pub struct SelectionDrag {
    pub(crate) block: String,
    pub(crate) start: Point<Pixels>,
    pub(crate) at: Point<Pixels>,
    pub(crate) click: Option<crate::stage::SelectionClick>,
}

impl Drag {
    pub(crate) fn geometry_capture(&self) -> Option<&GeometryCapture> {
        match self {
            Self::Divider { capture, .. } | Self::Float { capture, .. } => Some(capture),
            _ => None,
        }
    }

    pub(crate) fn selection(&self) -> Option<&SelectionDrag> {
        match self {
            Self::Select(selection) => Some(selection),
            Self::Report { selection, .. } => selection.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn selection_mut(&mut self) -> Option<&mut SelectionDrag> {
        match self {
            Self::Select(selection) => Some(selection),
            Self::Report { selection, .. } => selection.as_deref_mut(),
            _ => None,
        }
    }
}

impl Workspace {
    pub(crate) fn escape_pane_drag(&mut self) -> bool {
        self.escape_tiled_drag() || self.escape_float_header_drag()
            // While the cancelled press is still held, another Escape is not terminal input.
            || (self.pane_drag_captures_pointer() && !self.tiled_drag_obscured())
    }

    pub(super) fn suppress_left_drag_release(&mut self, other_button_released: bool) {
        // Wayland can lose the pressed-button state when a different button is released.
        self.surface.left_drag_release =
            Some(if other_button_released { ReleaseSuppression::UnknownButton } else { ReleaseSuppression::Held });
    }

    pub(crate) fn pane_drag_captures_pointer(&self) -> bool {
        matches!(self.surface.drag, Some(Drag::Tiled(_) | Drag::File))
            || matches!(
                self.surface.left_drag_release,
                Some(ReleaseSuppression::Held | ReleaseSuppression::UnknownButton)
            )
    }

    pub(crate) fn move_cancelled_pane_drag(&mut self, pressed: Option<MouseButton>, cx: &mut Context<Self>) -> bool {
        let Some(pending) = &mut self.surface.left_drag_release else { return false };
        match (*pending, pressed) {
            (ReleaseSuppression::Held, None) => {
                // Resume hover after a lost release, but still reject a late release.
                *pending = ReleaseSuppression::Released;
                cx.notify();
            }
            (ReleaseSuppression::UnknownButton, Some(MouseButton::Left)) => *pending = ReleaseSuppression::Held,
            _ => {}
        }
        *pending != ReleaseSuppression::Released
    }

    pub(crate) fn leave_cancelled_pane_drag(&mut self) -> bool {
        if self.surface.left_drag_release == Some(ReleaseSuppression::UnknownButton) {
            self.surface.left_drag_release = Some(ReleaseSuppression::Released);
            return true;
        }
        false
    }

    pub(crate) fn release_cancelled_pane_drag(&mut self, button: MouseButton) -> bool {
        if button == MouseButton::Left {
            return self.surface.left_drag_release.take().is_some();
        }
        if let Some(pending) = &mut self.surface.left_drag_release
            && *pending != ReleaseSuppression::Released
        {
            *pending = ReleaseSuppression::UnknownButton;
            return true;
        }
        false
    }

    pub(super) fn retire_pane_gestures(&mut self, removed: impl Fn(&str) -> bool) {
        self.sidebar_swipe.retire(&removed);
        self.for_each_surface(|ws| ws.retire_surface_pane_gestures(&removed));
    }

    fn retire_surface_pane_gestures(&mut self, removed: &impl Fn(&str) -> bool) {
        self.surface.mouse_reports.forget(removed);
        self.retire_file_drag(removed);
        match &mut self.surface.drag {
            Some(Drag::Report { block, selection, .. }) => {
                if selection.as_ref().is_some_and(|s| removed(&s.block)) {
                    *selection = None;
                }
                if removed(block) {
                    self.surface.drag = selection.take().map(Drag::Select);
                }
            }
            Some(Drag::Select(selection)) if removed(&selection.block) => self.surface.drag = None,
            _ => {}
        }
    }
}

/// The stage can disappear before the release. Match it at the window until
/// a new left press supersedes it.
pub(crate) fn cancelled_release_input(key: SurfaceKey, cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let this = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            if !key.allows_stage_input() {
                return;
            }
            let pressed = this.clone();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = key.update(&pressed, cx, |ws, cx| {
                        ws.cancel_tiled_drag();
                        if ws.surface.left_drag_release.take().is_some() {
                            cx.notify();
                        }
                    });
                }
            });
            let released = this.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = key.update(&released, cx, |ws, cx| {
                        if ws.release_cancelled_pane_drag(ev.button) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .size(px(0.0))
}
