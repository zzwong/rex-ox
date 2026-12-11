//! Smooth Terminal Resizing: a pane drawn at the size it is shown at before
//! the server's resize reaches its mirror.
//!
//! The preview is a copy of the mirror made with Ghostty's snapshot and
//! resized locally (`Pane::resize_source`), so it reflows the way the
//! mirror will once the stream's resize record arrives. It is paint-only:
//! nothing here resizes, feeds or scrolls the mirror, and dropping it
//! changes nothing the pane remembers.

use std::time::{Duration, Instant};

use ghostty_vt::{Terminal, kitty::graphics::PlacementIterator, screen::Screen};
use rex_core::pane::{Pane, ResizeSource};

use crate::term::Term;

/// How long after the drawn grid last changed a preview may show. It covers
/// the request's settle time, the request and the stream's echo from a
/// local or nearby host, and bounds how long a client that doesn't own the
/// pane's size shows text the server won't confirm.
pub const HOLD: Duration = Duration::from_millis(500);

/// The shortest time between two copies of one mirror, so a pane printing
/// continuously isn't encoded on every chunk.
pub const REBUILD_EVERY: Duration = Duration::from_millis(50);

/// A rebuild costs about 0.5 ms, so three keep a frame that resizes many
/// panes inside its 4 ms budget; the rest catch up on later frames.
pub const REBUILDS_PER_FRAME: usize = 3;

/// The most a copy may take. Ghostty writes the screen before history,
/// newest first, so the cap keeps what a preview needs and bounds both the
/// encode time and the memory each pane holds.
pub const SOURCE_CAP: usize = 1 << 20;

/// When a pane's drawn grid last changed, which decides whether a preview
/// may show.
#[derive(Debug, Default)]
pub struct Episode {
    grid: Option<(u16, u16)>,
    until: Option<Instant>,
}

impl Episode {
    /// Notes the grid the pane is drawn at this frame. The first grid seen
    /// starts nothing: a pane that has always been drawn at a size the
    /// server didn't give it is not being resized.
    pub fn observe(&mut self, drawn: (u16, u16), now: Instant) {
        if self.grid.replace(drawn).is_some_and(|was| was != drawn) {
            self.until = Some(now + HOLD);
        }
    }

    /// Ends the episode until the drawn grid changes again.
    pub fn cancel(&mut self) {
        self.until = None;
    }

    pub fn showing(&self, now: Instant, drawn: (u16, u16), mirror: (u16, u16)) -> bool {
        self.until.is_some_and(|until| until > now) && drawn != mirror
    }

    /// When a preview showing now must give way, if one can show.
    pub fn deadline(&self, now: Instant) -> Option<Instant> {
        self.until.filter(|&until| until > now)
    }
}

/// Whether the pane is in a state the preview can draw. Programs that
/// track the mouse or use the alternate screen redraw themselves on a
/// resize, history and selections are positions in the mirror's own
/// layout, and placed images follow the server's cell grid.
pub fn eligible(t: &Term) -> bool {
    let Some(term) = t.pane.terminal() else { return false };
    term.active_screen().ok() == Some(Screen::Primary)
        && term.is_mouse_tracking().ok() == Some(false)
        && t.pane.scrolled().is_none()
        && t.fraction_bits() == 0
        && term.selection().is_ok_and(|s| s.is_none())
        && !places_images(term)
}

/// Whether the terminal's image storage holds a placement. The storage's
/// generation only grows, so it can't tell a pane whose images were all
/// deleted from one still showing them; walking the placements can, and
/// only runs for a terminal that has had images at all.
fn places_images(term: &Terminal) -> bool {
    let Ok(g) = term.kitty_graphics() else { return true };
    if g.generation().ok() == Some(0) {
        return false;
    }
    let Ok(mut placements) = PlacementIterator::new() else { return true };
    placements.update(&g).map_or(true, |mut it| it.next().is_some())
}

/// What a copy was made from. A copy is current while all four hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceKey {
    pub output: u64,
    pub resize: u64,
    pub viewport: u64,
    pub theme: u64,
}

struct Source {
    key: SourceKey,
    copy: ResizeSource,
}

struct Shown {
    grid: (u16, u16),
    cell_px: (u32, u32),
    key: SourceKey,
    term: Box<Term>,
}

/// When a preview needs another frame without input.
#[derive(Debug, Default, PartialEq)]
pub struct Wake {
    pub wake: Option<Instant>,
    /// More work is ready for the next frame.
    pub again: bool,
}

/// One pane's preview: the copy of its mirror and the pane made from it at
/// the drawn size.
#[derive(Default)]
pub struct ResizePreview {
    pub episode: Episode,
    source: Option<Source>,
    shown: Option<Shown>,
    encoded_at: Option<Instant>,
    /// A copy of this mirror state failed; output changes the key, and the
    /// next copy is tried then.
    failed: Option<SourceKey>,
}

impl ResizePreview {
    /// Takes this frame's single copy when the source is out of date.
    pub fn prepare_source(&mut self, mirror: &Pane, key: SourceKey, now: Instant, encode: &mut bool) -> Wake {
        let mut out = Wake::default();
        if self.source.as_ref().is_none_or(|s| s.key != key) && self.failed != Some(key) {
            // The limit only holds while there is an older copy to draw.
            let wait = self.encoded_at.map(|at| at + REBUILD_EVERY).filter(|&due| due > now && self.source.is_some());
            match wait {
                Some(due) => out.wake = Some(due),
                None if *encode => {
                    *encode = false;
                    self.encoded_at = Some(now);
                    match mirror.resize_source(SOURCE_CAP) {
                        Ok(copy) => {
                            self.source = Some(Source { key, copy });
                            self.failed = None;
                        }
                        Err(_) => self.failed = Some(key),
                    }
                }
                None => out.again = true,
            }
        }
        out
    }

    /// Ranks pending rebuilds by the number of columns and rows that changed.
    /// A pane without a preview goes first so it can stop drawing the mirror.
    pub fn rebuild_distance(&self, grid: (u16, u16), cell_px: (u32, u32)) -> Option<u32> {
        let source = self.source.as_ref()?;
        match &self.shown {
            None => Some(u32::MAX),
            Some(s) if s.grid != grid || s.cell_px != cell_px || s.key != source.key => {
                Some(u32::from(s.grid.0.abs_diff(grid.0)) + u32::from(s.grid.1.abs_diff(grid.1)))
            }
            Some(_) => None,
        }
    }

    /// `bold_bright` is the mirror's, so the preview draws bold text as the mirror does.
    pub fn rebuild(&mut self, grid: (u16, u16), cell_px: (u32, u32), bold_bright: bool) {
        if let Some(source) = &self.source
            && let Ok(pane) = source.copy.pane_at(grid.0, grid.1, cell_px, 4 * usize::from(grid.1))
        {
            let mut term = Box::new(Term::new(pane));
            term.set_bold_bright(bold_bright);
            term.refresh();
            self.shown = Some(Shown { grid, cell_px, key: source.key, term });
        }
    }

    /// The pane to draw in place of the mirror, while a preview shows.
    pub fn term(&self) -> Option<&Term> {
        self.shown.as_ref().map(|s| &*s.term)
    }

    /// Drops the copy and the pane made from it.
    pub fn clear(&mut self) {
        self.source = None;
        self.shown = None;
    }

    /// Forgets the pane's drawn size as well, for a pane that is no longer
    /// drawn: when it comes back, the size it comes back at is not a resize.
    pub fn forget(&mut self) {
        self.clear();
        self.episode = Episode::default();
    }
}

#[cfg(test)]
mod tests {
    use ghostty_vt::{
        Terminal,
        terminal::{Options, Point, PointCoordinate},
    };

    use super::*;
    use crate::term::Frame;

    const NONCE: u64 = 7;

    fn resize_record(cols: u16, rows: u16) -> Vec<u8> {
        let m = serde_json::json!({"type": "resize", "cols": cols, "rows": rows, "cell_width_px": 10, "cell_height_px": 20});
        format!("\x1b_rex1;{NONCE};{m}\x1b\\").into_bytes()
    }

    /// A pane restored from a snapshot as the stream does, then given a
    /// wrapped paragraph with hard breaks, blank lines, styled gaps, box
    /// drawing, CJK and a combining mark, and enough history to pull down.
    fn streamed(cols: u16, rows: u16) -> Term {
        let mut t = Terminal::new(Options { cols, rows, max_scrollback: Options::default().max_scrollback }).unwrap();
        t.resize(cols, rows, 10, 20).unwrap();
        t.vt_write(b"restored\r\n");
        let mut p = Pane::new(NONCE).unwrap();
        p.feed(&ghostty_vt::snapshot::encode(&t).unwrap());
        let mut term = Term::new(p);
        for i in 0..400 {
            let line = format!("{i:04} {}\x1b[44m  \x1b[0m end\r\n", "word ".repeat(i % 23));
            term.pane.feed(line.as_bytes());
        }
        term.pane.feed(
            "A paragraph that is long enough to wrap at most widths, with 漢字テスト and e\u{301} in it.\r\n\r\n\
             ┌──────┐ \x1b[1;31mbold red\x1b[0m\x1b[42m   \x1b[0m gap\r\n└──────┘\r\n$ typed 漢"
                .as_bytes(),
        );
        term.after_output();
        term.refresh();
        term
    }

    fn key(t: &Term) -> SourceKey {
        t.preview_source_key()
    }

    fn prepare(
        preview: &mut ResizePreview,
        mirror: &Pane,
        key: SourceKey,
        grid: (u16, u16),
        cell_px: (u32, u32),
        now: Instant,
        encode: &mut bool,
    ) -> Wake {
        let wake = preview.prepare_source(mirror, key, now, encode);
        if preview.rebuild_distance(grid, cell_px).is_some() {
            preview.rebuild(grid, cell_px, false);
        }
        wake
    }

    fn assert_same_frame(a: &Frame, b: &Frame, case: &str) {
        assert_eq!((a.cols, a.rows.len()), (b.cols, b.rows.len()), "{case}");
        assert_eq!((a.fg, a.bg), (b.fg, b.bg), "{case}");
        for (y, (ra, rb)) in a.rows.iter().zip(&b.rows).enumerate() {
            assert_eq!(ra, rb, "{case}, row {y}");
        }
        assert_eq!(a.selection, b.selection, "{case}");
        assert_eq!(a.cursor, b.cursor, "{case}");
        assert_eq!(a.alternate_screen, b.alternate_screen, "{case}");
    }

    #[test]
    fn an_episode_starts_on_a_change_and_holds_from_the_last_one() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut e = Episode::default();
        e.observe((80, 24), t0);
        assert!(!e.showing(t0, (80, 24), (60, 24)), "the first grid seen starts nothing");
        assert_eq!(e.deadline(t0), None);

        e.observe((79, 24), ms(10));
        assert!(e.showing(ms(10), (79, 24), (80, 24)));
        e.observe((78, 24), ms(300));
        assert!(e.showing(ms(700), (78, 24), (80, 24)), "HOLD runs from the last change");
        assert_eq!(e.deadline(ms(700)), Some(ms(800)));
        // The same grid again, as on a frame that only data or a reply
        // caused, doesn't extend it.
        e.observe((78, 24), ms(790));
        assert!(!e.showing(ms(800), (78, 24), (80, 24)));
        assert_eq!(e.deadline(ms(800)), None);

        e.observe((77, 24), ms(900));
        assert!(!e.showing(ms(900), (77, 24), (77, 24)), "equal grids never show");
        assert!(e.showing(ms(900), (77, 24), (78, 24)));
        e.cancel();
        assert!(!e.showing(ms(901), (77, 24), (78, 24)));
        e.observe((77, 24), ms(902));
        assert!(!e.showing(ms(903), (77, 24), (78, 24)), "a cancel holds until the grid changes");
        e.observe((76, 24), ms(904));
        assert!(e.showing(ms(905), (76, 24), (78, 24)));
    }

    #[test]
    fn eligible_excludes_states_the_preview_cannot_draw() {
        let fresh = || streamed(40, 8);
        assert!(eligible(&fresh()));
        assert!(!eligible(&Term::new(Pane::new(NONCE).unwrap())), "no snapshot yet");

        let mut t = fresh();
        t.pane.feed(b"\x1b[?1049h");
        assert!(!eligible(&t), "alternate screen");
        let mut t = fresh();
        t.pane.feed(b"\x1b[?1000h");
        assert!(!eligible(&t), "mouse tracking");
        let mut t = fresh();
        t.pane.scroll(-2);
        assert!(!eligible(&t), "history");
        let mut t = fresh();
        t.smooth_scroll(0.5);
        assert!(t.fraction_bits() != 0 || t.pane.scrolled().is_some());
        assert!(!eligible(&t), "a smooth-scroll fraction");
        let mut t = fresh();
        assert!(t.pane.select_all());
        assert!(!eligible(&t), "a selection");
        t.pane.clear_selection();
        assert!(eligible(&t));
        let mut t = fresh();
        t.pane.feed(b"\x1b_Ga=T,f=24,s=2,v=2,i=42,c=1,r=1,q=2;////////////////\x1b\\");
        assert!(!eligible(&t), "a kitty image");
        t.pane.feed(b"\x1b_Ga=d,q=2\x1b\\");
        assert!(eligible(&t), "the image was deleted");
        t.pane.feed(b"\x1b_Ga=T,f=24,s=2,v=2,i=43,U=1,c=2,r=2,q=2;////////////////\x1b\\");
        assert!(!eligible(&t), "a virtual placement");
        t.pane.feed(b"\x1b_Ga=d,d=I,i=43,q=2\x1b\\");
        assert!(eligible(&t), "the virtual placement was deleted");
    }

    #[test]
    fn a_preview_at_the_mirrors_own_grid_draws_the_mirrors_frame() {
        let mut t = streamed(40, 8);
        let (mut p, mut encode) = (ResizePreview::default(), true);
        prepare(&mut p, &t.pane, key(&t), (40, 8), (10, 20), Instant::now(), &mut encode);
        assert!(p.term().is_some() && !encode);
        t.refresh();
        assert_same_frame(&p.term().unwrap().frame, &t.frame, "40x8");
    }

    #[test]
    fn a_preview_at_another_grid_draws_what_the_mirror_draws_after_the_resize_record() {
        for (cols, rows) in [(31, 8), (55, 12), (40, 5), (23, 20)] {
            let mut t = streamed(40, 8);
            let (mut p, mut encode) = (ResizePreview::default(), true);
            prepare(&mut p, &t.pane, key(&t), (cols, rows), (10, 20), Instant::now(), &mut encode);
            assert!(p.term().is_some());
            t.pane.feed(&resize_record(cols, rows));
            t.after_output();
            t.refresh();
            assert_same_frame(&p.term().unwrap().frame, &t.frame, &format!("40x8 -> {cols}x{rows}"));
            let row_text = |t: &Term, y| {
                let term = t.pane.terminal().unwrap();
                let g = term.grid_ref(Point::Active(PointCoordinate { x: 0, y })).unwrap();
                g.row().unwrap().is_wrapped().unwrap()
            };
            for y in 0..u32::from(rows) {
                assert_eq!(row_text(p.term().unwrap(), y), row_text(&t, y), "wrap flag, row {y}");
            }
        }
    }

    #[test]
    fn the_copy_follows_its_key_at_most_every_fifty_milliseconds() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut t = streamed(40, 8);
        let mut p = ResizePreview::default();
        let mut encode = true;
        prepare(&mut p, &t.pane, key(&t), (30, 8), (10, 20), t0, &mut encode);
        assert!(p.term().is_some());
        let first = p.term().unwrap().frame.rows.clone();

        // A steady frame does no work.
        let mut encode = true;
        let steady = prepare(&mut p, &t.pane, key(&t), (30, 8), (10, 20), ms(5), &mut encode);
        assert_eq!(steady, Wake { wake: None, again: false });
        assert!(encode, "no copy was taken");

        // Output inside the 50 ms keeps the previous preview and asks to be
        // painted at the 50 ms mark.
        t.pane.feed(b"\r\nnew output");
        t.after_output();
        let mut encode = true;
        let held = prepare(&mut p, &t.pane, key(&t), (30, 8), (10, 20), ms(20), &mut encode);
        assert_eq!(held, Wake { wake: Some(ms(50)), again: false });
        assert!(encode);
        assert_eq!(p.term().unwrap().frame.rows, first);

        // Another pane took this frame's copy.
        let mut encode = false;
        let deferred = prepare(&mut p, &t.pane, key(&t), (30, 8), (10, 20), ms(50), &mut encode);
        assert_eq!(deferred, Wake { wake: None, again: true });

        let mut encode = true;
        prepare(&mut p, &t.pane, key(&t), (30, 8), (10, 20), ms(50), &mut encode);
        assert!(p.term().is_some());
        assert!(!encode, "the copy was taken");
        assert_ne!(p.term().unwrap().frame.rows, first);

        // Each part of the key makes the copy out of date.
        let base = key(&t);
        t.pane.scroll(-1);
        assert_ne!(key(&t), base);
        t.pane.scroll_to_bottom();
        let base = key(&t);
        t.set_theme(&serde_json::json!({"background": "#102030"}));
        assert_ne!(key(&t), base);
        let base = key(&t);
        t.pane.feed(&resize_record(40, 8));
        assert_ne!(key(&t), base);
    }

    #[test]
    fn a_failed_copy_keeps_the_previous_preview_and_waits_for_output() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut t = streamed(40, 8);
        let mut p = ResizePreview::default();
        prepare(&mut p, &t.pane, key(&t), (30, 8), (10, 20), t0, &mut true);
        assert!(p.term().is_some());

        // Output that stops inside an escape sequence can't be copied.
        t.pane.feed(b"\x1b[3");
        t.after_output();
        let mut encode = true;
        prepare(&mut p, &t.pane, key(&t), (29, 8), (10, 20), ms(60), &mut encode);
        assert!(p.term().is_some());
        assert!(!encode);
        assert_eq!(p.term().unwrap().frame.cols, 29, "the previous copy is reflowed instead");
        let mut encode = true;
        prepare(&mut p, &t.pane, key(&t), (29, 8), (10, 20), ms(200), &mut encode);
        assert!(encode, "the same state isn't copied again");

        // A cleared preview has nothing older to draw, so it copies again
        // at once, inside the 50 ms.
        t.pane.feed(b"1m");
        t.after_output();
        prepare(&mut p, &t.pane, key(&t), (29, 8), (10, 20), ms(210), &mut true);
        assert!(p.term().is_some());
        p.clear();
        t.pane.feed(b"x");
        t.after_output();
        let mut encode = true;
        prepare(&mut p, &t.pane, key(&t), (29, 8), (10, 20), ms(220), &mut encode);
        assert!(p.term().is_some());
        assert!(!encode);
        t.pane.feed(b"\x1b[3");
        t.after_output();

        // Without an earlier copy there is nothing to show.
        let mut fresh = ResizePreview::default();
        prepare(&mut fresh, &t.pane, key(&t), (30, 8), (10, 20), ms(200), &mut true);
        assert!(fresh.term().is_none());
        t.pane.feed(b"1mX");
        t.after_output();
        prepare(&mut fresh, &t.pane, key(&t), (30, 8), (10, 20), ms(300), &mut true);
        assert!(fresh.term().is_some());
        fresh.clear();
        assert!(fresh.term().is_none());
    }
}
