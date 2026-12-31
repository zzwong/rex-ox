use std::{collections::HashMap, time::Instant};

use gpui_kit::{AnyWindowHandle, App, AppContext, Bounds, Context, FocusHandle, Pixels, Point, WeakEntity, Window};
use rex_core::view::SessionView;

use crate::{
    motion::{BoundsSpring, Feel, Spring},
    split::Placement,
};

use super::{
    Drag, EmptyPreedit, TypedBy, Workspace, drag_geometry, mouse_reports, pane_gestures,
    presenter_window::DropSizeHold, presenters::Token, shell_creation::MainTabCreation, terminal_keys, tiled_drag,
    window_resize,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum SurfaceKey {
    #[default]
    Main,
    Presenter(Token),
}

impl SurfaceKey {
    /// Main owns workspace chrome, PTY sizing and command dispatch.
    pub(crate) fn allows_stage_input(self) -> bool {
        self == Self::Main
    }

    pub(crate) fn update<R>(
        self,
        workspace: &WeakEntity<Workspace>,
        cx: &mut impl AppContext,
        f: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R,
    ) -> Option<R> {
        workspace.update(cx, |ws, cx| ws.with_surface(self, |ws| f(ws, cx))).ok().flatten()
    }
}

/// Stage state for one window. The workspace owns the session and its terminal streams.
pub struct Surface {
    pub(crate) key: SurfaceKey,

    // Layout and motion
    pub placement: Placement,
    pub pane_motion: HashMap<String, BoundsSpring>,
    pub dim: HashMap<String, Spring>,
    pub ring: crate::pane_decor::FocusRing,
    pub ghosts: Vec<crate::stage::Ghost>,
    pub tab_shift: Spring,
    pub tab_fade: Spring,
    pub window_fade: Spring,
    /// The main window's choice while a tab presenter exists.
    pub(super) selected_tab: Option<String>,
    pub(super) main_tab_creation: Option<MainTabCreation>,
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
    pub(super) window_resizes: window_resize::WindowResizes,
    pub(super) drop_size_hold: Option<DropSizeHold>,

    // Painted state
    /// A tab presenter can draw later than the window that admitted the view.
    pub(super) presenter_painted_focus: super::displayed::PaintedFocus,
    /// Panes where they were last drawn.
    pub painted: Vec<(String, Bounds<Pixels>)>,
    pub painted_grids: HashMap<String, crate::stage::GridView>,
    pub(crate) painted_header_buttons: Vec<crate::header::BtnHit>,
    pub(crate) painted_scroll_buttons: HashMap<String, Bounds<Pixels>>,
    pub(crate) progress: HashMap<String, Spring>,
    /// Keep tracking the cursor for blink resets even when effects are off.
    pub cursor_at: Option<(String, (u16, u16), Bounds<Pixels>)>,
    pub trail: Option<crate::stage::Trail>,
    pub cursor_blink_at: Instant,
    pub cursor_blink_gen: u64,
    /// The next flip, whether the last paint showed the cursor, and the pending wake.
    pub cursor_blink_timer: Option<(Instant, bool, gpui_kit::Task<()>)>,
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
    pub(crate) momentum: crate::stage::Momentum,
    pub scroll_geometry: Option<(Pixels, Pixels, f32)>,
    pub scroll_focus: Option<String>,
    pub autoscrolling: bool,
    pub(crate) pinch_zoom: crate::stage::PinchZoom,

    // Pointer and gestures
    pub drag: Option<Drag>,
    pub file_drag: Option<Box<crate::workspace::file_drag::FileDrag>>,
    /// Files held over the window from another app.
    pub(crate) desktop_drag: Option<crate::workspace::insert_file::DesktopDrag>,
    /// Where the pointer last was over the stage, so pressing ctrl can light
    /// the link under a pointer that hasn't moved.
    pub pointer: Option<Point<Pixels>>,
    /// The divider last hovered with no drag in progress, so a pointer that
    /// stays in one place doesn't redraw every frame.
    pub hovered_divider: Option<(String, String)>,
    /// The header button under the pointer, by the bar's key, and since when.
    pub hovered_btn: Option<(String, crate::header::HeaderBtn)>,
    pub btn_hover_at: Instant,
    pub(crate) title_hover: crate::header::TitleHover,
    pub header_button_hovers: HashMap<(String, crate::header::HeaderBtn), Spring>,
    /// How far each tiled pane's header bar has come in, 0 to 1.
    pub header_shown: HashMap<String, Spring>,
    /// The tiled pane whose top edge the pointer is near.
    pub header_hover: Option<String>,
    /// The tiled pane whose drag pill shows, and how far it has faded in.
    pub(crate) drag_pill: Option<(String, Spring)>,
    pub(crate) painted_drag_pills: HashMap<String, Bounds<Pixels>>,
    /// A bar brought up by Reveal Pane Header, and when.
    pub header_reveal: Option<(String, Instant)>,
    /// Where each drawn pane's exit or error note goes this frame, replaced
    /// whole each frame. Paint, presses and the hover header all use it.
    pub note_bounds: HashMap<String, Bounds<Pixels>>,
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
    pub(super) repeat_block: Option<String>,
    pub(super) presenter_pane_focus: Option<super::pane_focus::PresenterPaneFocus>,
    pub(super) initial_layer_pane: Option<String>,
    pub(super) pane_window_notice: Option<&'static str>,
    pub(super) question_card: Option<Box<crate::palette::Palette>>,
    pub(super) question_pause: Option<super::script_questions::QuestionPause>,
    /// The key-down whose input method commit is still pending.
    pub(super) typed_by: Option<TypedBy>,

    // Pane controls
    pub menu: Option<crate::contextmenu::ContextMenu>,
    /// The pane a command from a header button or a context menu acts on,
    /// over the focused one, while that command runs.
    pub(super) target: Option<String>,
    pub find: Option<crate::find::Find>,
    pub find_busy: bool,
    pub(crate) presenter_rename: Option<crate::rename::Rename>,
    /// The last thing searched for, offered again when find reopens.
    pub last_find: String,
    pub copy: Option<crate::copymode::CopyMode>,
}

impl Surface {
    pub(crate) fn has_question_card(&self) -> bool {
        self.question_card.is_some()
    }

    pub(super) fn selected_tab_in<'v>(&self, view: SessionView<'v>) -> Option<&'v str> {
        self.selected_tab.as_deref().and_then(|tab| view.window(tab)?.id()).or_else(|| view.active_window_id())
    }

    pub fn new(focus: FocusHandle, window: &Window) -> Self {
        Self {
            key: SurfaceKey::Main,
            images: HashMap::new(),
            images_due: None,
            resize_preview_due: None,
            focus,
            placement: Placement::default(),
            pane_motion: HashMap::new(),
            dim: HashMap::new(),
            ring: Default::default(),
            drag: None,
            file_drag: None,
            desktop_drag: None,
            left_drag_release: None,
            tiled_focus_gate: None,
            tiled_drop_presentation: tiled_drag::Presentation::default(),
            drag_previews: Default::default(),
            hover_focus: Default::default(),
            hovered_divider: None,
            hovered_btn: None,
            btn_hover_at: Instant::now(),
            title_hover: Default::default(),
            header_button_hovers: HashMap::new(),
            header_shown: HashMap::new(),
            header_hover: None,
            drag_pill: None,
            painted_drag_pills: HashMap::new(),
            painted_header_buttons: Vec::new(),
            painted_scroll_buttons: HashMap::new(),
            header_reveal: None,
            note_bounds: HashMap::new(),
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
            momentum: Default::default(),
            scroll_geometry: None,
            scroll_focus: None,
            selected_tab: None,
            main_tab_creation: None,
            stage_window: None,
            float_shelf: Default::default(),
            ghosts: Vec::new(),
            tab_shift: Spring::pixels(0.0, Feel::Quick),
            tab_fade: Spring::new(1.0, Feel::Quick),
            window_fade: Spring::new(0.0, Feel::Quick),
            presenter_painted_focus: super::displayed::PaintedFocus::Visible(None),
            painted: Vec::new(),
            painted_grids: HashMap::new(),
            progress: HashMap::new(),
            autoscrolling: false,
            header_press: None,
            window_active: window.is_window_active(),
            find: None,
            presenter_rename: None,
            cursor_at: None,
            trail: None,
            cursor_blink_at: Instant::now(),
            cursor_blink_gen: 0,
            cursor_blink_timer: None,
            stage_area: Bounds::default(),
            stage_frame: None,
            window_resizes: Default::default(),
            drop_size_hold: None,
            stage_zoom: None,
            copy: None,
            typed_by: None,
            held_terminal_keys: terminal_keys::HeldKeys::default(),
            repeat_block: None,
            presenter_pane_focus: None,
            initial_layer_pane: None,
            pane_window_notice: None,
            question_card: None,
            question_pause: None,
            mouse_reports: Default::default(),
            last_click: None,
            last_find: String::new(),
            find_busy: false,
            window_handle: window.window_handle(),
        }
    }
}

impl Workspace {
    /// Native handlers can run outside the frame that registered them.
    pub(crate) fn stage_input_in(&self, window: &Window) -> bool {
        self.surface.key.allows_stage_input() && self.surface.window_handle == window.window_handle()
    }

    pub(crate) fn stage_pointer_in(&self, window: &Window) -> bool {
        self.surface.window_handle == window.window_handle() && self.has_surface(self.surface.key)
    }

    pub(super) fn surface_for(&self, key: SurfaceKey) -> Option<&Surface> {
        if key == self.surface.key { Some(&self.surface) } else { self.parked_surfaces.get(&key) }
    }

    pub(crate) fn park_surface(&mut self, token: Token, focus: FocusHandle, window: &Window) -> Option<SurfaceKey> {
        self.presenters.scope(token)?;
        let key = SurfaceKey::Presenter(token);
        assert!(!self.has_surface(key));
        let mut surface = Surface::new(focus, window);
        surface.key = key;
        self.parked_surfaces.insert(key, surface);
        self.refresh_parked_frames();
        Some(key)
    }

    pub(crate) fn has_surface(&self, key: SurfaceKey) -> bool {
        match key {
            SurfaceKey::Main => self.surface.key == key,
            SurfaceKey::Presenter(token) => {
                // Admission revokes the assignment before the app can close its window.
                self.presenters.scope(token).is_some()
                    && (self.surface.key == key || self.parked_surfaces.contains_key(&key))
            }
        }
    }

    pub(super) fn main_surface(&self) -> &Surface {
        match self.surface.key {
            SurfaceKey::Main => &self.surface,
            entered => &self.parked_surfaces[&entered],
        }
    }

    /// Enter at the callback boundary; stage methods then see the entered state.
    /// GPUI delivers callbacks serially. A synchronous helper can reenter the
    /// same surface, but must not dispatch another window's callback.
    pub(crate) fn with_surface<R>(&mut self, key: SurfaceKey, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if !self.has_surface(key) {
            return None;
        }
        if self.surface.key == key {
            return Some(f(self));
        }
        let parked = self.parked_surfaces.get_mut(&key)?;
        assert_eq!(self.surface.key, SurfaceKey::Main);
        std::mem::swap(&mut self.surface, parked);
        let result = f(self);
        std::mem::swap(&mut self.surface, self.parked_surfaces.get_mut(&key).unwrap());
        Some(result)
    }

    /// Workspace events update the main surface and every parked surface.
    pub(crate) fn for_each_surface(&mut self, mut update: impl FnMut(&mut Self)) {
        assert_eq!(self.surface.key, SurfaceKey::Main);
        update(self);
        if !self.parked_surfaces.is_empty() {
            let keys: Vec<_> = self.parked_surfaces.keys().copied().collect();
            for key in keys {
                self.with_surface(key, &mut update);
            }
        }
    }

    pub(crate) fn with_surface_in<R>(
        &mut self,
        key: SurfaceKey,
        window: &mut Window,
        f: impl FnOnce(&mut Self, &mut Window) -> R,
    ) -> Option<R> {
        self.with_surface(key, |ws| (ws.surface.window_handle == window.window_handle()).then(|| f(ws, window)))
            .flatten()
    }

    pub(crate) fn remove_surface(&mut self, key: SurfaceKey, cx: &mut App) {
        assert_eq!(self.surface.key, SurfaceKey::Main, "retire surfaces between callbacks");
        if key == SurfaceKey::Main {
            return;
        }
        if let Some(tx) = &self.ordered_tx {
            tx.retain_drags(|update| update.gesture.surface != key);
        }
        self.with_surface(key, |ws| {
            ws.cancel_tiled_navigation();
            ws.cancel_surface_geometry_drags();
        });
        let Some(surface) = self.parked_surfaces.remove(&key) else { return };
        self.retire_question(key);
        let owner = surface.window_handle;
        // If the window already closed, its atlas is gone too. Never release
        // these images through the window that happened to retire the surface.
        cx.defer(move |cx| {
            let _ = owner.update(cx, |_, window, _| crate::images::release_window_textures(surface.images, window));
        });
    }
}
