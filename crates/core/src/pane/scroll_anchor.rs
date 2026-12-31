//! A viewport belongs to one client. A replacement snapshot only knows the server's live edge.

use std::{
    hash::{DefaultHasher, Hasher},
    io::{self, Write},
};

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
        if top >= history {
            return None;
        }
        let fingerprint = fingerprint(t, history, cols)?;
        Some(Self { top, history, cols, fingerprint })
    }

    pub(crate) fn track(self, t: &Terminal) -> Option<ghostty_vt::screen::TrackedGridRef> {
        if !self.matches(t) {
            return None;
        }
        t.track_grid_ref(Point::Screen(PointCoordinate { x: 0, y: self.top })).ok()
    }

    fn matches(self, t: &Terminal) -> bool {
        fingerprint(t, self.history, self.cols) == Some(self.fingerprint)
    }
}

// Bound both sparse history and dense graphemes on the foreground thread.
const MAX_HISTORY_CELLS: usize = 1 << 20;
const MAX_HISTORY_BYTES: usize = 1 << 20;

fn fingerprint(t: &Terminal, history: u32, cols: u16) -> Option<u64> {
    if t.active_screen().ok()? != Screen::Primary || t.cols().ok()? != cols {
        return None;
    }
    let rows = t.scrollback_rows().ok()?;
    if rows < history as usize || rows.checked_mul(usize::from(cols))? > MAX_HISTORY_CELLS {
        return None;
    }
    // A single distinct line anywhere in the old history can reveal a shift in repeated output.
    let at = |x, y| t.grid_ref(Point::Screen(PointCoordinate { x, y })).ok();
    let range = Selection::new(at(0, 0)?, at(cols.checked_sub(1)?, history.checked_sub(1)?)?, false);
    let options = FormatterOptions::new().with_selection(&range).with_unwrap(false);
    let mut digest = HistoryDigest::default();
    Formatter::new(t, options).ok()?.format_to(&mut digest).ok()?;
    digest.has_text.then(|| digest.hash.finish())
}

#[derive(Default)]
struct HistoryDigest {
    hash: DefaultHasher,
    bytes: usize,
    has_text: bool,
}

impl Write for HistoryDigest {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_HISTORY_BYTES - self.bytes {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.bytes += bytes.len();
        self.has_text = self.has_text || bytes.iter().any(|b| !b.is_ascii_whitespace());
        self.hash.write(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
