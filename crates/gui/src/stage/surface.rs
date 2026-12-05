use std::{collections::HashMap, time::Instant};

use gpui_kit::{AnyWindowHandle, Bounds, FocusHandle, Pixels, Point, Window};

use crate::{
    motion::{BoundsSpring, Feel, Spring},
    split::Placement,
};

use super::{
    Drag, EmptyPreedit, TypedBy, drag_geometry, mouse_reports, pane_gestures, terminal_keys, tiled_drag, window_resize,
};

/// Stage state for one window. The workspace owns the session and its terminal streams.
pub struct Surface {
    // Layout and motion
    pub placement: Placement,
    pub pane_motion: HashMap<String, BoundsSpring>,
    pub dim: HashMap<String, Spring>,
    pub ring: crate::pane_decor::FocusRing,
    pub ghosts: Vec<crate::stage::Ghost>,
    pub tab_shift: Spring,
    pub tab_fade: Spring,
    /// The tab the stage last drew, to tell a tab switch from a pane change.
    pub stage_window: Option<String>,
    /// The pane the shown tab has zoomed, as last laid out, so a zoom or a
    /// restore takes its own span.
    pub stage_zoom: Option<String>,
    /// Where panes are laid out, inside the stage's margin.
    pub stage_area: Bounds<Pixels>,
    pub(super) stage_frame: Option<drag_geometry::StageFrame>,
    pub(crate) float_shelf: crate::float_shelf::FloatShelf,
    pub(crate) tiled_drop_presentation: tiled_drag::Presentation,
    pub(super) drag_previews: drag_geometry::Previews,
    pub(super) window_resize_sample: Option<window_resize::WindowSample>,

    // Painted state
    /// Panes where they were last drawn.
    pub painted: Vec<(String, Bounds<Pixels>)>,
    pub painted_grids: HashMap<String, crate::stage::GridView>,
    /// Where the focused pane's cursor was last drawn, and the smear from
    /// its previous place while it fades.
    pub cursor_at: Option<(String, (u16, u16), Bounds<Pixels>)>,
    pub trail: Option<crate::stage::Trail>,
    pub cursor_blink_at: Instant,
    pub cursor_blink_gen: u64,
    pub cursor_blink_armed: Option<u64>,
    /// The textures of each drawn pane's kitty graphics images. They live in
    /// the window's atlas, so they are released through the window when a
    /// pane stops showing them.
    pub images: HashMap<String, crate::images::Textures>,
    /// When the redraw that advances image animations is due, while one is
    /// waiting.
    pub images_due: Option<Instant>,
    /// When a resize preview next needs a paint without input.
    pub resize_preview_due: Option<Instant>,
    pub metrics: Option<crate::stage::Metrics>,
    /// Wheel movement not yet a whole row, per pane.
    pub scroll_rows: HashMap<String, crate::stage::ScrollRows>,
    pub scroll_geometry: Option<(Pixels, Pixels, f32)>,
    pub scroll_focus: Option<String>,
    pub autoscrolling: bool,
    pub(crate) pinch_zoom: crate::stage::PinchZoom,

    // Pointer and gestures
    pub drag: Option<Drag>,
    /// Where the pointer last was over the stage, so pressing ctrl can light
    /// the link under a pointer that hasn't moved.
    pub pointer: Option<Point<Pixels>>,
    /// The divider last hovered with no drag in progress, so a pointer that
    /// stays in one place doesn't redraw every frame.
    pub hovered_divider: Option<(String, String)>,
    /// The header button under the pointer, by the bar's key, and since when.
    pub hovered_btn: Option<(String, crate::header::HeaderBtn)>,
    pub btn_hover_at: Instant,
    /// How far each tiled pane's header bar has come in, 0 to 1.
    pub header_shown: HashMap<String, Spring>,
    /// The tiled pane whose top edge the pointer is near.
    pub header_hover: Option<String>,
    /// A bar brought up by Reveal Pane Header, and when.
    pub header_reveal: Option<(String, Instant)>,
    /// A press on a pane header's empty space, which a drag turns into a
    /// window move in the sidebar layouts.
    pub header_press: Option<Point<Pixels>>,
    pub hover_focus: crate::hover_focus::HoverFocus,
    /// The link under the pointer while ctrl is held.
    pub hovered_link: Option<crate::links::Hover>,
    pub link_pointer: Option<Point<Pixels>>,
    pub link_ctrl: bool,
    pub(crate) link_hover_key: Option<crate::stage::LinkHoverCell>,
    /// A link just opened, for the flash on its text.
    pub opened_link: Option<crate::links::Hover>,
    /// The sidebar row last clicked, and when.
    pub last_click: Option<(String, Instant)>,
    pub(super) mouse_reports: mouse_reports::MouseReports,
    pub(super) left_drag_release: Option<pane_gestures::ReleaseSuppression>,
    pub(super) tiled_focus_gate: Option<tiled_drag::hover::Gate>,

    // Keyboard
    pub focus: FocusHandle,
    pub window_active: bool,
    pub window_handle: AnyWindowHandle,
    pub marked_text: Option<String>,
    pub(super) empty_preedit: EmptyPreedit,
    pub(super) held_terminal_keys: terminal_keys::HeldKeys,
    /// The key-down whose input method commit is still pending.
    pub(super) typed_by: Option<TypedBy>,

    // Pane controls
    pub menu: Option<crate::contextmenu::ContextMenu>,
    /// The pane a command from a header button or a context menu acts on,
    /// over the focused one, while that command runs.
    pub(super) target: Option<String>,
    pub find: Option<crate::find::Find>,
    pub find_busy: bool,
    /// The last thing searched for, offered again when find reopens.
    pub last_find: String,
    pub copy: Option<crate::copymode::CopyMode>,
}

impl Surface {
    pub fn new(focus: FocusHandle, window: &Window) -> Self {
        Self {
            images: HashMap::new(),
            images_due: None,
            resize_preview_due: None,
            focus,
            placement: Placement::default(),
            pane_motion: HashMap::new(),
            dim: HashMap::new(),
            ring: Default::default(),
            drag: None,
            left_drag_release: None,
            tiled_focus_gate: None,
            tiled_drop_presentation: tiled_drag::Presentation::default(),
            drag_previews: Default::default(),
            hover_focus: Default::default(),
            hovered_divider: None,
            hovered_btn: None,
            btn_hover_at: Instant::now(),
            header_shown: HashMap::new(),
            header_hover: None,
            header_reveal: None,
            menu: None,
            target: None,
            hovered_link: None,
            link_pointer: None,
            link_ctrl: false,
            link_hover_key: None,
            opened_link: None,
            pointer: None,
            marked_text: None,
            empty_preedit: EmptyPreedit::Idle,
            metrics: None,
            pinch_zoom: Default::default(),
            scroll_rows: HashMap::new(),
            scroll_geometry: None,
            scroll_focus: None,
            stage_window: None,
            float_shelf: Default::default(),
            ghosts: Vec::new(),
            tab_shift: Spring::pixels(0.0, Feel::Quick),
            tab_fade: Spring::new(1.0, Feel::Quick),
            painted: Vec::new(),
            painted_grids: HashMap::new(),
            autoscrolling: false,
            header_press: None,
            window_active: window.is_window_active(),
            find: None,
            cursor_at: None,
            trail: None,
            cursor_blink_at: Instant::now(),
            cursor_blink_gen: 0,
            cursor_blink_armed: None,
            stage_area: Bounds::default(),
            stage_frame: None,
            window_resize_sample: None,
            stage_zoom: None,
            copy: None,
            typed_by: None,
            held_terminal_keys: terminal_keys::HeldKeys::default(),
            mouse_reports: Default::default(),
            last_click: None,
            last_find: String::new(),
            find_busy: false,
            window_handle: window.window_handle(),
        }
    }
}
