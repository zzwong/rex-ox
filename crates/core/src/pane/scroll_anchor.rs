//! A viewport belongs to one client. A replacement snapshot only knows the server's live edge.

use std::hash::{DefaultHasher, Hasher};

use ghostty_vt::fmt::{Formatter, FormatterOptions};

use super::*;

/// A position, not screen contents. Only pass it to a new stream of the same terminal block.
#[derive(Clone, Copy, Debug)]
pub struct ScrollAnchor {
    top: u32,
    history: u32,
    cols: u16,
    fingerprint: u64,
}

impl Pane {
    pub fn scroll_anchor(&self) -> Option<ScrollAnchor> {
        let Some(t) = self.terminal() else { return self.pending_scroll };
        if t.is_viewport_active().ok()? {
            return None;
        }
        ScrollAnchor::at(t, t.scrollbar().ok()?.offset.try_into().ok()?)
    }

    pub fn reopen(nonce: u64, anchor: Option<ScrollAnchor>) -> Result<Self> {
        let mut pane = Self::new(nonce)?;
        pane.pending_scroll = anchor;
        Ok(pane)
    }

    pub(crate) fn restore_scroll(&mut self, anchor: Option<ScrollAnchor>) {
        let Some(t) = self.term.as_mut() else {
            self.pending_scroll = anchor;
            return;
        };
        if let Some(anchor) = anchor.filter(|a| a.matches(t)) {
            t.scroll_viewport(ScrollViewport::Row(anchor.top as usize));
            self.viewport_revision = self.viewport_revision.wrapping_add(1);
        } else {
            self.scroll_to_bottom();
        }
    }
}

impl ScrollAnchor {
    pub(crate) fn at(t: &Terminal, top: u32) -> Option<Self> {
        let history = u32::try_from(t.scrollback_rows().ok()?).ok()?;
        let cols = t.cols().ok()?;
        let fingerprint = fingerprint(t, top, history, cols)?;
        Some(Self { top, history, cols, fingerprint })
    }

    fn matches(self, t: &Terminal) -> bool {
        t.scrollback_rows().is_ok_and(|rows| rows >= self.history as usize)
            && fingerprint(t, self.top, self.history, self.cols) == Some(self.fingerprint)
    }
}

fn fingerprint(t: &Terminal, top: u32, history: u32, cols: u16) -> Option<u64> {
    if top >= history || t.active_screen().ok()? != Screen::Primary || t.cols().ok()? != cols {
        return None;
    }
    let at = |x, y| t.grid_ref(Point::Screen(PointCoordinate { x, y })).ok();
    let mut hash = DefaultHasher::new();
    let mut buffer = [0; 16384];
    // Repeated output can match at the old offset after eviction. Check the history origin too.
    let origin = (0, 4.min(history - 1));
    let nearby = (top.saturating_sub(2), top.saturating_add(2).min(history - 1));
    for (first, last) in [origin, nearby] {
        let range = Selection::new(at(0, first)?, at(cols.checked_sub(1)?, last)?, false);
        let options = FormatterOptions::new().with_selection(&range).with_unwrap(false).with_trim(true);
        let len = Formatter::new(t, options).ok()?.format_buf(&mut buffer).ok()?;
        let sample = &buffer[..len];
        if sample.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
        hash.write_usize(len);
        hash.write(sample);
    }
    Some(hash.finish())
}
