use std::time::Instant;

use gpui_kit::{ClipboardItem, Context, Pixels, Point, SharedString};

use super::{Workspace, clipboard::write_explicit_clipboard};
use crate::{icons::IconName, motion::Style};

/// A one-shot light sweeping across a selection that was just copied.
pub struct Shine {
    pub block: String,
    pub rows: Vec<(u16, u16, u16)>,
    pub start: Instant,
}

/// The chip that rises from the pointer to answer a copy or an opened link.
pub struct Chip {
    pub at: Point<Pixels>,
    pub start: Instant,
    pub icon: crate::icons::IconName,
    pub text: SharedString,
}

impl Workspace {
    /// Copies the focused pane's selection, with the shine and the chip.
    pub fn copy_selection(&mut self, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let Some(block) = self.target_block() else { return };
        let Some(t) = self.terminals.get(&block) else { return };
        let Some(text) = t.pane.selection_text() else { return };
        self.copied(&block, text, at, cx);
    }

    pub(crate) fn copy_released_selection(
        &mut self,
        block: &str,
        text: String,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.settings.copy_on_select {
            // Keep middle-click's primary selection separate from explicit Copy.
            cx.write_to_primary(ClipboardItem::new_string(text));
        } else if self.settings.copy_animation && self.surface.key.allows_stage_input() {
            self.copied(block, text, Some(at), cx);
        } else {
            write_selection(text, cx);
        }
    }

    pub(super) fn copied(&mut self, block: &str, text: String, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let chars = text.chars().count();
        write_selection(text, cx);
        self.shine = self
            .terminals
            .get(block)
            .filter(|_| self.settings.copy_animation && self.motion != Style::Off)
            .map(|t| Shine { block: block.to_owned(), rows: shine_rows(&t.frame), start: Instant::now() });
        let at = at.or_else(|| self.surface.placement.bounds_of(block).map(|b| b.center()));
        if let Some(at) = at {
            let text = if chars == 1 { "Copied 1 character".into() } else { format!("Copied {chars} characters") };
            self.chip = Some(Chip { at, start: Instant::now(), icon: IconName::Check, text: text.into() });
        }
        cx.notify();
    }
}

fn write_selection(text: String, cx: &mut Context<Workspace>) {
    write_explicit_clipboard(text.clone(), cx);
    cx.write_to_primary(ClipboardItem::new_string(text));
}

/// Clamps each selected row's shine range to printed cells so `VISUAL LINE`
/// glints across the actual line text rather than trailing blank columns.
fn shine_rows(frame: &crate::term::Frame) -> Vec<(u16, u16, u16)> {
    let mut non_empty = Vec::new();
    let mut fallback = Vec::new();
    for (y, sel) in frame.selection.iter().enumerate() {
        let Some((a, b)) = *sel else { continue };
        let y_u16 = y as u16;
        fallback.push((y_u16, a, a));
        let Some(row) = frame.rows.get(y) else { continue };
        let mut last: Option<u16> = None;
        for sp in &row.sprites {
            if a <= sp.col && sp.col <= b {
                last = Some(last.map_or(sp.col, |m| m.max(sp.col)));
            }
        }
        for span in &row.spans {
            if span.cells == 0 {
                continue;
            }
            let span_end = span.col.saturating_add(span.cells.saturating_sub(1));
            if span_end < a || span.col > b {
                continue;
            }
            if span.wide {
                if !span.text.trim().is_empty() {
                    let end = span_end.min(b);
                    last = Some(last.map_or(end, |m| m.max(end)));
                }
                continue;
            }
            let from_i = usize::from(a.saturating_sub(span.col));
            let to_i = usize::from(b.min(span_end) - span.col);
            for i in from_i..=to_i {
                if !span.cell_text(i).trim().is_empty() {
                    let col = span.col + i as u16;
                    last = Some(last.map_or(col, |m| m.max(col)));
                }
            }
        }
        if let Some(end) = last {
            non_empty.push((y_u16, a, end.min(b)));
        }
    }
    if non_empty.is_empty() { fallback } else { non_empty }
}

#[cfg(test)]
mod tests;
