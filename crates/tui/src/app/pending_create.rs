//! Hold command intents, not pane input, until the new pane's layout is painted.

use std::collections::VecDeque;

use rex_core::session::create::Creation;

use super::*;

const MAX_HELD_COMMANDS: usize = 32;
const LAYOUT_WAIT: Duration = Duration::from_secs(15);
pub(super) const COMMANDS_NOT_RUN: &str = "Commands not run.";

#[derive(Clone, Copy)]
pub(super) enum ShellKind {
    Window,
    Split,
    Float,
}

impl ShellKind {
    fn opening(self) -> &'static str {
        match self {
            Self::Window => "Opening a window…",
            Self::Split => "Splitting the pane…",
            Self::Float => "Opening a float…",
        }
    }

    pub(super) fn refused(self) -> &'static str {
        match self {
            Self::Window => "Could not open a window. Check the session and try again.",
            Self::Split => "Could not split the pane. Check the tab and try again.",
            Self::Float => "Could not open a float. Check the tab and try again.",
        }
    }

    pub(super) fn unconfirmed(self) -> &'static str {
        match self {
            Self::Window => "Window not confirmed. Check the window list.",
            Self::Split => "Rex did not confirm the new pane. Check the tab.",
            Self::Float => "Rex did not confirm the new float. Check the tab.",
        }
    }

    fn layout_missing(self) -> &'static str {
        match self {
            Self::Window => "Window opened but its layout did not appear.",
            Self::Split => "Pane split but its layout did not appear.",
            Self::Float => "Float opened but its layout did not appear.",
        }
    }
}

#[derive(Default)]
pub(super) struct ShellCreates {
    serial: u64,
    pending: Option<Pending>,
    held: VecDeque<(Command, KeyEventKind)>,
    overflowed: bool,
}

struct Pending {
    serial: u64,
    connection: u64,
    input_source: Option<String>,
    kind: ShellKind,
    confirmed: Option<(u64, Instant)>,
}

pub(super) struct Reply {
    serial: u64,
    connection: u64,
    outcome: Outcome,
}

enum Outcome {
    Confirmed { revision: u64, view: Option<Value> },
    Refused(String),
    Unconfirmed,
    LayoutMissing,
}

impl ShellCreates {
    pub(super) fn source(&self) -> Option<&str> {
        self.pending.as_ref()?.input_source.as_deref()
    }

    pub(super) fn follow_pointer_focus(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.input_source = None;
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    fn clear(&mut self) -> bool {
        let dropped = !self.held.is_empty() || self.overflowed;
        self.pending = None;
        self.held.clear();
        self.overflowed = false;
        dropped
    }
}

impl App {
    pub(super) fn start_shell_create<T: ShellCreate + 'static>(
        &mut self,
        connection: u64,
        source: String,
        kind: ShellKind,
        create: Creation<T>,
    ) {
        let cwd_source = source.clone();
        self.start_pane_create(connection, source, kind, async move {
            create.shell_revision(Some(&cwd_source), None).await
        });
    }

    pub(super) fn start_pane_create(
        &mut self,
        connection: u64,
        source: String,
        kind: ShellKind,
        revision: impl Future<Output = Result<Option<u64>>> + Send + 'static,
    ) {
        self.reset_navigation();
        self.shell_creates.serial += 1;
        let serial = self.shell_creates.serial;
        self.shell_creates.pending =
            Some(Pending { serial, connection, input_source: Some(source), kind, confirmed: None });
        self.dirty = true;
        let (ctl, tx, session_id) =
            (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
        let from_revision = self.attachment.revision();
        self.tasks.spawn(async move {
            let outcome = match revision.await {
                Ok(Some(revision)) if revision > from_revision => Outcome::Confirmed { revision, view: None },
                Ok(_) => {
                    // An older reply can omit the revision. Use a read made after the acknowledgment,
                    // not an unrelated view that may have arrived while the create was in flight.
                    let view = read_view(&ctl, connection, &session_id).await.ok().map(session::unwrap_view);
                    match view {
                        Some(view)
                            if SessionView::of(&view).supersedes(&session_id, from_revision.saturating_add(1)) =>
                        {
                            Outcome::Confirmed { revision: SessionView::of(&view).revision(), view: Some(view) }
                        }
                        _ => Outcome::LayoutMissing,
                    }
                }
                Err(error) if is_create_unconfirmed(&error) => Outcome::Unconfirmed,
                Err(error) => Outcome::Refused(create_failure(&ctl, connection, kind.refused(), &error)),
            };
            let _ = tx.send(AppMsg::ShellCreated(Reply { serial, connection, outcome }));
        });
    }

    pub(super) fn hold_shell_command(&mut self, command: Command, context: CommandContext, kind: KeyEventKind) -> bool {
        if matches!(command, Command::SendPrefix | Command::Detach)
            || (!self.shell_creates.pending() && self.shell_creates.held.is_empty())
        {
            return false;
        }
        if context.connection != self.current_input_view() || context.connection.is_none() {
            self.connection_changed();
        } else if self.shell_creates.held.len() < MAX_HELD_COMMANDS {
            self.shell_creates.held.push_back((command, kind));
        } else {
            self.shell_creates.overflowed = true;
        }
        true
    }

    pub(super) fn shell_create_replied(&mut self, reply: Reply) {
        if !self.accepts(reply.connection) {
            return;
        }
        let Some(pending) = self.shell_creates.pending.as_mut().filter(|p| p.serial == reply.serial) else { return };
        match reply.outcome {
            Outcome::Confirmed { revision, view } => {
                pending.confirmed = Some((revision, Instant::now() + LAYOUT_WAIT));
                if let Some(view) = view {
                    self.on_view(reply.connection, view);
                }
                self.finish_painted_shell_create();
            }
            Outcome::Refused(status) => {
                self.status = Some(status);
                self.shell_creates.pending = None;
                self.dirty = true;
            }
            Outcome::Unconfirmed => {
                // Without an answer we don't know which layout a held command would affect.
                let notice = pending.kind.unconfirmed();
                self.abandon_shell_create(notice, true);
            }
            Outcome::LayoutMissing => {
                let notice = pending.kind.layout_missing();
                self.abandon_shell_create(notice, false);
            }
        }
    }

    fn shell_layout_ready(&self, pending: &Pending) -> bool {
        pending.confirmed.is_some_and(|(revision, _)| {
            self.current_input_view() == Some(pending.connection)
                && self.attachment.revision() >= revision
                && !self.attachment.shown_has_newer_announcement()
        })
    }

    pub(super) fn opening_shell_notice(&self) -> Option<&'static str> {
        self.shell_creates
            .pending
            .as_ref()
            .filter(|pending| !self.shell_layout_ready(pending))
            .map(|p| p.kind.opening())
    }

    pub(super) fn finish_painted_shell_create(&mut self) {
        if self.shell_creates.pending.as_ref().is_some_and(|pending| {
            self.shell_layout_ready(pending)
                && self.display.displayed() == Some(pending.connection)
                && self.display.painted_revision() == self.attachment.revision()
        }) {
            self.shell_creates.pending = None;
            self.dirty = true;
        }
    }

    pub(super) fn expire_shell_create(&mut self, now: Instant) {
        if let Some(pending) = &self.shell_creates.pending
            && pending.confirmed.is_some_and(|(_, deadline)| now >= deadline)
        {
            let notice = pending.kind.layout_missing();
            self.abandon_shell_create(notice, true);
        }
    }

    pub(super) fn discard_shell_create(&mut self) {
        if self.shell_creates.clear() {
            self.status = Some(COMMANDS_NOT_RUN.into());
            self.dirty = true;
        }
    }

    fn abandon_shell_create(&mut self, notice: &str, refresh: bool) {
        let Some(pending) = self.shell_creates.pending.take() else { return };
        self.status =
            Some(if self.shell_creates.clear() { format!("{notice} {COMMANDS_NOT_RUN}") } else { notice.into() });
        self.dirty = true;
        if refresh && self.accepts(pending.connection) {
            self.refresh_view(pending.connection);
        }
    }

    fn append_shell_notice(&mut self, notice: &str) {
        if let Some(status) = self.status.as_mut() {
            status.push_str(" · ");
            status.push_str(notice);
        } else {
            self.status = Some(notice.into());
        }
        self.dirty = true;
    }

    pub(super) fn replay_shell_commands(&mut self) -> Option<String> {
        while self.shell_creates.pending.is_none() && !self.shell_creates.held.is_empty() {
            let epoch = self.display.epoch();
            let connection = match self.display.target() {
                InputTarget::Layout { connection, epoch: painted } if painted == epoch => connection,
                InputTarget::OpenReview { connection, .. } => connection,
                _ => break,
            };
            if self.overlay.is_some()
                || self.host_picker.is_some()
                || self.copy_mode.is_some()
                || self.copy_leader
                || self.prefix.is_some()
                || self.script_questions.open_stamp().is_some()
                || self.current_input_view() != Some(connection)
                || self.display.painted_revision() != self.attachment.revision()
                || self.attachment.shown_has_newer_announcement()
            {
                break;
            }
            let (command, kind) = self.shell_creates.held.pop_front().unwrap();
            // Resolve the command's targets on the painted layout after creation.
            let context = CommandContext { connection: Some(connection), layout_epoch: Some(epoch) };
            self.dirty = true;
            if let Some(reason) = self.dispatch_command(command, context, kind) {
                return Some(reason);
            }
        }
        if self.shell_creates.pending.is_none()
            && self.shell_creates.held.is_empty()
            && std::mem::take(&mut self.shell_creates.overflowed)
        {
            self.append_shell_notice("Some commands did not run. Enter them again.");
        }
        None
    }
}
