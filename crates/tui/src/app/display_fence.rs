//! Host paint evidence is local: a live welcome or accepted view does not mean
//! the user has seen the new destination. The reader keeps the original stamp
//! on input across paint, workspace changes and partial escape sequences.

use std::{
    fs::File,
    io,
    time::{Duration, Instant},
};

use crate::input::{InputTarget, PaintedConnection, Reader, StartupInput};

#[derive(Default)]
pub(super) struct DisplayFence {
    workspace: u64,
    // A different view or host grid invalidates layout commands, not streams.
    layout_epoch: u64,
    displayed_connection: Option<u64>,
    painted_revision: u64,
    painted_focus: Option<String>,
    refresh_started: Option<Instant>,
    refresh_notice: bool,
    first_reader_generation: u64,
    reader_generation: u64,
    painted_input: PaintedConnection,
}

impl DisplayFence {
    pub(super) fn for_replacement_host(&self) -> Self {
        // Connection numbers can repeat, but the host input reader stays alive.
        Self {
            workspace: self.workspace + 1,
            layout_epoch: 0,
            displayed_connection: None,
            painted_revision: 0,
            painted_focus: None,
            refresh_started: None,
            refresh_notice: false,
            first_reader_generation: self.reader_generation + 1,
            reader_generation: self.reader_generation + 1,
            painted_input: self.painted_input.clone(),
        }
    }

    pub(super) fn on_session_replaced_or_closed(&mut self) {
        self.refresh_started = None;
        self.refresh_notice = false;
        self.displayed_connection = None;
        self.painted_focus = None;
        self.clear_pane_target();
        self.workspace += 1;
        self.reader_generation += 1;
        self.first_reader_generation = self.reader_generation;
    }

    pub(super) fn on_control_lost(&mut self) {
        self.refresh_started = None;
        self.refresh_notice = false;
        self.displayed_connection = None;
        self.painted_focus = None;
        self.clear_pane_target();
    }

    pub(super) fn begin_refresh(&mut self) {
        self.refresh_started.get_or_insert_with(Instant::now);
    }

    pub(super) fn awaiting_view_paint(&self) -> bool {
        self.refresh_started.is_some()
    }

    pub(super) fn slow_refresh(&self) -> bool {
        self.refresh_started.is_some_and(|start| start.elapsed() >= Duration::from_millis(250))
    }

    pub(super) fn refresh_notice_due(&mut self) -> bool {
        self.slow_refresh() && !std::mem::replace(&mut self.refresh_notice, true)
    }

    pub(super) fn painted_focus(&self) -> Option<&str> {
        self.painted_focus.as_deref()
    }

    pub(super) fn refreshed_view_drawn(&mut self, focused: Option<&str>, current: bool) {
        let same_pane = focused.is_some() && self.painted_focus() == focused;
        if !same_pane {
            self.painted_focus = focused.map(str::to_owned);
        }
        if self.awaiting_view_paint() && (!same_pane || (current && self.slow_refresh())) {
            // Retire queued, partially parsed and unread terminal input without
            // retiring the attachment that owns open prompts and clipboard work.
            self.reader_generation += 1;
        }
        if current {
            self.refresh_started = None;
            self.refresh_notice = false;
        }
    }

    pub(super) fn earlier_frame(&self, generation: u64) -> bool {
        (self.first_reader_generation..self.reader_generation).contains(&generation)
    }

    pub(super) fn reader_generation(&self) -> u64 {
        self.reader_generation
    }

    pub(super) fn layout_changed(&mut self) {
        self.layout_epoch += 1;
    }

    pub(super) fn clear_pane_target(&self) {
        self.painted_input.clear();
    }

    pub(super) fn prepare_reader(
        &mut self,
        file: File,
        typeahead: StartupInput,
        connection: Option<u64>,
    ) -> io::Result<()> {
        self.painted_input =
            PaintedConnection::with_startup_input(file, self.reader_generation, connection, typeahead)?;
        Ok(())
    }

    pub(super) fn spawn_reader(&self) -> io::Result<Reader> {
        Reader::spawn(self.painted_input.clone())
    }

    pub(super) fn workspace(&self) -> u64 {
        self.workspace
    }

    pub(super) fn epoch(&self) -> u64 {
        self.layout_epoch
    }

    pub(super) fn displayed(&self) -> Option<u64> {
        self.displayed_connection
    }

    pub(super) fn painted_revision(&self) -> u64 {
        self.painted_revision
    }

    pub(super) fn target(&self) -> InputTarget {
        self.painted_input.get()
    }

    pub(super) fn clipboard_focus(&self) -> Option<u64> {
        self.painted_input.clipboard_focus()
    }

    // The root updates painted geometry and navigation first. Clipboard and
    // overlay eligibility can then use the frame facts before input is stamped.
    pub(super) fn frame_drawn(&mut self, connection: Option<u64>, revision: u64) {
        self.displayed_connection = connection;
        self.painted_revision = revision;
    }

    pub(super) fn publish_target(&self, target: InputTarget) -> io::Result<()> {
        self.painted_input.publish(self.reader_generation, target)
    }
}
