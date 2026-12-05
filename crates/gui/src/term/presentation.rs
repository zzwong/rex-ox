//! The window's terminal mirrors as drawing and input see them.
//!
//! Presentation can edit a mirror's view, selection, search, colors, resize
//! preview and painted frame. It can't install, replace or retire a mirror,
//! or touch the follower behind it: those follow the terminal's stream.

use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    time::{Duration, Instant},
};

use ghostty_vt::{key, mouse};
use gpui_kit::Keystroke;
use rex_core::{
    copy_mode::{Act, CopyMode, Outcome},
    pane::{MouseHit, PanePoint},
};

use super::{Term, ViewStamp};
use crate::{
    find::{Find, FindDirection, Hit},
    resize_preview::Wake,
};

/// The window's mirrors, by block.
#[derive(Default)]
pub struct Mirrors(HashMap<String, Term>);

impl Mirrors {
    pub fn get(&self, block: &str) -> Option<&Term> {
        self.0.get(block)
    }

    pub fn contains(&self, block: &str) -> bool {
        self.0.contains_key(block)
    }

    /// One mirror, lent for presentation only.
    pub fn present(&mut self, block: &str) -> Option<PresentedTerm<'_>> {
        self.0.get_mut(block).map(PresentedTerm)
    }

    /// Every mirror, lent for presentation only, in no particular order.
    pub fn present_each(&mut self) -> impl Iterator<Item = (&str, PresentedTerm<'_>)> {
        self.0.iter_mut().map(|(block, term)| (block.as_str(), PresentedTerm(term)))
    }

    #[cfg(test)]
    pub(crate) fn install_sized_fixture(&mut self, block: &str, pane: rex_core::pane::Pane, requested: (u16, u16)) {
        let mut term = Term::new(pane);
        term.requested = Some(requested);
        self.0.insert(block.to_owned(), term);
    }

    /// Lets a fixture change the local encoder before workspace recovery sees it.
    #[cfg(test)]
    pub(crate) fn feed_fixture_locally(&mut self, block: &str, bytes: &[u8]) {
        self.0.get_mut(block).expect("fixture mirror installed").pane.feed_local(bytes);
    }
}

impl<'a> IntoIterator for &'a Mirrors {
    type Item = (&'a String, &'a Term);
    type IntoIter = std::collections::hash_map::Iter<'a, String, Term>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

// The stream's lifecycle and the readers not yet on the operations above
// still reach the map itself.
impl Deref for Mirrors {
    type Target = HashMap<String, Term>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Mirrors {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// A mirror lent to presentation. It reads as a `Term`, but its only edits
/// are the operations below, so the borrower can't swap the `Pane` or feed
/// it output.
pub struct PresentedTerm<'a>(&'a mut Term);

impl Deref for PresentedTerm<'_> {
    type Target = Term;

    fn deref(&self) -> &Term {
        self.0
    }
}

pub(crate) enum CopyStep<'a> {
    Key(&'a Keystroke),
    Act(Act, Option<u64>),
    FindHandBack { needle: &'a str, back: bool, hit: Option<Hit> },
}

impl PresentedTerm<'_> {
    pub fn refresh(&mut self) {
        self.0.refresh();
    }

    pub fn clear_fraction(&mut self) {
        self.0.clear_fraction();
    }

    pub fn validated_fraction_stamp(&mut self) -> Option<ViewStamp> {
        self.0.validated_fraction_stamp()
    }

    /// Returns whether aligning the scroll would remove a visible fraction.
    pub fn align_scroll(&mut self) -> bool {
        let fractional = self.0.validate_fraction() != 0.0;
        self.0.clear_fraction();
        fractional
    }

    pub fn retry_precise_scroll(&mut self) {
        self.0.retry_precise_scroll();
    }

    pub fn smooth_scroll(&mut self, rows: f64) {
        self.0.smooth_scroll(rows);
    }

    pub fn scroll_rows(&mut self, rows: isize) {
        self.0.pane.scroll(rows);
    }

    pub fn scroll_page(&mut self, up: bool) {
        let page = self.0.requested.map_or(24, |(_, rows)| rows.max(2) as isize - 1);
        self.scroll_rows(if up { -page } else { page });
    }

    pub fn scroll_edge(&mut self, top: bool) {
        if top {
            self.0.pane.scroll_to_top();
        } else {
            self.0.pane.scroll_to_bottom();
        }
    }

    pub fn jump_prompt(&mut self, back: bool) -> bool {
        self.0.pane.jump_prompt(back)
    }

    pub fn clear_selection(&mut self) {
        self.0.pane.clear_selection();
    }

    pub fn select_all(&mut self) -> bool {
        self.0.pane.select_all()
    }

    pub fn select_press(&mut self, point: PanePoint, at: Duration) {
        self.0.pane.select_press(point, at);
    }

    pub fn select_drag(&mut self, point: PanePoint) {
        self.0.pane.select_drag(point);
    }

    pub fn select_autoscroll(&mut self, point: PanePoint) -> bool {
        self.0.pane.select_autoscroll(point)
    }

    /// Refresh before the copy feedback reads the frame's selection.
    pub fn select_release(&mut self, point: PanePoint) -> Option<String> {
        let text = self.0.pane.select_release(point)?;
        self.0.refresh();
        Some(text)
    }

    pub fn encode_mouse_hit(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        mods: key::Mods,
        any_pressed: bool,
        hit: MouseHit,
    ) -> Vec<u8> {
        self.0.pane.encode_mouse_hit(action, button, mods, any_pressed, hit)
    }

    pub fn set_display_theme(&mut self, theme: &serde_json::Value) {
        self.0.set_theme(theme);
    }

    /// Advances animated images; returns when the next frame is due.
    pub fn tick_images(&mut self, now_ms: u64) -> Option<u64> {
        self.0.pane.tick_images(now_ms)
    }

    /// Notes the grid the pane is drawn at, which can start or end a resize episode.
    pub fn observe_drawn_grid(&mut self, drawn: (u16, u16), now: Instant) {
        self.0.resize_preview.episode.observe(drawn, now);
    }

    /// Copies the mirror for the resize preview when it changed, if `encode`
    /// still allows a copy this frame.
    pub fn prepare_resize_preview(&mut self, now: Instant, encode: &mut bool) -> Wake {
        let key = self.0.preview_source_key();
        let Term { pane, resize_preview, .. } = &mut *self.0;
        resize_preview.prepare_source(pane, key, now, encode)
    }

    pub fn rebuild_resize_preview(&mut self, drawn: (u16, u16), cell_px: (u32, u32)) {
        self.0.resize_preview.rebuild(drawn, cell_px);
    }

    /// Drops the preview's picture but keeps its copy of the mirror.
    pub fn clear_resize_preview(&mut self) {
        self.0.resize_preview.clear();
    }

    /// Let the next paint use the live grid after interaction with a preview.
    pub fn cancel_resize_preview(&mut self) {
        self.0.resize_preview.episode.cancel();
    }

    /// Drops the preview and its copy, for a pane that isn't drawn.
    pub fn forget_resize_preview(&mut self) {
        self.0.resize_preview.forget();
    }

    /// Starts Find's search over for its needle. False without a terminal to search.
    pub(crate) fn restart_find(&mut self, find: &mut Find) -> bool {
        let Some(t) = self.0.pane.terminal() else { return false };
        find.restart(t);
        find.refresh(&mut self.0.pane);
        true
    }

    pub(crate) fn refresh_find(&mut self, find: &mut Find) {
        find.refresh(&mut self.0.pane);
    }

    pub(crate) fn step_find(&mut self, find: &mut Find, direction: FindDirection) {
        find.step(&mut self.0.pane, direction);
        find.refresh(&mut self.0.pane);
    }

    /// Continues copy mode's own search and keeps its cursor in view.
    pub fn refresh_copy_search(&mut self, copy: &mut CopyMode) {
        copy.refresh_interactive(&mut self.0.pane);
    }

    pub(crate) fn enter_copy_mode(&mut self, block: &str) -> Option<CopyMode> {
        CopyMode::enter(block, &mut self.0.pane).map(CopyMode::with_incremental_search)
    }

    pub(crate) fn copy_mode_step(&mut self, copy: &mut CopyMode, step: CopyStep<'_>) -> Outcome {
        let pane = &mut self.0.pane;
        match step {
            CopyStep::Key(k) => {
                copy.key_typed(&crate::copy_keys::key_name(k), k.modifiers.control, k.key_char.as_deref(), pane)
            }
            CopyStep::Act(act, count) => copy.act_with_count(act, count, pane),
            CopyStep::FindHandBack { needle, back, hit } => {
                copy.search_for(needle, back, pane);
                if let Some(hit) = hit {
                    copy.put(pane, hit.from, hit.row);
                }
                Outcome::Stay
            }
        }
    }

    /// Returns the view to where copy mode found it.
    pub fn leave_copy_mode(&mut self, copy: CopyMode) {
        self.0.clear_fraction();
        copy.restore(&mut self.0.pane);
    }
}
