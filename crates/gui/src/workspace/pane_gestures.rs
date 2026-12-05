use gpui_kit::{Pixels, Point};

use super::{GeometryCapture, Workspace, tiled_drag};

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
    },
    Tiled(Box<tiled_drag::Capture>),
    MinimizedFloat(crate::float_shelf::Press),
    /// A press held on a header button, which acts if it's let go over it.
    HeaderButton {
        /// The tiled block or floating layer whose bar holds the button.
        key: String,
        block: String,
        btn: crate::header::HeaderBtn,
    },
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
    pub(super) fn retire_pane_gestures(&mut self, removed: impl Fn(&str) -> bool) {
        self.sidebar_swipe.retire(&removed);
        self.surface.mouse_reports.forget(&removed);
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
