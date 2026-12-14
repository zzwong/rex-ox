use rex_core::{input::PasteReservation, paste::Warning};

use crate::app::{
    App, Cell, Color, Frame, InputTarget, KeyCode, KeyEvent, KeyEventKind, Overlay, Rect, script_questions, ui,
};

pub(in crate::app) struct ConfirmPaste {
    pub(in crate::app) id: u64,
    pub(super) focus: Option<u64>,
    pub(super) warning: Warning,
    pub(super) slot: PasteReservation,
    pub(super) text: String,
}

impl App {
    pub(in crate::app) fn confirm_paste(&mut self, confirm: ConfirmPaste, key: KeyEvent, target: InputTarget) {
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Char('p')
                if key.kind == KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && target == InputTarget::ConfirmPaste(confirm.id) =>
            {
                if let Some(paste) = self.pointer.pastes.get(&confirm.id)
                    && self.accepts(paste.connection)
                    && self.is_terminal(&paste.block)
                {
                    self.send_paste(confirm.focus, confirm.slot, confirm.text);
                }
            }
            _ => self.overlay = Some(Overlay::ConfirmPaste(confirm)),
        }
    }
}

impl ConfirmPaste {
    pub(in crate::app) fn draw(&self, f: &mut Frame, area: Rect) -> bool {
        let w = area.w.min(60);
        let width = w.saturating_sub(4);
        let mut rows = script_questions::wrapped(&self.warning.question(), width, 3);
        rows.push("p Paste · Esc Cancel".into());
        let h = area.h.min(rows.len() as u16 + 2);
        let rect = Rect { x: (area.w - w) / 2, y: (area.h - h) / 2, w, h };
        let bg = ui::picker_box(f, rect, "Bracketed paste is off");
        let style = Cell { fg: Color::White, bg, ..Cell::default() };
        f.cursor = None;
        for (row, line) in rows.iter().enumerate().take(usize::from(h.saturating_sub(2))) {
            f.put_clipped(rect.x + 2, rect.y + 1 + row as u16, width, line, &style);
        }
        width >= 20 && usize::from(h) == rows.len() + 2
    }
}
