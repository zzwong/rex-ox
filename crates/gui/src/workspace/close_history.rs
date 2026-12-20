use std::sync::Arc;

use rex_core::session::{FocusRequest, close};
use serde_json::Value;

use crate::{
    closing::{BulkKind, CloseOthers},
    history::Location,
};

#[derive(Default)]
pub(super) struct CloseBatchIssuer {
    next: u64,
}

impl CloseBatchIssuer {
    pub(super) fn issue(&mut self, session: &str, keep: CloseOthers) -> Arc<CloseBatch> {
        let id = self.next;
        self.next = id.wrapping_add(1);
        Arc::new(CloseBatch { id, session: session.to_owned(), kind: keep.kind(), keep })
    }
}

pub(crate) struct CloseBatch {
    id: u64,
    session: String,
    keep: CloseOthers,
    kind: BulkKind,
}

impl CloseBatch {
    pub(crate) fn session(&self) -> &str {
        &self.session
    }

    pub(crate) fn keep(&self) -> &CloseOthers {
        &self.keep
    }

    pub(crate) fn kind(&self) -> BulkKind {
        self.kind
    }

    #[cfg(test)]
    pub(super) fn for_test(id: u64, session: &str, keep: CloseOthers) -> Arc<Self> {
        CloseBatchIssuer { next: id }.issue(session, keep)
    }
}

#[derive(Default)]
pub(super) struct CloseHistory {
    group: Option<BulkMemory>,
}

struct BulkMemory {
    batch: Arc<CloseBatch>,
    completed: usize,
}

impl CloseHistory {
    pub(super) fn record_close(&mut self, batch: Option<Arc<CloseBatch>>, completed: bool) {
        let Some(batch) = batch else {
            self.group = None;
            return;
        };
        let completed = usize::from(completed);
        match &mut self.group {
            Some(memory) if memory.batch.id == batch.id => memory.completed += completed,
            _ => self.group = Some(BulkMemory { batch, completed }),
        }
    }

    pub(super) fn take_undo(&mut self, origin: Option<Location>) -> UndoRun {
        match self.group.take() {
            Some(memory) if memory.completed > 1 => UndoRun::Group(GroupUndo {
                kind: memory.batch.kind,
                total: memory.completed,
                origin,
                restored: Vec::new(),
                unanswered: false,
                malformed_reply: false,
                failure: None,
            }),
            _ => UndoRun::Single(None),
        }
    }
}

pub(super) enum UndoRun {
    Single(Option<UndoOutcome>),
    Group(GroupUndo),
}

pub(super) struct UndoFinish {
    pub(super) focus: Option<(String, FocusRequest)>,
    pub(super) outcome: Option<UndoOutcome>,
    pub(super) malformed_reply: bool,
}

impl UndoRun {
    pub(super) fn attempts(&self) -> usize {
        match self {
            Self::Single(_) => 1,
            Self::Group(group) => group.total,
        }
    }

    pub(super) fn accept(&mut self, result: anyhow::Result<Value>) -> bool {
        let replied_ok = result.is_ok();
        let outcome = undo_result(result);
        match self {
            Self::Single(single) => {
                *single = Some(outcome);
                false
            }
            Self::Group(group) => {
                group.malformed_reply |= replied_ok && matches!(outcome, UndoOutcome::Failed(_));
                group.accept(outcome)
            }
        }
    }

    pub(super) fn unanswered(&mut self, notice: Option<String>) {
        match self {
            Self::Single(single) => *single = notice.map(UndoOutcome::Failed),
            Self::Group(group) => group.unanswered = true,
        }
    }

    pub(super) fn finish(self) -> UndoFinish {
        match self {
            Self::Single(outcome) => UndoFinish { focus: None, outcome, malformed_reply: false },
            Self::Group(group) => group.finish(),
        }
    }
}

pub(super) struct GroupUndo {
    kind: BulkKind,
    total: usize,
    origin: Option<Location>,
    restored: Vec<UndoOutcome>,
    unanswered: bool,
    malformed_reply: bool,
    failure: Option<String>,
}

impl GroupUndo {
    fn accept(&mut self, outcome: UndoOutcome) -> bool {
        match outcome {
            UndoOutcome::Restored { .. } | UndoOutcome::RestoredPane { .. } => self.restored.push(outcome),
            UndoOutcome::Failed(message) => {
                self.failure = Some(message);
                return false;
            }
            _ => {}
        }
        true
    }

    fn focus_request(&self) -> Option<(String, FocusRequest)> {
        let origin = self.origin.as_ref()?;
        if self.restored.is_empty() || self.unanswered {
            return None;
        }
        // An origin captured before the closes settled can name a restored member; focusing it would undo nothing.
        let can_return = self.restored.iter().all(|outcome| match outcome {
            UndoOutcome::Restored { session, tab } => session == &origin.session && tab.as_ref() != Some(&origin.tab),
            UndoOutcome::RestoredPane { session, block } => session == &origin.session && block != &origin.pane,
            _ => false,
        });
        if !can_return {
            return None;
        }
        let request = match self.kind {
            BulkKind::Tabs => FocusRequest::Window(origin.tab.clone()),
            BulkKind::Panes => FocusRequest::Block(origin.pane.clone()),
        };
        Some((origin.session.clone(), request))
    }

    fn finish(self) -> UndoFinish {
        let focus = self.focus_request();
        let outcome = if self.restored.is_empty() && !self.unanswered && self.failure.is_none() {
            UndoOutcome::Empty
        } else {
            UndoOutcome::Group {
                kind: self.kind,
                total: self.total,
                restored: self.restored,
                unanswered: self.unanswered,
                failure: self.failure,
            }
        };
        UndoFinish { focus, outcome: Some(outcome), malformed_reply: self.malformed_reply }
    }
}

pub enum UndoOutcome {
    Restored { session: String, tab: Option<String> },
    RestoredPane { session: String, block: String },
    Empty,
    Failed(String),
    Group { kind: BulkKind, total: usize, restored: Vec<UndoOutcome>, unanswered: bool, failure: Option<String> },
}

pub(super) fn undo_result(result: anyhow::Result<Value>) -> UndoOutcome {
    match close::restored(result) {
        Ok(Some(restored)) => match restored.block {
            Some(block) => UndoOutcome::RestoredPane { session: restored.session, block },
            None => UndoOutcome::Restored { session: restored.session, tab: restored.window },
        },
        Ok(None) => UndoOutcome::Empty,
        Err(e) => UndoOutcome::Failed(format!("Undo Close: {e:#}")),
    }
}

pub(super) fn group_message(
    kind: BulkKind,
    total: usize,
    returned: usize,
    unanswered: bool,
    failure: Option<String>,
) -> (String, bool) {
    if unanswered {
        return (
            format!("Reopened {returned} {}. The server did not answer about the rest.", kind.noun(returned)),
            true,
        );
    }
    if let Some(failure) = failure {
        let message =
            if returned == 0 { failure } else { format!("Reopened {returned} {}. {failure}", kind.noun(returned)) };
        return (message, true);
    }
    if returned == total {
        (format!("Reopened {total} {}", kind.noun(total)), false)
    } else {
        (format!("Reopened {returned} of {total} {}", kind.noun(total)), false)
    }
}

#[cfg(test)]
mod tests;
