//! Host-key input and viewport lifetime around the shared copy mode.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rex_core::{
    copy_mode::{CopyMode, Outcome},
    pane::Pane,
};

use crate::input::KeyInfo;

pub struct CopySession {
    pub mode: CopyMode,
}

impl CopySession {
    pub fn new(block: &str, pane: &mut Pane) -> Option<Self> {
        Some(Self { mode: CopyMode::enter(block, pane)? })
    }

    pub fn same_screen(&self, pane: &Pane) -> bool {
        self.mode.same_screen(pane)
    }

    pub fn restore(self, pane: &mut Pane) {
        self.mode.restore(pane);
    }

    pub fn paste(&mut self, text: &str, pane: &Pane) {
        if self.mode.prompt.is_some() {
            let text: String = text.lines().next().unwrap_or_default().chars().filter(|c| !c.is_control()).collect();
            self.mode.paste(&text, pane);
        }
    }

    pub fn key(&mut self, k: KeyEvent, info: &KeyInfo, pane: &mut Pane) -> Outcome {
        // Copy mode is local, like the prefix commands: no key reaches
        // client.key (and hence init.lua), even when it has no motion.
        if k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META) {
            return Outcome::Stay;
        }
        let key = match k.code {
            KeyCode::Char(c) => c.to_string(),
            KeyCode::Esc => "escape".into(),
            KeyCode::Enter => "enter".into(),
            KeyCode::Backspace => "backspace".into(),
            KeyCode::Left => "left".into(),
            KeyCode::Right => "right".into(),
            KeyCode::Up => "up".into(),
            KeyCode::Down => "down".into(),
            KeyCode::Home => "home".into(),
            KeyCode::End => "end".into(),
            KeyCode::PageUp => "pageup".into(),
            KeyCode::PageDown => "pagedown".into(),
            _ => return Outcome::Stay,
        };
        self.mode.key_typed(&key, k.modifiers.contains(KeyModifiers::CONTROL), info.text.as_deref(), pane)
    }
}

pub fn is_gui_leader(k: &KeyEvent) -> bool {
    k.code == KeyCode::Char(' ') && k.modifiers == (KeyModifiers::CONTROL | KeyModifiers::SHIFT)
}

#[cfg(test)]
mod tests {
    use ghostty_vt::{
        Terminal,
        screen::Screen,
        terminal::{Options, Point, PointCoordinate},
    };

    use super::*;
    use crate::input::{Input, Parser};

    fn pane() -> Pane {
        let mut t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1000 }).unwrap();
        t.vt_write(b"line 0\r\nline 1\r\nline 2\r\nline 3\r\nline 4\r\nline 5\r\nline 6\r\nline 7");
        Pane::for_terminal(t).unwrap()
    }

    fn type_bytes(copy: &mut CopySession, p: &mut Pane, bytes: &[u8]) -> Outcome {
        let mut parser = Parser::default();
        let mut out = Vec::new();
        parser.push(bytes, crate::input::InputTarget::default(), &mut out);
        parser.flush(&mut out);
        let mut result = Outcome::Stay;
        for ev in out {
            if let Input::Key(k, info) = ev.input {
                result = copy.key(k, &info, p);
            }
        }
        result
    }

    #[test]
    fn selection_crosses_scrollback_boundary_and_restores_live_view() {
        let mut p = pane();
        let mut c = CopySession::new("b", &mut p).unwrap();
        assert_eq!(p.terminal().unwrap().scrollbar().unwrap().offset, 5);
        assert_eq!(type_bytes(&mut c, &mut p, b"0v?3\r"), Outcome::Stay);
        assert!(p.scrolled().is_some());
        assert_eq!(type_bytes(&mut c, &mut p, b"y"), Outcome::Copy("3\nline 4\nline 5\nline 6\nl".into()));
        c.restore(&mut p);
        assert!(p.scrolled().is_none());
        assert!(p.selection_text().is_none());
    }

    #[test]
    fn escape_and_yank_restore_an_already_scrolled_view() {
        for finish in [b"q".as_slice(), b"Vy"] {
            let mut p = pane();
            p.scroll(-2);
            let before = p.terminal().unwrap().scrollbar().unwrap().offset;
            let mut c = CopySession::new("b", &mut p).unwrap();
            assert!(c.mode.in_view(&p).is_some());
            type_bytes(&mut c, &mut p, b"g");
            assert_ne!(p.terminal().unwrap().scrollbar().unwrap().offset, before);
            assert_ne!(type_bytes(&mut c, &mut p, finish), Outcome::Stay);
            c.restore(&mut p);
            assert_eq!(p.terminal().unwrap().scrollbar().unwrap().offset, before);
        }
    }

    #[test]
    fn restoring_a_scrolled_view_keeps_the_same_row_after_history_eviction() {
        let t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1 }).unwrap();
        let mut p = Pane::for_terminal(t).unwrap();
        for i in 0..=9000 {
            p.feed_local(format!("line {i}\r\n").as_bytes());
        }
        let top_line = |p: &Pane| -> String {
            let t = p.terminal().unwrap();
            (0..9)
                .map(|x| t.grid_ref(Point::Viewport(PointCoordinate { x, y: 0 })).unwrap())
                .map(|at| char::from_u32(at.cell().unwrap().codepoint().unwrap()).unwrap())
                .collect()
        };
        p.scroll(-1000);
        let before = p.terminal().unwrap().scrollbar().unwrap().offset;
        let expected = top_line(&p);
        let mut c = CopySession::new("b", &mut p).unwrap();
        type_bytes(&mut c, &mut p, b"G");
        for i in 9001..11600 {
            p.feed_local(format!("line {i}\r\n").as_bytes());
        }
        c.restore(&mut p);
        let t = p.terminal().unwrap();
        assert!(t.scrollbar().unwrap().offset < before);
        assert_eq!(top_line(&p), expected);
    }

    #[test]
    fn search_paste_takes_only_the_first_line_without_terminal_controls() {
        let mut p = pane();
        let mut c = CopySession::new("b", &mut p).unwrap();
        c.paste("outside the prompt", &p);
        type_bytes(&mut c, &mut p, b"/");
        c.paste("a\x1b[31m\x07b\r\nnot searched", &p);
        assert_eq!(c.mode.label(), "/a[31mb");
    }

    #[test]
    fn alternate_screen_search_and_yank_cannot_reach_primary_history() {
        let mut p = pane();
        p.feed_local(b"\x1b[?1049h\x1b[Htwo words\r\nprogram");
        let mut c = CopySession::new("b", &mut p).unwrap();
        type_bytes(&mut c, &mut p, b"g/line\r");
        assert!(c.mode.label().contains("No match"));
        assert_eq!(type_bytes(&mut c, &mut p, b"/pro\rD"), Outcome::Copy("program".into()));
        c.restore(&mut p);
        assert_eq!(p.terminal().unwrap().active_screen().unwrap(), Screen::Alternate);
        assert!(p.scrolled().is_none());
    }

    #[test]
    fn switching_screens_invalidates_copy_mode() {
        let mut p = pane();
        let mut c = CopySession::new("b", &mut p).unwrap();
        type_bytes(&mut c, &mut p, b"gV");
        assert!(p.selection_text().is_some());
        p.feed_local(b"\x1b[?1049h");
        assert!(!c.same_screen(&p));
        c.restore(&mut p);
        assert!(p.scrolled().is_none());
        p.feed_local(b"\x1b[?1049l");
        assert!(p.selection_text().is_none());
    }

    #[test]
    fn percent_extends_a_selection_with_legacy_and_kitty_input() {
        for bytes in ["%", "\x1b[53:37;2u", "\x1b[53:37;2;37u"] {
            let mut p = pane();
            p.feed_local(b"\r\n{x{y}z} end\r");
            let mut c = CopySession::new("b", &mut p).unwrap();
            type_bytes(&mut c, &mut p, b"v");
            assert_eq!(type_bytes(&mut c, &mut p, bytes.as_bytes()), Outcome::Stay);
            assert_eq!(type_bytes(&mut c, &mut p, b"y"), Outcome::Copy("{x{y}z}".into()));
        }
    }

    #[test]
    fn shifted_symbols_take_the_same_actions_with_legacy_and_kitty_input() {
        for (plain, kitty) in [
            ("$", "\x1b[52:36;2;36u"),
            ("^", "\x1b[54:94;2;94u"),
            ("{", "\x1b[91:123;2;123u"),
            ("}", "\x1b[93:125;2;125u"),
            ("?", "\x1b[47:63;2;63u"),
            (";", "\x1b[59;;59u"),
            ("W", "\x1b[119:87;2;87u"),
            ("V", "\x1b[118:86;2;86u"),
            ("G", "\x1b[103:71;2;71u"),
        ] {
            let mut positions = Vec::new();
            for bytes in [plain.as_bytes(), kitty.as_bytes()] {
                let mut p = pane();
                let mut c = CopySession::new("b", &mut p).unwrap();
                type_bytes(&mut c, &mut p, b"0fi");
                type_bytes(&mut c, &mut p, bytes);
                positions.push((c.mode.col, c.mode.row, c.mode.label(), p.selection_text()));
            }
            assert_eq!(positions[0], positions[1], "{plain}");
        }
    }

    #[test]
    fn kitty_shifted_alternates_work_without_text_and_text_wins_for_layouts() {
        let mut p = pane();
        let mut c = CopySession::new("b", &mut p).unwrap();
        type_bytes(&mut c, &mut p, b"0\x1b[52:36;2u");
        assert_eq!(c.mode.col, 5);
        type_bytes(&mut c, &mut p, b"\x1b[47:63;2u");
        assert_eq!(c.mode.label(), "?");
        type_bytes(&mut c, &mut p, b"\x1b[113;;64u");
        assert_eq!(c.mode.label(), "?@");
    }

    #[test]
    fn alt_shortcuts_do_not_become_unmodified_motions_or_prompt_text() {
        let mut p = pane();
        let mut c = CopySession::new("b", &mut p).unwrap();
        let col = c.mode.col;
        type_bytes(&mut c, &mut p, b"\x1bh");
        assert_eq!(c.mode.col, col);
        type_bytes(&mut c, &mut p, b"/\x1bx");
        assert_eq!(c.mode.label(), "/");
    }
}
