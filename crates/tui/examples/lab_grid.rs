//! The PTY lab's outer terminal. Stdin commands and stdout replies are private to tools/lab/tui.py.

use std::io::{self, BufRead, Write};

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use ghostty_vt::{
    Event, Terminal,
    render::{CellIterator, RenderState, RowIterator},
    screen::{CellWide, Screen},
    style::RgbColor,
    terminal::{ClipboardWritePolicy, DeviceAttributes, Mode, Options},
};
use serde_json::{Value, json};

struct Grid {
    term: Terminal,
    render: RenderState,
    rows: RowIterator,
    cells: CellIterator,
}

impl Grid {
    fn snapshot(&mut self, visible_only: bool) -> Result<Value> {
        let snap = self.render.update(&self.term)?;
        let colors = visible_only.then(|| snap.colors()).transpose()?;
        let mut rows = self.rows.update(&snap)?;
        let mut grid = Vec::new();
        while let Some(row) = rows.next() {
            let mut cells = self.cells.update(row)?;
            let mut line = Vec::new();
            while let Some(cell) = cells.next() {
                let mut text = String::new();
                let wide = cell.raw_cell()?.wide()?;
                if wide != CellWide::SpacerTail {
                    let contrasting = match &colors {
                        Some(colors) => {
                            // Swapping the colors for inverse video cannot change whether they match.
                            cell.fg_color()?.unwrap_or(colors.foreground)
                                != cell.bg_color()?.unwrap_or(colors.background)
                        }
                        None => true,
                    };
                    if contrasting && !cell.style()?.invisible {
                        cell.graphemes_utf8(&mut text)?;
                    }
                    if text.is_empty() {
                        text.push(' ');
                        if wide == CellWide::Wide {
                            text.push(' ');
                        }
                    }
                    if text.len() > 64 {
                        bail!("host cell is too large to report");
                    }
                }
                line.push(text);
            }
            grid.push(line);
        }
        let cursor = snap.cursor()?;
        let position = cursor.viewport.filter(|_| cursor.visible).map(|vp| [vp.x, vp.y]);
        let mut modes = Vec::new();
        for (name, mode) in [
            ("paste", Mode::BRACKETED_PASTE),
            ("focus", Mode::FOCUS_EVENT),
            ("mouse", Mode::NORMAL_MOUSE),
            ("mouse-button", Mode::BUTTON_MOUSE),
            ("mouse-motion", Mode::ANY_MOUSE),
            ("mouse-sgr", Mode::SGR_MOUSE),
            ("mouse-urxvt", Mode::URXVT_MOUSE),
            ("color", Mode::COLOR_SCHEME_REPORT),
            ("cursor", Mode::CURSOR_VISIBLE),
            ("sync", Mode::SYNC_OUTPUT),
        ] {
            if self.term.mode(mode)? {
                modes.push(name);
            }
        }
        Ok(json!({"cells": grid, "cursor": position, "cursor_style": format!("{:?}", cursor.visual_style),
            "cursor_blinking": cursor.blinking, "modes": modes, "alternate": self.term.active_screen()? == Screen::Alternate,
            "kitty": self.term.kitty_keyboard_flags()?.bits()}))
    }
}

fn dimensions(mut args: impl Iterator<Item = impl AsRef<str>>) -> Result<(u16, u16)> {
    let cols: u16 = args.next().context("missing columns")?.as_ref().parse()?;
    let rows: u16 = args.next().context("missing rows")?.as_ref().parse()?;
    if cols == 0 || rows == 0 || u32::from(cols) * u32::from(rows) > 40_000 || args.next().is_some() {
        bail!("invalid host grid size");
    }
    Ok((cols, rows))
}

fn reply(profile: &str, bytes: &[u8]) -> bool {
    match profile {
        "silent" => false,
        // Keep answerback limited to the synthetic startup and focus probes.
        _ if bytes.starts_with(b"\x1b[?") && bytes.ends_with(b"c") => true,
        _ if bytes.starts_with(b"\x1b[?") && bytes.ends_with(b"u") => profile == "kitty",
        "sync" => bytes == b"\x1b[?2026;2$y",
        "color" | "kitty" => [b"\x1b]4;".as_slice(), b"\x1b]10;", b"\x1b]11;", b"\x1b]12;"]
            .iter()
            .any(|prefix| bytes.starts_with(prefix)),
        _ => false,
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let profile = args.next().context("missing host profile")?;
    let (cols, rows) = dimensions(args)?;
    let mut term = Terminal::new(Options { cols, rows, max_scrollback: 0 })?;
    term.set_device_attributes(Some(DeviceAttributes::default()));
    term.set_default_fg_color(Some(RgbColor { r: 216, g: 222, b: 233 }))?;
    term.set_default_bg_color(Some(RgbColor { r: 32, g: 36, b: 44 }))?;
    term.set_default_cursor_color(Some(RgbColor { r: 167, g: 195, b: 225 }))?;
    term.set_clipboard_write_policy(ClipboardWritePolicy::Deny);
    term.set_apc_max_bytes(Some(64 * 1024))?;
    term.set_kitty_image_storage_limit(0)?;
    let mut grid = Grid { term, render: RenderState::new()?, rows: RowIterator::new()?, cells: CellIterator::new()? };
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let line = line?;
        let (cmd, arg) = line.split_once(' ').unwrap_or((&line, ""));
        let result = match cmd {
            "size" => {
                let (cols, rows) = dimensions(arg.split_whitespace())?;
                grid.term.resize(cols, rows, 0, 0)?;
                Value::Null
            }
            "feed" => {
                grid.term.vt_write(&STANDARD.decode(arg)?);
                let bytes: Vec<u8> = grid
                    .term
                    .events()
                    .filter_map(|e| match e {
                        Event::PtyWrite(bytes) if reply(&profile, &bytes) => Some(bytes),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                json!(STANDARD.encode(bytes))
            }
            "grid" => grid.snapshot(false)?,
            "visible-grid" => grid.snapshot(true)?,
            _ => bail!("unknown grid command"),
        };
        serde_json::to_writer(&mut out, &result)?;
        writeln!(out)?;
        out.flush()?;
    }
    Ok(())
}
