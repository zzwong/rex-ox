//! Takes a choice from the session or activity picker to an attach, and detaches or reconciles the session left behind.

use super::*;

pub(super) enum OpenTarget {
    Activity(Choice),
    Search { choice: session_picker::Choice, picker: u64 },
}

#[derive(Clone, Copy)]
pub(super) enum OpeningKind {
    Activity,
    Search(u64),
}

impl OpeningKind {
    pub(super) fn failure(self) -> &'static str {
        match self {
            Self::Activity => ACTIVITY_NOT_OPENED,
            Self::Search(_) => TARGET_NOT_OPENED,
        }
    }
}

async fn focus_activity_pane(ctl: &Control, connection: u64, choice: Choice, attach: bool) -> Result<Value> {
    let target = choice.target.clone();
    let fresh = choice.resolve().await.map_err(|_| anyhow::anyhow!("activity pane unavailable"))?;
    let view = if attach { attach_on_connection(ctl, connection, &target.session).await? } else { fresh };
    let confirmed = async {
        anyhow::ensure!(
            session::select_attached_pane(ctl, connection, &target.session, &target.block, &view).await?,
            "activity pane closed"
        );
        session::confirmed_pane_view(ctl, connection, &target.session, &target.block)
            .await?
            .context("activity pane was not focused")
    };
    // A focus failure can leave an attachment to reconcile, but only an
    // unanswered attach can still join after the inventory is read.
    confirmed.await.map_err(|_| anyhow::anyhow!("activity focus unconfirmed"))
}

async fn client_has_session(ctl: &Control, connection: u64, session_id: &str) -> Option<bool> {
    let client_id = ctl.client_on_connection(connection)?;
    let list = ctl.call_on_connection(connection, "client.list", json!({})).await.ok()?;
    let client = list["clients"].as_array()?.iter().find(|client| client["client_id"] == client_id)?;
    match client.get("session_ids") {
        // Rex omits the field for a client that isn't attached anywhere.
        None => Some(false),
        Some(ids) => {
            let mut found = false;
            for id in ids.as_array()? {
                found |= id.as_str()? == session_id;
            }
            Some(found)
        }
    }
}

async fn check_attachment(ctl: &Control, connection: u64, session_id: &str) -> Option<bool> {
    if let Some(attached) = client_has_session(ctl, connection, session_id).await {
        return Some(attached);
    }
    // An unanswered inventory read says nothing about the attachment. Retry
    // just the read, on the same connection, and don't keep polling forever.
    tokio::time::sleep(Duration::from_millis(250)).await;
    client_has_session(ctl, connection, session_id).await
}

impl App {
    pub(super) fn open_sessions(&mut self) {
        if self.transfer.running() {
            self.transfer_details();
            return;
        }
        let connection = self.attachment.generation();
        // A healthy control connection can list sessions before the old workspace recovers.
        if !self.accepts(connection) {
            self.connection_changed();
            return;
        }
        self.picker_request += 1;
        let mut picker = SessionPicker::new(self.picker_request, connection);
        picker.load(self.attachment.control().clone(), self.attachment.endpoint().to_owned());
        self.show_overlay(Overlay::Sessions(Box::new(picker)));
    }

    pub(super) fn poll_session_picker(&mut self) {
        let view = self.attachment.view();
        let names = match &self.overlay {
            Some(Overlay::Sessions(picker))
                if picker.searching()
                    && self.current_input_view() == Some(picker.connection)
                    && !self.attachment.is_closed()
                    && !self.navigation.pending()
                    && view.session_id() == Some(self.attachment.session())
                    && !self.attachment.newer_announced(self.attachment.session(), view.revision()) =>
            {
                Some((
                    view.revision(),
                    view.windows()
                        .enumerate()
                        .filter_map(|(i, window)| Some((window.id()?.to_owned(), self.window_name(window.raw(), i))))
                        .collect(),
                ))
            }
            _ => None,
        };
        if let Some(Overlay::Sessions(picker)) = &mut self.overlay {
            let view = self.attachment.accepted_on(picker.connection).then_some(view);
            let changed = picker.poll(self.attachment.session(), view, self.attachment.announced());
            self.dirty |= changed | picker.decorate_current(self.attachment.session(), names, changed);
        }
    }

    pub(super) fn session_picker_key(
        &mut self,
        mut picker: Box<SessionPicker>,
        key: KeyEvent,
        committed: Option<&str>,
        target: InputTarget,
    ) {
        let connection = picker.connection;
        let painted = InputTarget::SessionPicker { id: picker.id, paint: picker.paint, connection: Some(connection) };
        let confirm = picker.visible() && target == painted;
        let received = confirm.then_some(connection);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Char('c') && ctrl {
            return;
        }
        if picker.searching() {
            if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) {
                match key.code {
                    KeyCode::Esc => picker.stop_search(self.attachment.session()),
                    KeyCode::Enter if confirm => {
                        if let Some(choice) = picker.chosen() {
                            let id = choice.target.session.clone();
                            let choice = OpenTarget::Search { choice, picker: picker.id };
                            self.switch_from_target(id, Some(choice), connection, received);
                            return;
                        }
                    }
                    KeyCode::Backspace => picker.backspace(),
                    KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => picker.move_selection(key.code),
                    KeyCode::Char(c) => picker.insert(text_edit::key_text(c, committed, &mut [0; 4]).chars()),
                    _ => {}
                }
            }
        } else {
            match key.code {
                KeyCode::Tab => {
                    self.open_activity();
                    return;
                }
                KeyCode::Esc | KeyCode::Char('q') => return,
                KeyCode::Char('/') => picker.start_search(),
                KeyCode::Enter if confirm => {
                    if let Some(choice) = picker.chosen() {
                        self.switch_from_picker(choice.target.session, connection, received);
                        return;
                    }
                }
                KeyCode::Char('g') => {
                    self.open_hosts();
                    return;
                }
                KeyCode::Char('n') if confirm => {
                    if self.painted_connection(connection, received) {
                        self.show_overlay(Overlay::Prompt {
                            kind: PromptKind::NewSession { picker: picker.id, connection },
                            text: String::new(),
                        });
                    }
                    return;
                }
                KeyCode::Char(c @ '1'..='9') if confirm => {
                    if let Some(id) = picker.numbered(c as usize - '1' as usize) {
                        self.switch_from_picker(id, connection, received);
                        return;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => picker.move_selection(KeyCode::Up),
                KeyCode::Down | KeyCode::Char('j') => picker.move_selection(KeyCode::Down),
                _ => {}
            }
        }
        self.overlay = Some(Overlay::Sessions(picker));
    }

    pub(super) fn open_activity(&mut self) {
        self.show_overlay(Overlay::Activity(ActivityPicker::new(
            self.attachment.endpoint().to_owned(),
            self.attachment.session().to_owned(),
        )));
    }

    pub(super) fn switch_from_picker(&mut self, id: String, connection: u64, received: Option<u64>) {
        self.switch_from_target(id, None, connection, received);
    }

    pub(super) fn switch_from_target(
        &mut self,
        id: String,
        choice: Option<OpenTarget>,
        connection: u64,
        received: Option<u64>,
    ) {
        if !self.painted_connection(connection, received)
            || (!self.navigation.pending() && self.attach_attempts.target() == Some(id.as_str()))
        {
            return;
        }
        if self.transfer.running() && id != self.attachment.session() {
            self.transfer_details();
            return;
        }
        self.switch_to_session(id, choice, connection);
    }

    pub(super) fn switch_to_session(&mut self, id: String, choice: Option<OpenTarget>, connection: u64) {
        self.reset_navigation();
        if choice.is_none()
            && id == self.attachment.session()
            && self.attachment.accepted_on(connection)
            && !self.attachment.is_closed()
        {
            self.attach_attempts.cancel_selection();
            if self.attachment.retry_stalled() {
                self.refresh_view(connection);
            }
            return;
        }
        let detach = self.attach_attempts.detach_state(&id);
        if detach == Some(DetachState::Pending) {
            self.status = Some("Still closing the previous attachment. Try again in a moment.".into());
            return;
        }
        let seq = self.attach_attempts.begin(Some(&id));
        if let Some(choice) = &choice {
            let kind = match choice {
                OpenTarget::Activity(_) => OpeningKind::Activity,
                OpenTarget::Search { picker, .. } => OpeningKind::Search(*picker),
            };
            self.show_overlay(Overlay::TargetOpening { seq, kind });
        }
        if detach == Some(DetachState::TimedOut) {
            // A late detach could undo a new attach to the same session.
            let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
            self.tasks.spawn(async move {
                let attached = client_has_session(&ctl, connection, &id).await;
                let _ = tx.send(AppMsg::SwitchAfterDetachCheck { connection, seq, session_id: id, attached, choice });
            });
            return;
        }
        self.attach_attempts.register_reattach(seq, connection, &id);
        self.open_session_target(connection, seq, id, false, choice);
    }

    pub(super) fn open_session(&mut self, connection: u64, seq: u64, id: String, created: bool) {
        self.attach_attempts.register_open(seq, connection, &id);
        self.open_session_target(connection, seq, id, created, None);
    }

    /// The caller has registered this open with `attach_attempts`.
    pub(super) fn open_session_target(
        &mut self,
        connection: u64,
        seq: u64,
        id: String,
        created: bool,
        choice: Option<OpenTarget>,
    ) {
        let attach = id != self.attachment.session() || !self.attachment.accepted_on(connection);
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        self.tasks.spawn(async move {
            let view = match choice {
                Some(OpenTarget::Activity(choice)) => focus_activity_pane(&ctl, connection, choice, attach).await,
                Some(OpenTarget::Search { choice, .. }) => choice.open(&ctl, connection, attach).await,
                None => attach_on_connection(&ctl, connection, &id).await,
            };
            let _ = tx.send(AppMsg::SessionOpened { connection, seq, session_id: id, created, view });
        });
    }

    pub(super) fn finish_target_open(&mut self, seq: u64) -> Option<OpeningKind> {
        if let Some(Overlay::TargetOpening { seq: pending, kind }) = self.overlay
            && pending == seq
        {
            self.overlay = None;
            self.dirty = true;
            Some(kind)
        } else {
            None
        }
    }

    pub(super) fn opening_session(&self, id: &str) -> bool {
        self.attach_attempts.opening_for(id, self.attachment.control(), self.attachment.generation())
    }

    pub(super) fn submit_detach(&mut self, detach: CleanupRequest) {
        let (connection, seq) = (detach.connection(), detach.seq());
        let session_id = detach.session_id().to_owned();
        let response = self.attachment.control().request_on_connection(
            connection,
            "session.detach",
            json!({"session_id": session_id}),
        );
        let tx = self.msg_tx.clone();
        self.tasks.spawn(async move {
            let _ = tx.send(AppMsg::AttachmentDetached { connection, seq, session_id, result: response.await });
        });
    }

    pub(super) fn track_unopened_session(&mut self, connection: u64, seq: u64, id: String, uncertain: bool) {
        if self.attach_attempts.track_unshown(&self.attachment, connection, seq, id, uncertain) {
            self.reconcile_extra_attachments();
        }
    }

    pub(super) fn reconcile_extra_attachments(&mut self) {
        for check in self.attach_attempts.reconcile(&self.attachment) {
            let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
            let (connection, seq) = (check.connection(), check.seq());
            let session_id = check.session_id().to_owned();
            self.tasks.spawn(async move {
                let attached = check_attachment(&ctl, connection, &session_id).await;
                let _ = tx.send(AppMsg::AttachmentChecked { connection, seq, session_id, attached });
            });
        }
    }

    pub(super) fn on_attachment_checked(
        &mut self,
        connection: u64,
        seq: u64,
        session_id: String,
        attached: Option<bool>,
    ) {
        if !self.accepts(connection) {
            return;
        }
        match self.attach_attempts.checked(&self.attachment, connection, seq, session_id, attached) {
            Checked::Done => {}
            Checked::Recheck => self.reconcile_extra_attachments(),
            Checked::Detach(detach) => self.submit_detach(detach),
            Checked::Unconfirmed => self.status = Some(ATTACHMENT_UNCONFIRMED.into()),
        }
    }
}
