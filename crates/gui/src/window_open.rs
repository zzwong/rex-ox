use std::{cell::Cell, process::ExitCode};

use gpui_kit::App;

pub(crate) fn log_failure(window: &str, error: &anyhow::Error) {
    eprintln!(
        "rex-gui: Could not open {window}. Check your graphics driver or try software rendering.\n\
         rex-gui: Window setup details: {error:#}"
    );
}

pub(crate) fn report_failure(window: &str, error: &anyhow::Error) -> String {
    log_failure(window, error);
    format!("Could not open {window}. Check your graphics driver.")
}

pub(crate) fn fail_launch(window: &str, error: &anyhow::Error, exit_code: &Cell<ExitCode>, cx: &App) {
    log_failure(window, error);
    exit_failed_launch(exit_code, cx);
}

pub(crate) fn exit_failed_launch(exit_code: &Cell<ExitCode>, cx: &App) {
    exit_code.set(ExitCode::FAILURE);
    // The Linux event loop clears its stop signal when it starts, after the launch callback.
    cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
}
