//! Lab observer only. A render snapshot cannot authorize a terminal text read.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use gpui_kit::Window;

use super::StageHits;
use crate::workspace::Workspace;

pub(crate) struct CursorSample {
    pub password: bool,
    pub visible: bool,
    pub alternate: bool,
}

fn journal() -> Option<&'static Mutex<File>> {
    static LOG: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
        // The lab precreates this file in its own runtime directory. Keep
        // the opt-in separate from the regular accessibility bridge.
        (std::env::var_os("REX_TERMINAL_A11Y_LAB")?.as_encoded_bytes() == b"1")
            .then(|| OpenOptions::new().append(true).open(runtime.join("terminal-a11y.samples")).ok())
            .flatten()
            .map(Mutex::new)
    })
    .as_ref()
}

pub(super) fn observe_stage(ws: &Workspace, hits: &StageHits, window: &mut Window) {
    let Some(mut log) = journal().and_then(|log| log.lock().ok()) else { return };
    let Some(ctl) = ws.installed_control() else { return };
    let Some(info) = ctl.connection_info() else { return };
    let focused = ws.stage_focused_block();
    let clock = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let tick = clock.tv_sec * 1_000_000_000 + clock.tv_nsec;
    for (block, _) in &hits.drawn {
        let Some(term) = ws.terminals.get(block) else { continue };
        let (generation, output) = term.a11y_generations();
        let cursor = term.a11y_cursor.as_ref();
        // No block IDs, text, input, or terminal objects reach the journal.
        let sample = format!(
            "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}\n",
            info.revision,
            window.window_handle().window_id().as_u64(),
            generation,
            output,
            ctl.connection(),
            tick,
            u8::from(window.is_a11y_active()),
            u8::from(window.is_window_active()),
            u8::from(ws.surface.focus.is_focused(window)),
            u8::from(focused == Some(block.as_str())),
            u8::from(ws.ssh_ask.is_some()),
            u8::from(ws.surface.find.is_some()),
            u8::from(ws.palette.is_some()),
            u8::from(term.frame.selection.iter().any(Option::is_some)),
            u8::from(cursor.is_some()),
            u8::from(cursor.is_some_and(|c| c.password)),
            u8::from(cursor.is_some_and(|c| c.visible)),
            u8::from(cursor.is_some_and(|c| c.alternate)),
        );
        let _ = log.write_all(sample.as_bytes());
    }
    // A quiet PTY transition is the case under test. Don't require terminal
    // output or cursor blinking to sample that interval.
    window.request_animation_frame();
}
