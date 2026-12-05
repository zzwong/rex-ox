use rex_core::session::create::{Direction, NewSplit, Side, is_create_unconfirmed};

use super::{App, AppMsg, Command, CommandContext, SessionView, ShellKind, Value, create_failure, read_view, session};

const SPLIT_PENDING: &str = "Waiting for Rex to confirm the split.";
const SPLIT_UNCONFIRMED: &str = "Rex did not confirm the new pane. Check the tab.";
const SPLIT_FAILED: &str = "Could not split the pane. Check the tab and try again.";

pub(super) struct Pending {
    epoch: u64,
    revision: Option<u64>,
}

pub(super) struct Reply {
    connection: u64,
    epoch: u64,
    outcome: Result<Confirmed, Failure>,
}

struct Confirmed {
    revision: u64,
    view: Option<Value>,
}

struct Failure {
    status: String,
    refresh: bool,
}

impl App {
    pub(super) fn split_pane(&mut self, context: CommandContext, command: Command) {
        let Some(connection) = context.connection.filter(|&c| self.display.displayed() == Some(c) && self.accepts(c))
        else {
            self.connection_changed();
            return;
        };
        if self.split_pending.is_some() {
            self.status = Some(SPLIT_PENDING.into());
            return;
        }
        let epoch = self.display.epoch();
        if context.layout_epoch != Some(epoch)
            || self.attachment.shown_has_newer_announcement()
            || self.navigation.holds_input()
        {
            self.status = Some("Layout changed. Try splitting again.".into());
            return;
        }
        let (Some(window), Some(block)) = (self.active_window(), self.focused_block()) else {
            self.status = Some("No pane to split. Open a window first.".into());
            return;
        };
        let direction = if command == Command::SplitRight { Direction::Horizontal } else { Direction::Vertical };
        if !self.placement.split_fits(window, self.pane_area(), &block, direction) {
            self.status = Some("No room to split. Enlarge the terminal.".into());
            return;
        }
        let Some(action) = self.prepare_creation(connection, SPLIT_FAILED) else { return };
        let session_id = self.attachment.session().to_owned();
        let revision = self.attachment.revision();
        let mut split = NewSplit::new(&session_id, session::shell_layout(None), direction, Side::After);
        // Rex's focus can change during the directory read; split the tile we measured.
        let from_terminal = self.is_terminal(&block);
        split.anchor_id = Some(block.clone());
        split.focus = Some(true);
        let create = action.with(split);
        if from_terminal {
            self.start_shell_create(connection, block, ShellKind::Split, create);
            return;
        }
        self.reset_navigation();
        self.split_pending = Some(Pending { epoch, revision: None });
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        self.tasks.spawn(async move {
            let outcome = match create.shell_beside(None, None).await {
                Ok(created) => {
                    if let Some(revision) = created.revision.filter(|&rev| rev > revision) {
                        Ok(Confirmed { revision, view: None })
                    } else {
                        // A post-acknowledgment read can identify a layout that includes the mutation.
                        read_view(&ctl, connection, &session_id)
                            .await
                            .ok()
                            .map(session::unwrap_view)
                            .filter(|view| {
                                let view = SessionView::of(view);
                                view.revision() > revision && view.supersedes(&session_id, revision)
                            })
                            .map(|view| Confirmed { revision: SessionView::of(&view).revision(), view: Some(view) })
                            .ok_or_else(|| Failure { status: SPLIT_UNCONFIRMED.into(), refresh: false })
                    }
                }
                Err(error) => {
                    let refresh = is_create_unconfirmed(&error);
                    let status = if refresh {
                        SPLIT_UNCONFIRMED.into()
                    } else {
                        create_failure(&ctl, connection, SPLIT_FAILED, &error)
                    };
                    Err(Failure { status, refresh })
                }
            };
            let _ = tx.send(AppMsg::SplitDone(Reply { connection, epoch, outcome }));
        });
    }

    pub(super) fn split_done(&mut self, reply: Reply) {
        if !self.accepts(reply.connection) {
            return;
        }
        let Some(pending) = self.split_pending.as_mut().filter(|p| p.epoch == reply.epoch) else { return };
        match reply.outcome {
            Ok(confirmed) => {
                pending.revision = Some(confirmed.revision);
                if let Some(view) = confirmed.view {
                    self.on_view(reply.connection, view);
                }
                self.finish_painted_split();
            }
            Err(failure) => {
                self.clear_pending_split();
                self.status = Some(failure.status);
                if failure.refresh {
                    self.refresh_view(reply.connection);
                }
            }
        }
    }

    pub(super) fn finish_painted_split(&mut self) {
        if self.display.displayed().is_some()
            && self
                .split_pending
                .as_ref()
                .and_then(|p| p.revision)
                .is_some_and(|rev| self.display.painted_revision() >= rev)
        {
            self.clear_pending_split();
        }
    }

    pub(super) fn clear_pending_split(&mut self) {
        self.split_pending = None;
        if self.status.as_deref() == Some(SPLIT_PENDING) {
            self.status = None;
            self.dirty = true;
        }
    }
}
