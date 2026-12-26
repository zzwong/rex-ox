use super::{presentation::reason_line, *};
use crate::scrollbar_style::MIN_LENGTH;

impl Palette {
    /// The listed row on `line`, or the nearest one on the card when that
    /// is a heading.
    fn row_near(&self, line: usize) -> usize {
        let end = self.first + self.visible();
        let row = |l: &Line| match l {
            Line::Row(n) => Some(*n),
            Line::Picker(i) => self.picker_row_index(*i),
            Line::Heading(_) | Line::DisabledHost(_) => None,
        };
        let line = line.clamp(self.first, end);
        self.lines[line..end]
            .iter()
            .find_map(row)
            .or_else(|| self.lines[self.first..line].iter().rev().find_map(row))
            .unwrap_or(self.shown.len())
    }

    pub(super) fn line_height(&self, line: &Line) -> f32 {
        match *line {
            Line::Heading(_) => SECTION_H,
            Line::Picker(i) => self.sessions.entries[i].height(),
            Line::DisabledHost(i) => row_height(&self.items[i], None),
            Line::Row(n) => {
                let item = &self.items[self.shown[n].0];
                row_height(item, self.availability.why(&item.action))
            }
        }
    }

    pub(super) fn list_layout(&self) -> ListLayout<impl Fn(usize) -> f32 + Copy + '_> {
        ListLayout {
            len: self.lines.len(),
            room: list_room(self.viewport, self.section().is_some())
                - if self.browse_hint.is_some() { SECTION_H } else { 0.0 },
            height: |i| self.line_height(&self.lines[i]),
        }
    }

    pub(super) fn visible(&self) -> usize {
        let layout = self.list_layout();
        if self.clip_top > 0. {
            layout.intersecting(self.first, self.clip_top, self.list_height)
        } else {
            layout.visible(self.first)
        }
    }

    pub(super) fn fit_view(&mut self, viewport: Size<Pixels>, availability: CommandAvailability) {
        if self.viewport != viewport {
            self.reset_touch_scroll();
        }
        self.viewport = viewport;
        self.availability = availability;
        // Measuring a page visits every result. Reuse it for all input up to the next draw.
        self.list_height = self.list_layout().viewport_height();
        let layout = self.list_layout();
        if self.clip_top > 0. && self.first < layout.max_first() && self.clip_top < (layout.height)(self.first) {
            return;
        }
        self.clip_top = 0.;
        let layout = self.list_layout();
        // Only keyboard navigation pulls a heading into view with its row.
        self.first = if self.selected < self.shown.len() {
            layout.keep_in_view(self.line_of(self.selected), self.first)
        } else {
            self.first.min(layout.max_first())
        };
    }

    fn move_page(&mut self, down: bool) {
        let selected = if self.selected < self.shown.len() { self.line_of(self.selected) } else { self.first };
        let (first, line) = self.list_layout().page(self.first, selected, down);
        self.first = first;
        self.selected = self.row_near(line);
    }

    pub(super) fn keep_selected_in_view(&mut self) {
        self.first = self.first_showing_selected(self.first);
    }

    /// The first line in view nearest `first` that shows the selected
    /// row, and the heading over it when it begins its group.
    fn first_showing_selected(&self, first: usize) -> usize {
        let layout = self.list_layout();
        let line = self.line_of(self.selected);
        let head = line
            .checked_sub(1)
            .filter(|&i| i < first && matches!(self.lines.get(i), Some(Line::Heading(_))) && layout.visible(i) > 1);
        layout.keep_in_view(line, head.unwrap_or(first))
    }

    pub(super) fn reset_touch_scroll(&mut self) {
        self.clip_top = 0.;
        self.flick.stop();
    }

    pub(super) fn scroll_pixels(&mut self, by: f32, y: f32) -> bool {
        if by == 0. || !by.is_finite() {
            return false;
        }
        let layout = self.list_layout();
        let (first, clip) = layout.move_pixels(self.first, self.clip_top, by);
        if (first, clip) == (self.first, self.clip_top) {
            self.flick.stop();
            return false;
        }
        let count = if clip > 0. { layout.intersecting(first, clip, self.list_height) } else { layout.visible(first) };
        let mut bottom = -clip;
        let line = (first..first + count)
            .find(|&line| {
                bottom += (layout.height)(line);
                bottom > y
            })
            .unwrap_or_else(|| first + count.saturating_sub(1));
        self.first = first;
        self.clip_top = clip;
        self.scroll_rest = 0.;
        self.selected = self.row_near(line);
        self.keyboard_pointer = None;
        true
    }

    /// Keep fractional wheel deltas until there is enough to scroll.
    pub(super) fn wheel(&mut self, rows: f32, y: f32) -> bool {
        self.reset_touch_scroll();
        self.scroll_rest += rows;
        let whole = self.scroll_rest.trunc();
        if whole == 0.0 {
            return false;
        }
        self.scroll_rest -= whole;
        let layout = self.list_layout();
        let first = layout.scroll(self.first, whole as isize);
        if first == self.first {
            return false;
        }
        // Rows have different heights, so the row under the pointer comes
        // from the painted layout rather than from the line delta.
        let line = layout.line_at(first, y).unwrap_or_else(|| self.line_of(self.selected));
        self.first = first;
        self.selected = self.row_near(line);
        self.keyboard_pointer = None;
        true
    }

    /// Keys that move through the list. False for anything else, which is
    /// the field's.
    /// With `vim`, Ctrl+J and Ctrl+K move the highlight as well.
    pub(super) fn list_key(&mut self, k: &Keystroke, vim: bool) -> bool {
        self.reset_touch_scroll();
        let ctrl = k.modifiers.control;
        let vim = super::vim_motion(k, vim);
        match k.key.as_str() {
            "down" => self.move_selection(1),
            "up" => self.move_selection(-1),
            // Plain Home and End stay with the query field's caret.
            "home" if ctrl => {
                self.selected = 0;
                self.first = 0;
            }
            "end" if ctrl => {
                self.selected = self.shown.len().saturating_sub(1);
                self.first = self.list_layout().max_first();
            }
            "pageup" | "pagedown" => self.move_page(k.key == "pagedown"),
            "n" if ctrl => self.move_selection(1),
            "p" if ctrl => self.move_selection(-1),
            "j" if vim => self.move_selection(1),
            "k" if vim => self.move_selection(-1),
            "tab" => self.move_selection(if k.modifiers.shift { -1 } else { 1 }),
            _ => return false,
        }
        true
    }
}

/// A row's height: two lines where the row carries a second one.
pub(super) fn row_height(item: &Item, unavailable: Option<&str>) -> f32 {
    if item.sub.is_some() || reason_line(item, unavailable).is_some() { SUB_ROW_H } else { ROW_H }
}

/// The card's width in `viewport`: the design width, narrowed so a narrow
/// window still keeps its edge margins.
pub fn card_width(viewport: Size<Pixels>) -> f32 {
    (viewport.width.as_f32() - 2.0 * EDGE).clamp(0.0, WIDTH)
}

/// Width of the card's `border_1()`, paid on each edge.
const CARD_BORDER: f32 = 1.0;

fn list_room(viewport: Size<Pixels>, section: bool) -> f32 {
    let height = viewport.height.as_f32();
    let chrome = 2.0 * CARD_BORDER + CARD_PAD + FIELD_H + FIELD_GAP + LIST_PAD + FOOTER_H;
    height - card_top_for(height) - BOTTOM_GAP - chrome - if section { SECTION_H } else { 0.0 }
}

#[derive(Clone, Copy)]
pub(super) struct ListLayout<F> {
    len: usize,
    room: f32,
    height: F,
}

impl<F: Fn(usize) -> f32> ListLayout<F> {
    fn fit(&self, lines: impl Iterator<Item = usize>) -> usize {
        let mut room = self.room;
        let mut count = 0;
        for line in lines.take(VISIBLE) {
            // Keep the session picker's page size even with shorter headers.
            let height = (self.height)(line).max(ROW_H);
            // Show at least one line even if the window has no room for a full row.
            if count > 0 && height > room {
                break;
            }
            count += 1;
            room -= height;
        }
        count
    }

    pub(super) fn visible(&self, first: usize) -> usize {
        self.fit(first..self.len)
    }

    /// Reserve the tallest page so the wheel still hits when a shorter page
    /// leaves the pointer below its painted rows.
    pub(super) fn viewport_height(&self) -> f32 {
        // A row can stay on the page for at most VISIBLE iterations.
        // Keep its height until it leaves to avoid a second availability check.
        let mut heights = [0.0_f32; VISIBLE.next_power_of_two()];
        let mut first = 0;
        let (mut used, mut painted, mut tallest) = (0.0, 0.0, 0.0_f32);
        for last in 0..self.len {
            let height = (self.height)(last);
            used += height.max(ROW_H);
            painted += height;
            while first < last && (last - first >= VISIBLE || used > self.room) {
                let height = heights[first % heights.len()];
                used -= height.max(ROW_H);
                painted -= height;
                first += 1;
            }
            heights[last % heights.len()] = height;
            tallest = tallest.max(painted);
        }
        tallest
    }

    /// Fit from the bottom: the last page can hold a different number of rows.
    fn first_fitting_through(&self, last: usize) -> usize {
        last + 1 - self.fit((0..=last).rev())
    }

    pub(super) fn max_first(&self) -> usize {
        self.len.checked_sub(1).map_or(0, |last| self.first_fitting_through(last))
    }

    fn move_pixels(&self, first: usize, clip: f32, by: f32) -> (usize, f32) {
        let end = self.max_first();
        let mut line = first.min(end);
        let mut top = clip + by;
        while top < 0. && line > 0 {
            line -= 1;
            top += (self.height)(line);
        }
        while line < end && top >= (self.height)(line) {
            top -= (self.height)(line);
            line += 1;
        }
        (line, if line == end { 0. } else { top.max(0.) })
    }

    pub(super) fn intersecting(&self, first: usize, clip: f32, viewport: f32) -> usize {
        let mut bottom = -clip;
        (first..self.len)
            .take_while(|&line| {
                let visible = bottom < viewport;
                bottom += (self.height)(line);
                visible
            })
            .count()
    }

    fn scroll(&self, first: usize, by: isize) -> usize {
        first.saturating_add_signed(by).min(self.max_first())
    }

    fn page(&self, first: usize, selected: usize, down: bool) -> (usize, usize) {
        // Start with the next unseen line, or fit a page ending just above
        // this one. Stepping by the current count can overshoot a taller page.
        let unseen = first + self.visible(first);
        let next = if down {
            unseen.min(self.max_first())
        } else {
            first.checked_sub(1).map_or(0, |last| self.first_fitting_through(last))
        };
        let end = next + self.visible(next);
        let last = end.saturating_sub(1);
        // An overlapping boundary page can keep the old offset on an
        // already-visible row. Land at the edge instead.
        let shortened = if down { next < unseen } else { next == 0 && end > first };
        let line = if next == first || shortened {
            if down { last } else { next }
        } else {
            (next + selected.saturating_sub(first)).min(last)
        };
        (next, line)
    }

    fn line_at(&self, first: usize, mut y: f32) -> Option<usize> {
        if y < 0.0 {
            return None;
        }
        (first..first + self.visible(first)).find(|&line| {
            let height = (self.height)(line);
            let hit = y < height;
            y -= height;
            hit
        })
    }

    fn keep_in_view(&self, selected: usize, first: usize) -> usize {
        let first = first.min(self.max_first());
        if selected < first {
            selected
        } else if selected < self.len && selected >= first + self.visible(first) {
            self.first_fitting_through(selected)
        } else {
            first
        }
    }
}

/// The card's distance from the window's top: the design gap on a tall
/// window, tightened so a short one keeps a workable number of rows.
pub(super) fn card_top_for(height: f32) -> f32 {
    (height * 0.1 - 8.0).clamp(8.0, TOP)
}

/// The scrollbar thumb for a track `list_h` pixels tall: its offset from the
/// top and its height. `None` when every row already fits.
pub(super) fn thumb_geometry(
    total: usize,
    first: f32,
    visible: usize,
    max_first: usize,
    list_h: f32,
) -> Option<(f32, f32)> {
    if max_first == 0 || visible == 0 || list_h <= 0.0 {
        return None;
    }
    let size = (visible as f32 / total as f32).clamp(0.0, 1.0);
    let h = (list_h * size).max(MIN_LENGTH).min(list_h);
    let progress = (first / max_first as f32).clamp(0., 1.);
    // The thumb travels the track less its own length, so it rests against
    // the bottom at the last row.
    let top = ((list_h - h) * progress).max(0.0);
    Some((top, h))
}

#[cfg(test)]
mod tests;
