use std::collections::HashSet;

use rex_core::{
    input::{MouseHold, MouseRelease},
    session,
    view::SessionView,
};
use serde_json::{Value, json};

use super::{
    Msg, PointerWriteTarget, ShownLease, SurfaceKey, Workspace, presenter_window::surface_target::SurfaceTarget,
};
pub(crate) use rex_core::pane::MouseMode;

#[cfg(test)]
mod tests;

// A button can be clicked again while earlier reports are queued. Bound the
// number of outstanding releases by refusing new presses, not losing mouse-ups.
const MAX_PENDING: usize = 64;

pub(crate) struct ReportPress {
    pub unshifted: bool,
    hold: Option<Box<MouseHold>>,
    recovery_mode: Option<MouseMode>,
    target: Option<Box<SurfaceTarget>>,
}

impl ReportPress {
    pub(crate) fn delivered(&self) -> Option<impl Future<Output = bool> + Send + use<>> {
        self.hold.as_ref().map(|hold| hold.delivered())
    }

    pub(crate) fn check_recovery_mode(&mut self, mode: Option<MouseMode>) {
        self.recovery_mode = self.recovery_mode.filter(|&press_mode| Some(press_mode) == mode);
    }
}

struct Pending {
    block: String,
    recovery_mode: Option<MouseMode>,
    press_connection: u64,
    release: MouseRelease,
    check: Option<Check>,
    target: Option<Box<SurfaceTarget>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Check {
    connection: u64,
    batch: u64,
}

pub(crate) struct CheckedMode {
    surface: SurfaceKey,
    check: Check,
    block: String,
    mode: Option<MouseMode>,
}

#[derive(Default)]
pub(super) struct MouseReports {
    pending: Vec<Pending>,
    recovered: Option<u64>,
    batch: u64,
}

impl MouseReports {
    pub(super) fn forget(&mut self, removed: impl Fn(&str) -> bool) {
        self.retain(|report| !removed(&report.block));
    }

    fn retain(&mut self, valid: impl Fn(&Pending) -> bool) {
        self.pending.retain(|report| {
            if !valid(report) {
                report.release.cancel();
            }
            report.release.pending()
        });
    }
}

impl Workspace {
    fn mouse_mode(&self, block: &str) -> Option<MouseMode> {
        MouseMode::of_terminal(self.terminals.get(block)?.pane.terminal()?)
    }

    pub(crate) fn press_terminal_mouse(&mut self, block: &str, bytes: Vec<u8>, unshifted: bool) -> Option<ReportPress> {
        if bytes.is_empty() || self.session_input_paused() {
            return None;
        }
        let target = if self.main_stage_requires_address() {
            Some(Box::new(self.surface_target(self.entered_presenter(), block)?))
        } else {
            None
        };
        self.surface.mouse_reports.retain(|_| true);
        if self.surface.mouse_reports.pending.len() >= MAX_PENDING {
            return None;
        }
        let connection = self.accepted_epoch();
        if let Some(input) = &self.input {
            if !self.current_control(connection)
                || self.last_direct_epoch() != connection
                || self.was_destroyed()
                || self.surface.mouse_reports.pending.iter().any(|report| {
                    report.block == block && report.check.is_some_and(|check| check.connection == connection)
                })
            {
                return None;
            }
            let (hold, write) = input.prepare_mouse_press(connection, self.shown_id(), block, bytes)?;
            return self.write_mouse_input(block, write).then(|| ReportPress {
                unshifted,
                hold: Some(Box::new(hold)),
                recovery_mode: self.mouse_mode(block),
                target,
            });
        }
        #[cfg(test)]
        {
            self.test_writes.borrow_mut().push((block.to_owned(), bytes));
            Some(ReportPress { unshifted, hold: None, recovery_mode: self.mouse_mode(block), target })
        }
        #[cfg(not(test))]
        None
    }

    pub(crate) fn mouse_motion_target<'a>(
        &self,
        block: &'a str,
        press: &ReportPress,
    ) -> Option<PointerWriteTarget<'a>> {
        if press.hold.as_ref().is_some_and(|hold| !self.current_control(hold.connection())) {
            return None;
        }
        match press.target.as_deref() {
            Some(target) => target.is_current(self).then(|| PointerWriteTarget::Addressed(target.clone())),
            None => self.pointer_write_target(block),
        }
    }

    pub(crate) fn release_terminal_mouse(&mut self, block: &str, mut press: ReportPress, bytes: Vec<u8>) {
        if bytes.is_empty()
            || press.target.as_ref().is_some_and(|target| {
                !target.same_attachment(self) || (self.current_control(target.connection) && !target.is_current(self))
            })
        {
            return;
        }
        // The current encoder owns an uninterrupted release. Only replaying
        // those bytes on a different connection needs the original mode.
        press.check_recovery_mode(self.mouse_mode(block));
        let Some(hold) = press.hold else {
            #[cfg(test)]
            self.test_writes.borrow_mut().push((block.to_owned(), bytes));
            return;
        };
        let press_connection = hold.connection();
        let (release, write) = hold.prepare_release(bytes);
        if self.current_control(press_connection)
            && let Some(write) = write
        {
            self.write_mouse_input(block, write);
        }
        if release.pending() {
            self.surface.mouse_reports.pending.push(Pending {
                block: block.to_owned(),
                recovery_mode: press.recovery_mode,
                press_connection,
                release,
                check: None,
                target: press.target,
            });
            self.check_recovered_mouse_modes();
        }
    }

    pub(super) fn on_recovered_mouse_view(&mut self, connection: u64, lease: ShownLease, view: Value) -> bool {
        let view = session::unwrap_view(view);
        let confirmed = lease == ShownLease::Confirmed && SessionView::of(&view).supersedes(self.shown_id(), 0);
        // Attachment confirmation is independent of whether its layout wins the revision check.
        let installed = self.apply_view(view);
        if confirmed && !self.older_than_tab_transfer(self.shown_id(), self.snapshot().raw()) {
            self.for_each_surface(|ws| {
                ws.surface.mouse_reports.recovered = Some(connection);
                ws.check_recovered_mouse_modes();
            });
        }
        installed
    }

    fn check_recovered_mouse_modes(&mut self) {
        let connection = self.accepted_epoch();
        if self.surface.mouse_reports.recovered != Some(connection) || !self.current_control(connection) {
            return;
        }
        self.surface
            .mouse_reports
            .retain(|report| report.press_connection == connection || report.recovery_mode.is_some());
        let surface = self.surface.key;
        self.surface.mouse_reports.batch += 1;
        let check = Check { connection, batch: self.surface.mouse_reports.batch };
        let mut blocks = HashSet::new();
        for report in &mut self.surface.mouse_reports.pending {
            if report.press_connection != connection
                && report.release.pending()
                && report.check.is_none_or(|previous| previous.connection != connection)
            {
                report.check = Some(check);
                blocks.insert(report.block.clone());
            }
        }
        let Some(ctl) = self.installed_control() else { return };
        // The control link can recover before the terminal stream catches up.
        // Check the live PTY mode, not just the last mode the mirror displayed.
        for block in blocks {
            let payload = json!({"session_id": self.shown_id(), "block_id": block, "method": "modes", "args": {}});
            let response = ctl.request_on_connection(connection, "block.method", payload);
            let tx = self.msg_tx.clone();
            self.rt.spawn(async move {
                let mode = response.await.ok().and_then(|reply| MouseMode::of_response(&reply));
                let _ = tx.send(Msg::MouseModeChecked(CheckedMode { surface, check, block, mode }));
            });
        }
    }

    pub(super) fn restore_mouse_releases(&mut self, checked: CheckedMode) {
        self.with_surface(checked.surface, |ws| ws.apply_mouse_mode(checked));
    }

    fn apply_mouse_mode(&mut self, CheckedMode { check, block, mode, .. }: CheckedMode) {
        if !self.current_control(check.connection) {
            return;
        }
        // Recovery cannot wait for earlier input; it could change the mode we just checked.
        let valid = !self.earlier_pane_input(check.connection)
            && mode.is_some()
            && self.terminal_presence(self.shown_id(), &block) == Some(true)
            && !self.older_than_tab_transfer(self.shown_id(), self.snapshot().raw())
            && self.mouse_mode(&block) == mode;
        // The existing mode check also needs the original presentation after a resume.
        let mut pending = std::mem::take(&mut self.surface.mouse_reports.pending);
        pending.retain_mut(|report| {
            if report.block == block && report.check == Some(check) {
                if valid
                    && report.recovery_mode == mode
                    && report.target.as_ref().is_none_or(|target| target.can_recover_mouse(self, check.connection))
                {
                    report.release.recover(check.connection);
                } else {
                    report.release.cancel();
                }
            }
            report.release.pending()
        });
        self.surface.mouse_reports.pending = pending;
    }

    pub(super) fn check_mouse_report_mode(&mut self, block: &str) {
        use super::Drag;
        let held = matches!(&self.surface.drag, Some(Drag::Report { block: owner, .. }) if owner == block);
        if !held && !self.surface.mouse_reports.pending.iter().any(|report| report.block == block) {
            return;
        }
        let mode = self.mouse_mode(block);
        if let Some(Drag::Report { block: owner, held, .. }) = &mut self.surface.drag
            && owner == block
        {
            held.check_recovery_mode(mode);
        }
        self.surface.mouse_reports.pending.retain_mut(|report| {
            if report.block == block && report.recovery_mode != mode {
                report.recovery_mode = None;
                // The check marks a reconnect attempt, not a release still
                // waiting on its original connection.
                if report.check.is_some() {
                    report.release.cancel();
                }
            }
            report.release.pending()
        });
    }
}
