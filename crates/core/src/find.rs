//! Finding text in a pane, scrollback included, with libghostty's search.

use ghostty_vt::{
    Terminal,
    search::{Search, Status},
    selection::Selection,
    terminal::PointSpace,
};

/// A match in view: row, first and last column, and whether it's the one
/// selected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub row: u16,
    pub from: u16,
    pub to: u16,
    pub selected: bool,
}

/// The rows a match covers in view, as hits.
pub fn hits_of(t: &Terminal, m: &Selection<'_>, selected: bool, out: &mut Vec<Hit>) {
    let point = |g| t.point_from_grid_ref(g, PointSpace::Viewport).ok().flatten();
    let (Some(a), Some(b)) = (point(&m.start()), point(&m.end())) else { return };
    let (a, b) = if (a.y, a.x) <= (b.y, b.x) { (a, b) } else { (b, a) };
    let last = t.cols().unwrap_or(1).saturating_sub(1);
    for row in a.y..=b.y {
        let from = if row == a.y { a.x } else { 0 };
        let to = if row == b.y { b.x } else { last };
        out.push(Hit { row: row as u16, from, to, selected });
    }
}

/// Search steps taken per frame, so a long scrollback is searched over
/// several frames instead of freezing one.
const STEPS_PER_FRAME: usize = 64;

/// Works on the search for a bounded time. Returns whether it has caught up.
pub fn advance(s: &mut Search, t: &Terminal) -> bool {
    for _ in 0..STEPS_PER_FRAME {
        match s.status() {
            Ok(Status::Running) => {
                let _ = s.tick();
            }
            Ok(Status::FeedRequired) => {
                let _ = s.feed(t);
            }
            // Caught up as of the last feed; feeding again picks up output
            // that arrived since, and is cheap when nothing did.
            Ok(Status::Complete) => {
                let _ = s.feed(t);
                // Reflow can restart the search. Use this frame's remaining
                // steps before showing a partial result.
                if !matches!(s.status(), Ok(Status::Running | Status::FeedRequired)) {
                    return true;
                }
            }
            Err(_) => return true,
        }
    }
    false
}
