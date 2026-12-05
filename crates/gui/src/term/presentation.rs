//! The window's terminal mirrors as drawing, Find and copy mode see them.
//!
//! Presentation can move a mirror's view, selection, search, resize preview
//! and painted frame. It can't install, replace or retire a mirror, or touch
//! the follower behind it: those follow the terminal's stream.

use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    time::Instant,
};

use gpui_kit::Keystroke;
use rex_core::copy_mode::{Act, CopyMode, Outcome};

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
