use crossterm::{
    event::{KeyCode, KeyEvent, KeyModifiers},
    style::Color,
};

use crate::{
    commands::{Bindings, Command, REGISTRY, Spec},
    frame::{Cell, Frame},
    layout::Rect,
    status_line::columns,
    text_edit, ui,
};

#[derive(Default)]
pub struct Menu {
    query: String,
    selected: usize,
    painted: Option<Command>,
}

impl Menu {
    fn filtered(&self, bindings: &Bindings) -> Vec<&'static Spec> {
        let query = self.query.to_ascii_lowercase();
        REGISTRY
            .iter()
            .filter(|spec| {
                let title = spec.title.to_ascii_lowercase();
                let keys = bindings.labels(spec.command).to_ascii_lowercase();
                query
                    .split_whitespace()
                    .all(|term| title.contains(term) || spec.id.contains(term) || keys.contains(term))
            })
            .collect()
    }

    pub fn paste(&mut self, text: &str) {
        let remaining = 120_usize.saturating_sub(self.query.chars().count());
        self.query.extend(text.chars().filter(|c| !c.is_control()).take(remaining));
        self.selected = 0;
        self.painted = None;
    }

    pub fn key(&mut self, key: KeyEvent, committed: Option<&str>, bindings: &Bindings) {
        if (key.modifiers - KeyModifiers::SHIFT) != KeyModifiers::NONE {
            return;
        }
        match key.code {
            KeyCode::Char(c) => self.paste(&text_edit::key_text(c, committed, &mut [0; 4])),
            KeyCode::Backspace => {
                text_edit::backspace(&mut self.query);
                self.selected = 0;
                self.painted = None;
            }
            KeyCode::Up | KeyCode::Down => {
                let last = self.filtered(bindings).len().saturating_sub(1);
                let next = if key.code == KeyCode::Up {
                    self.selected.saturating_sub(1)
                } else {
                    (self.selected + 1).min(last)
                };
                if self.selected != next {
                    self.selected = next;
                    self.painted = None;
                }
            }
            _ => {}
        }
    }

    pub fn chosen(&self) -> Option<Command> {
        self.painted
    }

    pub fn invalidate(&mut self) {
        self.painted = None;
    }

    pub fn draw(&mut self, f: &mut Frame, area: Rect, bindings: &Bindings, server_info: &str) {
        self.invalidate();
        f.cursor = None;
        let (w, h) = (area.w.min(64), area.h.min(14));
        if w < 10 || h < 4 {
            let bg = Color::DarkGrey;
            ui::fill(f, area, bg);
            f.put_clipped(area.x, area.y, w, "Local commands", &Cell { fg: Color::White, bg, ..Cell::default() });
            return;
        }

        let r = Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h };
        let bg = ui::picker_box(f, r, &format!("Local commands · {}", bindings.prefix_label()));
        let width = w - 2;
        let x = r.x + 1;
        let put = |f: &mut Frame, y, text: &str, fg| {
            f.put_clipped(x, y, width, text, &Cell { fg, bg, ..Cell::default() });
        };
        let filter = " Filter: ";
        let query_width = usize::from(width).saturating_sub(filter.len());
        let mut query = self.query.as_str();
        while columns(query) > query_width {
            query = &query[query.chars().next().unwrap().len_utf8()..];
        }
        put(f, r.y + 1, &format!("{filter}{query}"), Color::White);

        let footer = if h >= 8 {
            3
        } else if h >= 7 {
            2
        } else {
            h.saturating_sub(4)
        };
        if footer >= 1 {
            let controls =
                if width >= 34 { " ↑↓ select · Enter run · Esc close" } else { " ↑↓ · Enter · Esc" };
            put(f, r.y + h - 2, controls, Color::Grey);
        }
        if footer >= 2 {
            put(f, r.y + h - 3, " Rex init.lua binds pane keys", Color::Grey);
        }
        if footer >= 3 {
            put(f, r.y + h - 4, &format!(" {server_info}"), Color::Grey);
        }

        let rows = self.filtered(bindings);
        if rows.is_empty() {
            put(f, r.y + 2, " No matching commands", Color::Grey);
            return;
        }

        let visible = usize::from(h - 3 - footer);
        let start = (self.selected + 1).saturating_sub(visible);
        for (i, spec) in rows.iter().enumerate().skip(start).take(visible) {
            let y = r.y + 2 + (i - start) as u16;
            let active = self.selected == i;
            let style = if active {
                let bg = Color::Cyan;
                ui::fill(f, Rect { x, y, w: width, h: 1 }, bg);
                Cell { fg: Color::Black, bg, ..Cell::default() }
            } else {
                Cell { fg: Color::White, bg, ..Cell::default() }
            };
            let label = format!("{} {}", if active { ">" } else { " " }, spec.title);
            let keys = bindings.labels(spec.command);
            let key_room = usize::from(width).saturating_sub(label.len() + 2);
            let shown_keys = if keys.len() <= key_room {
                &keys
            } else {
                keys.split(", ").next().filter(|key| key.len() <= key_room).unwrap_or("")
            };
            f.put_clipped(x, y, width, &label, &style);
            if !shown_keys.is_empty() {
                let x = x + width - shown_keys.len() as u16 - 1;
                f.put_clipped(x, y, shown_keys.len() as u16, shown_keys, &style);
            }
            if active && label.len() <= usize::from(width) {
                self.painted = Some(spec.command);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Bindings;
    use crate::layout::Rect;

    fn painted(height: u16, server_info: &str) -> Vec<String> {
        let mut frame = Frame::new(80, height);
        Menu::default().draw(&mut frame, Rect { x: 0, y: 0, w: 80, h: height }, &Bindings::default(), server_info);
        (0..height).map(|y| (0..80).map(|x| frame.get(x, y).unwrap().text.as_str()).collect()).collect()
    }

    #[test]
    fn help_omits_the_server_version_line_at_seven_rows() {
        let rows = painted(7, "Rex Server 1.0.1 · API r31");
        assert!(rows.iter().all(|row| !row.contains("Rex Server 1.0.1")), "{rows:?}");
        assert!(rows.iter().any(|row| row.contains("Rex init.lua binds pane keys")), "{rows:?}");
    }

    #[test]
    fn help_shows_the_server_version_line_at_eight_rows() {
        let rows = painted(8, "Rex Server 1.0.1 · API r31");
        assert!(rows.iter().any(|row| row.contains("Rex Server 1.0.1 · API r31")), "{rows:?}");
    }
}
