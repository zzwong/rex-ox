//! Local presentation can update an existing mirror's viewport and render
//! iterators, without gaining access to its output or lifetime.

use std::time::Duration;

use crossterm::event::KeyEvent;
use ghostty_vt::{key::Mods, mouse};
use rex_core::{
    copy_mode::Outcome,
    pane::{Pane, PanePoint},
};

use crate::{
    copy_mode::CopySession,
    draw::{draw_copy_mode, draw_pane},
    frame::{CursorState, Frame},
    input::KeyInfo,
    layout::Rect,
};

pub(super) struct PaneSurface<'a> {
    pane: &'a mut Pane,
}

impl<'a> PaneSurface<'a> {
    pub(super) fn new(pane: &'a mut Pane) -> Self {
        Self { pane }
    }

    pub(super) fn pane(&self) -> &Pane {
        self.pane
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, rect: Rect, forward_links: bool) -> Option<CursorState> {
        draw_pane(self.pane, frame, rect, forward_links)
    }

    pub(super) fn draw_copy(&mut self, copy: &mut CopySession, frame: &mut Frame, rect: Rect) {
        if copy.mode.anchor.is_some() {
            copy.mode.sync(self.pane);
        }
        copy.mode.refresh(self.pane);
        draw_copy_mode(self.pane, &copy.mode, frame, rect);
    }

    pub(super) fn enter_copy(&mut self, block: &str) -> Option<CopySession> {
        CopySession::new(block, self.pane)
    }

    pub(super) fn leave_copy(&mut self, copy: CopySession) {
        copy.restore(self.pane);
    }

    pub(super) fn copy_key(&mut self, copy: &mut CopySession, key: KeyEvent, info: &KeyInfo) -> Outcome {
        copy.key(key, info, self.pane)
    }

    pub(super) fn scroll(&mut self, rows: isize) {
        self.pane.scroll(rows);
    }

    pub(super) fn scroll_to_bottom(&mut self) {
        self.pane.scroll_to_bottom();
    }

    pub(super) fn clear_selection(&mut self) {
        self.pane.clear_selection();
    }

    pub(super) fn select_press(&mut self, point: PanePoint, at: Duration) {
        self.pane.select_press(point, at);
    }

    pub(super) fn select_drag(&mut self, point: PanePoint) {
        self.pane.select_drag(point);
    }

    pub(super) fn select_release(&mut self, point: PanePoint) -> Option<String> {
        self.pane.select_release(point)
    }

    pub(super) fn select_autoscroll(&mut self, point: PanePoint) -> bool {
        self.pane.select_autoscroll(point)
    }

    pub(super) fn encode_mouse(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        mods: Mods,
        pressed: bool,
        cell: (u16, u16),
    ) -> Vec<u8> {
        self.pane.encode_mouse(action, button, mods, pressed, cell)
    }
}
