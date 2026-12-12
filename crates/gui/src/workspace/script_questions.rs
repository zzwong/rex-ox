//! Script questions belong to the host and control connection that delivered them.

use std::{
    collections::{HashSet, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{Context, InputPreference, KeystrokeEvent, Subscription, Task, Window};
use rex_core::{
    control::{is_outcome_unknown, rpc_error_code},
    prompt::{self, Answer, Prompt},
    server::permission_endpoint,
};
use serde_json::Value;

use super::{Command, Link, Workspace, shortcut_with_physical};
use crate::settings::{RemoteHost, Settings};

const WAITING_LIMIT: usize = 16;
const TYPING_WINDOW: Duration = Duration::from_secs(1);
const ENTER_GUARD: Duration = Duration::from_millis(300);
const PERMISSION_CHECK: Duration = Duration::from_millis(250);
const REFUSED: &str = "script questions are not allowed from this host";
const FULL: &str = "too many questions are waiting in this window";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Source {
    workspace: gpui_kit::EntityId,
    incarnation: u64,
    connection: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Grant {
    source: Source,
    target: GrantTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GrantTarget {
    Local,
    Saved(RemoteHost),
    Attachment,
}

#[derive(Clone, Debug)]
struct Call {
    source: Source,
    id: String,
    deadline: Option<Instant>,
}

impl Call {
    fn live(&self, source: Option<&Source>, now: Instant) -> bool {
        source == Some(&self.source) && self.deadline.is_none_or(|deadline| now < deadline)
    }

    fn decline(&self, reason: &str) -> Value {
        prompt::decline(&self.id, reason)
    }
}

struct Question {
    call: Call,
    prompt: Prompt,
    explicit: bool,
}

struct Shown {
    call: Rc<Call>,
    reply: ReplyState,
}

#[derive(PartialEq, Eq)]
enum ReplyState {
    Editing,
    Submitting,
    Rejected,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Question>,
    shown: Option<Shown>,
    last_key: Option<Instant>,
}

impl Queue {
    fn typing(&self, now: Instant) -> bool {
        self.last_key.is_some_and(|key| now.saturating_duration_since(key) < TYPING_WINDOW)
    }

    fn contains(&self, source: &Source, id: &str) -> bool {
        self.calls().any(|call| &call.source == source && call.id == id)
    }

    fn enqueue(&mut self, call: Call, prompt: Prompt, defer: bool, now: Instant) -> Result<(), Call> {
        if self.waiting.len() >= WAITING_LIMIT {
            return Err(call);
        }
        let explicit = self.typing(now) || defer || self.shown.is_some() || !self.waiting.is_empty();
        self.waiting.push_back(Question { call, prompt, explicit });
        Ok(())
    }

    fn open(&mut self, explicit: bool, defer: bool, now: Instant) -> Option<Prompt> {
        let defer = defer || self.typing(now);
        let head = self.waiting.front_mut()?;
        head.explicit |= defer;
        if self.shown.is_some() || (!explicit && head.explicit) {
            return None;
        }
        let question = self.waiting.pop_front()?;
        self.shown = Some(Shown { call: Rc::new(question.call), reply: ReplyState::Editing });
        Some(question.prompt)
    }

    fn end(&mut self, source: &Source, id: &str) {
        let matches = |c: &Call| &c.source == source && c.id == id;
        self.waiting.retain(|q| !matches(&q.call));
        self.shown.take_if(|shown| matches(&shown.call));
    }

    fn reconcile(&mut self, source: Option<&Source>, allowed: bool, now: Instant) -> Vec<Call> {
        self.waiting.retain(|q| q.call.live(source, now));
        self.shown.take_if(|shown| !shown.call.live(source, now));
        if allowed {
            Vec::new()
        } else {
            // Revoking permission removes the question, but can't take back an answer already sent.
            self.shown
                .take()
                .filter(|shown| shown.reply != ReplyState::Submitting)
                .map(|shown| Rc::unwrap_or_clone(shown.call))
                .into_iter()
                .chain(self.waiting.drain(..).map(|q| q.call))
                .collect()
        }
    }

    fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.shown.is_none()
    }

    fn clear(&mut self) {
        self.waiting.clear();
        self.shown = None;
    }

    fn calls(&self) -> impl Iterator<Item = &Call> {
        self.shown.iter().map(|shown| shown.call.as_ref()).chain(self.waiting.iter().map(|q| &q.call))
    }

    fn deadline(&self) -> Option<Instant> {
        self.calls().filter_map(|c| c.deadline).min()
    }
}

pub(crate) fn enter_allowed(opened: Instant, now: Instant, held: bool) -> bool {
    !held && now.saturating_duration_since(opened) >= ENTER_GUARD
}

/// A window remembers refusals even when its workspace root is replaced.
#[derive(Default)]
pub(crate) struct QuestionNotices {
    refused: HashSet<String>,
    attachment_refusal: Option<Source>,
    settings_unreadable: bool,
    pub(crate) toast: Option<super::Toast>,
}

impl QuestionNotices {
    fn first_refusal(&mut self, endpoint: String, target: &GrantTarget, source: &Source) -> bool {
        if matches!(target, GrantTarget::Attachment) {
            // An unsaved host has no switch in Settings. Its new attachment needs its own grant control.
            self.attachment_refusal.replace(source.clone()).as_ref() != Some(source)
        } else {
            self.refused.insert(endpoint)
        }
    }
}

pub(crate) struct ScriptQuestions {
    workspace: gpui_kit::EntityId,
    queue: Queue,
    attachment_grant: Option<Source>,
    check: Option<(Instant, Task<()>)>,
    _shortcut: Subscription,
}

impl ScriptQuestions {
    pub(super) fn new(window: &Window, cx: &mut Context<Workspace>) -> Self {
        let window_id = window.window_handle().window_id();
        let workspace = cx.entity_id();
        // A focused field can bind the same chord as Open Palette. Give the chip's
        // shortcut a chance before the field's action, but let panes resolve key modes first.
        let listener = cx.listener(move |ws, event: &KeystrokeEvent, window, cx| {
            if window.window_handle().window_id() == window_id
                && !ws.surface.focus.is_focused(window)
                && event.input_preference == InputPreference::KeyBindings
                && window.root::<Workspace>().flatten().is_some_and(|root| root.entity_id() == workspace)
                && ws.question_shortcut(event, window, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        Self {
            workspace,
            queue: Queue::default(),
            attachment_grant: None,
            check: None,
            _shortcut: cx.intercept_keystrokes(listener),
        }
    }
}

impl Workspace {
    fn question_attachment(&self) -> Source {
        Source {
            workspace: self.script_questions.workspace,
            incarnation: self.incarnation(),
            connection: self.accepted_epoch(),
        }
    }

    fn question_source(&self) -> Option<Source> {
        (matches!(self.status(), Link::Up | Link::Restored(_)) && self.current_control(self.accepted_epoch()))
            .then(|| self.question_attachment())
    }

    /// An ambiguous saved address never inherits permission and is not an unlisted attachment.
    fn question_permission(&mut self, source: &Source) -> (bool, Option<GrantTarget>) {
        let settings = Settings::settings_path()
            .ok_or_else(|| "Could not locate the settings file".to_owned())
            .and_then(|path| Settings::load_from_path_checked(&path).map_err(|err| err.to_string()));
        let settings = match settings {
            Ok(settings) => {
                self.question_notices.settings_unreadable = false;
                settings
            }
            Err(err) => {
                self.script_questions.attachment_grant = None;
                if !std::mem::replace(&mut self.question_notices.settings_unreadable, true) {
                    self.question_notices.toast =
                        Some(super::Toast::message(format!("Could not read script question permissions: {err}"), true));
                }
                return (false, None);
            }
        };
        let Some(endpoint) = permission_endpoint(self.endpoint()) else {
            self.script_questions.attachment_grant = None;
            return (false, None);
        };
        if permission_endpoint(&self.local_server).as_ref() == Some(&endpoint) {
            return (settings.local_allow_script_questions, Some(GrantTarget::Local));
        }
        if let Some(host) = settings.script_question_host(self.endpoint()) {
            self.script_questions.attachment_grant = None;
            return (host.allow_script_questions, Some(GrantTarget::Saved(host.clone())));
        }
        let unlisted = self.started_via_cli_server
            && settings.remote_hosts.iter().all(|h| permission_endpoint(&h.address).as_ref() != Some(&endpoint));
        if !unlisted {
            self.script_questions.attachment_grant = None;
        }
        (
            unlisted && self.script_questions.attachment_grant.as_ref() == Some(source),
            unlisted.then_some(GrantTarget::Attachment),
        )
    }

    fn question_host_name(&self) -> String {
        use crate::{host_picker::redacted_endpoint_label, settings::same_question_address};

        let endpoint = permission_endpoint(self.endpoint());
        if endpoint.is_some() && permission_endpoint(&self.local_server) == endpoint {
            return "This Computer".into();
        }
        let saved = self.settings.script_question_host(self.endpoint());
        let redacted = redacted_endpoint_label(self.endpoint());
        if saved.is_some() || redacted.is_some() {
            let row =
                crate::sidebar_hosts::ordered_hosts(&self.local_server, self.endpoint(), &self.settings.remote_hosts)
                    .into_iter()
                    .find(|h| (saved.is_some() || h.is_current) && same_question_address(&h.address, self.endpoint()));
            if let Some(row) = row {
                return row.name;
            }
        }
        redacted.or_else(|| saved.map(|host| host.name.clone())).unwrap_or_else(|| self.endpoint().trim().to_owned())
    }

    fn defer_question(&self, window: &Window, cx: &Context<Self>) -> bool {
        // Rex can ask both connections. Keep the background copy queued rather
        // than opening a second card behind the window where the user is typing.
        (!window.is_window_active()
            && (self.is_quick_terminal() || crate::quick_terminal::active_on(self.endpoint(), cx)))
            || self.pane_drag_captures_pointer()
            || self.overlay_has_keys(window, cx)
            || (self.activity_sidebar && self.activity_focus.is_focused(window))
            || self.question_modal(window)
            || self.host_filter_menu
            || self.surface.menu.is_some()
            || self.tab_menu.as_ref().is_some_and(|menu| !menu.reveal.closing)
            || self.resume_card.is_some()
            || self.surface.copy.is_some()
            || self.leader.is_some()
            || self.surface.marked_text.is_some()
    }

    pub(crate) fn question_modal(&self, window: &Window) -> bool {
        window.has_active_prompt() || self.ssh_ask.is_some() || self.pending_terminal_link.is_some()
    }

    pub(super) fn blocks_palette_toggle(&self, window: &Window) -> bool {
        self.has_script_question_card() || self.question_modal(window)
    }

    pub(super) fn note_pane_key(&mut self) {
        self.script_questions.queue.last_key = Some(Instant::now());
    }

    pub(super) fn drop_script_questions(&mut self) {
        self.script_questions.queue.clear();
        self.script_questions.attachment_grant = None;
        self.script_questions.check = None;
        self.question_notices.toast.take_if(|toast| toast.question_grant.is_some());
    }

    pub(super) fn prompt_requested(
        &mut self,
        connection: u64,
        payload: &Value,
        received_at: Instant,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.question_source().filter(|source| source.connection == connection) else { return };
        let Some(id) = payload["call_id"].as_str() else { return };
        let now = Instant::now();
        self.reconcile_questions(now, false);
        if self.script_questions.queue.contains(&source, id) {
            return;
        }
        let deadline = payload["timeout_ms"].as_u64().and_then(|ms| received_at.checked_add(Duration::from_millis(ms)));
        let call = Call { source: source.clone(), id: id.to_owned(), deadline };
        if !call.live(Some(&source), now) {
            return;
        }
        let (allowed, target) = self.question_permission(&source);
        if !allowed {
            self.apply_question_permission(Some(&source), false, now);
            self.decline_question(call, REFUSED);
            if let Some(target) = target
                && let Some(endpoint) = permission_endpoint(self.endpoint())
                && self.question_notices.first_refusal(endpoint, &target, &source)
            {
                let name = self.question_host_name();
                self.question_notices.toast = Some(super::Toast {
                    question_grant: Some(Grant { source, target }),
                    ..super::Toast::message(format!("Allow questions from {name}"), false)
                });
            }
        } else {
            match Prompt::parse(payload) {
                Ok(prompt) => {
                    let defer = self.defer_question(window, cx);
                    if let Err(call) = self.script_questions.queue.enqueue(call, prompt, defer, now) {
                        self.decline_question(call, FULL);
                    }
                }
                Err(err) => self.decline_question(call, &err.why),
            }
        }
        self.schedule_question_check(cx);
        cx.notify();
    }

    pub(super) fn prompt_ended(&mut self, connection: u64, payload: &Value, cx: &mut Context<Self>) {
        let source = self.question_source().filter(|source| source.connection == connection);
        if let (Some(id), Some(source)) = (prompt::ended(payload), source) {
            self.script_questions.queue.end(&source, id);
            self.schedule_question_check(cx);
            cx.notify();
        }
    }

    pub(super) fn refresh_question_permission(&mut self, cx: &mut Context<Self>) {
        if self.script_questions.attachment_grant.is_some()
            && let Some(endpoint) = permission_endpoint(self.endpoint())
            && self.settings.remote_hosts.iter().any(|h| permission_endpoint(&h.address).as_ref() == Some(&endpoint))
        {
            self.script_questions.attachment_grant = None;
        }
        self.reconcile_questions(Instant::now(), true);
        self.schedule_question_check(cx);
    }

    fn reconcile_questions(&mut self, now: Instant, check_permission: bool) {
        if self.script_questions.queue.is_empty() {
            return;
        }
        let source = self.question_source();
        let allowed = !check_permission || source.as_ref().is_some_and(|s| self.question_permission(s).0);
        self.apply_question_permission(source.as_ref(), allowed, now);
    }

    fn apply_question_permission(&mut self, source: Option<&Source>, allowed: bool, now: Instant) {
        for call in self.script_questions.queue.reconcile(source, allowed, now) {
            self.decline_question(call, REFUSED);
        }
    }

    fn schedule_question_check(&mut self, cx: &mut Context<Self>) {
        if self.script_questions.queue.is_empty() {
            self.script_questions.check = None;
            return;
        }
        // A standalone Settings process cannot broadcast in this one. Poll only
        // while a question could still be answered, and wake earlier for expiry.
        let check_at = Instant::now() + PERMISSION_CHECK;
        let at = self.script_questions.queue.deadline().map_or(check_at, |deadline| deadline.min(check_at));
        if self.script_questions.check.as_ref().is_some_and(|(scheduled, _)| *scheduled <= at) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(at.saturating_duration_since(Instant::now())).await;
            let _ = this.update(cx, |ws, cx| {
                ws.script_questions.check = None;
                let pending = ws.script_questions.queue.waiting.len();
                let shown = ws.script_questions.queue.shown.is_some();
                ws.reconcile_questions(Instant::now(), true);
                ws.schedule_question_check(cx);
                if pending != ws.script_questions.queue.waiting.len()
                    || shown != ws.script_questions.queue.shown.is_some()
                {
                    cx.notify();
                }
            });
        });
        self.script_questions.check = Some((at, task));
    }

    pub(crate) fn settle_prompts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.reconcile_questions(now, false);
        if self.has_script_question_card() && self.script_questions.queue.shown.is_none() {
            self.dismiss_palette(window, cx);
        }
        let defer = !self.script_questions.queue.waiting.is_empty() && self.defer_question(window, cx);
        if let Some(prompt) = self.script_questions.queue.open(false, defer, now) {
            self.reconcile_questions(now, true);
            if self.script_questions.queue.shown.is_some() {
                self.show_script_question(prompt, self.question_host_name(), window, cx);
            }
        }
        self.schedule_question_check(cx);
    }

    pub(crate) fn open_waiting_question(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        self.reconcile_questions(now, true);
        if self.blocks_palette_toggle(window) {
            return true;
        }
        let Some(prompt) = self.script_questions.queue.open(true, false, now) else { return false };
        self.close_find(window, cx);
        self.close_resume_card(window, cx);
        self.close_switcher(window, cx);
        self.close_activity(window, cx);
        self.close_context_menu(cx);
        self.close_tab_menu(cx);
        self.settle_open(window, cx);
        self.show_script_question(prompt, self.question_host_name(), window, cx);
        self.schedule_question_check(cx);
        true
    }

    fn question_shortcut(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if (!self.has_waiting_question() && !self.has_script_question_card())
            || shortcut_with_physical(&ev.keystroke, crate::keys::current_physical(), &self.keys)
                != Some(Command::OpenPalette)
        {
            return false;
        }
        if gpui_linux::last_key_held() {
            return true;
        }
        self.forget_held_terminal_key();
        self.clear_key_repeat();
        self.open_waiting_question(window, cx)
    }

    pub(crate) fn has_waiting_question(&self) -> bool {
        !self.script_questions.queue.waiting.is_empty()
    }

    pub(crate) fn show_waiting_question(&self) -> bool {
        // Neither the chip nor the toolbar it holds open may move a drop target during capture.
        !self.pane_drag_captures_pointer() && self.has_waiting_question()
    }

    pub(crate) fn waiting_question_label(&self) -> Option<String> {
        if !self.show_waiting_question() {
            return None;
        }
        let n = self.script_questions.queue.waiting.len();
        let host = self.question_host_name();
        Some(if n == 1 { format!("Question from {host}") } else { format!("Question from {host} ({n})") })
    }

    pub(crate) fn script_question_submitting(&self) -> bool {
        self.script_questions.queue.shown.as_ref().is_some_and(|shown| shown.reply == ReplyState::Submitting)
    }

    pub(crate) fn script_question_reply_notice(&self) -> Option<(&'static str, bool)> {
        match self.script_questions.queue.shown.as_ref()?.reply {
            ReplyState::Editing => None,
            ReplyState::Submitting => Some(("Sending your answer…", false)),
            ReplyState::Rejected => Some(("Rex rejected your answer. Change it and submit again.", true)),
        }
    }

    pub(crate) fn answer_prompt(&mut self, answer: &Answer, cx: &mut Context<Self>) {
        self.reconcile_questions(Instant::now(), true);
        let ctl = self.installed_control().cloned();
        let Some(shown) =
            self.script_questions.queue.shown.as_mut().filter(|shown| shown.reply != ReplyState::Submitting)
        else {
            cx.notify();
            return;
        };
        let Some(ctl) = ctl else { return };
        shown.reply = ReplyState::Submitting;
        let call = shown.call.clone();
        // Component actions and IME commits can arrive before the next card frame.
        if let Some(p) = &self.palette {
            p.input.update(cx, |input, cx| input.set_disabled(true, cx));
        }
        // The action asking the question may be waiting at the head of the ordered queue.
        let response =
            ctl.request_on_connection(call.source.connection, "client.reply", prompt::reply(&call.id, answer));
        let answer = self.rt.spawn(response);
        cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or_else(|err| Err(err.into()));
            let _ = this.update(cx, |ws, cx| ws.question_reply_finished(&call, result, cx));
        })
        .detach();
        cx.notify();
    }

    fn question_reply_finished(&mut self, call: &Rc<Call>, result: anyhow::Result<Value>, cx: &mut Context<Self>) {
        if self.question_attachment() != call.source {
            return;
        }
        self.reconcile_questions(Instant::now(), true);
        let shown = &mut self.script_questions.queue.shown;
        let same = shown.as_ref().is_some_and(|shown| Rc::ptr_eq(&shown.call, call));
        let notice = match result {
            Ok(_) => None,
            Err(err) => Some(match rpc_error_code(&err) {
                Some("bad_request") => {
                    if let Some(shown) = shown.as_mut().filter(|_| same) {
                        shown.reply = ReplyState::Rejected;
                        if let Some(p) = &self.palette {
                            p.input.update(cx, |input, cx| input.set_disabled(false, cx));
                        }
                        cx.notify();
                        return;
                    }
                    "Rex rejected your answer. Ask the script to show the question again."
                }
                Some("not_found") => "That question ended. Ask the script to show it again.",
                _ if is_outcome_unknown(&err) => "Couldn't confirm your answer. Check what the script did.",
                _ => "Rex didn't accept your answer. Ask the script to show the question again.",
            }),
        };
        if same {
            *shown = None;
        }
        if let Some(notice) = notice {
            self.toast(notice, true);
        }
        self.schedule_question_check(cx);
        cx.notify();
    }

    pub(crate) fn cancel_shown_question(&mut self, cx: &mut Context<Self>) {
        self.answer_prompt(&Answer::Cancelled, cx);
        self.script_questions.queue.shown = None;
        self.schedule_question_check(cx);
    }

    fn decline_question(&self, call: Call, reason: &str) {
        let payload = call.decline(reason);
        self.send_question_reply(call, payload);
    }

    fn send_question_reply(&self, call: Call, payload: Value) {
        if call.live(Some(&self.question_attachment()), Instant::now())
            && let Some(ctl) = self.installed_control()
        {
            // The reader may reconnect before GPUI gets Back. Pin the write even if the attachment still matches.
            // Bypass the ordered lane: its head may be the script waiting for this answer.
            let response = ctl.request_on_connection(call.source.connection, "client.reply", payload);
            self.rt.spawn(async move {
                let _ = response.await;
            });
        }
    }

    pub(crate) fn grant_script_questions(&mut self, grant: &Grant, cx: &mut Context<Self>) {
        let shown = self.question_notices.toast.as_ref().and_then(|toast| toast.question_grant.as_ref());
        if shown != Some(grant) || self.question_source().as_ref() != Some(&grant.source) {
            return;
        }
        self.dismiss_toast(cx);
        let (_, current) = self.question_permission(&grant.source);
        match (&grant.target, current) {
            (GrantTarget::Attachment, Some(GrantTarget::Attachment)) => {
                self.script_questions.attachment_grant = Some(grant.source.clone());
            }
            (GrantTarget::Local, Some(GrantTarget::Local)) => self.save_question_grant(None, cx),
            (GrantTarget::Saved(old), Some(GrantTarget::Saved(new)))
                if old.id == new.id && old.home_key == new.home_key =>
            {
                self.save_question_grant(Some(old), cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn save_question_grant(&mut self, host: Option<&RemoteHost>, cx: &mut Context<Self>) {
        let result = Settings::settings_path()
            .ok_or_else(|| "Could not locate the settings file".to_owned())
            .and_then(|path| Settings::set_script_questions(&path, host, true));
        match result {
            Ok(saved) => {
                cx.defer(move |cx| crate::settings_window::publish_host_settings(saved, None, cx));
            }
            Err(err) => self.toast(err, true),
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{App, AppContext, Focusable};
    use serde_json::json;

    use super::*;
    use crate::workspace::tests::{
        TestPeer, test_workspace_root_at, with_test_clipboard_workspace_at, with_test_workspace, with_test_workspace_at,
    };

    #[::core::prelude::v1::test]
    fn reply_prepared_before_reconnect_is_not_written_on_the_new_socket() {
        use futures::StreamExt;
        use rex_core::control::Event;

        use crate::workspace::tests::{accept_test_peer, connect_test_peer};

        with_test_workspace(
            module_path!(),
            "reply_prepared_before_reconnect_is_not_written_on_the_new_socket",
            |workspace, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
                let (ctl, mut events, peer) = rt.block_on(connect_test_peer(&listener));
                workspace
                    .update(cx, |ws, _, _| {
                        crate::workspace::tests::mark_test_attached(ws);
                        crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                        ws.rt = rt.handle().clone();
                        let call =
                            Call { source: ws.question_source().unwrap(), id: "old-call".into(), deadline: None };

                        drop(peer);
                        let mut current = rt.block_on(async {
                            let next = accept_test_peer(&listener, true).await;
                            let connection = tokio::time::timeout(Duration::from_secs(2), async {
                                loop {
                                    if let Event::Back { connection, .. } = events.recv().await.unwrap() {
                                        break connection;
                                    }
                                }
                            })
                            .await
                            .unwrap();
                            assert_ne!(connection, call.source.connection);
                            next
                        });
                        // The socket has recovered, but the workspace has not processed Back yet.
                        let payload = prompt::reply(&call.id, &Answer::Cancelled);
                        ws.send_question_reply(call, payload);
                        ctl.send("fixture.after", Value::Null);
                        let request = rt
                            .block_on(async { tokio::time::timeout(Duration::from_secs(2), current.next()).await })
                            .unwrap()
                            .unwrap()
                            .unwrap()
                            .into_text()
                            .unwrap();
                        let request: Value = serde_json::from_str(&request).unwrap();
                        assert_eq!(request["method"], "fixture.after", "the old reply must never reach the new peer");
                    })
                    .unwrap();
            },
        );
    }

    type UnixPeer = tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>;

    fn unix_fixture(
        rt: &tokio::runtime::Runtime,
        listener: &tokio::net::UnixListener,
    ) -> (rex_core::control::Control, UnixPeer) {
        use crate::workspace::tests::accept_test_stream;
        use rex_core::control::Control;

        let socket = listener.local_addr().unwrap();
        let address = socket.as_pathname().unwrap().to_str().unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (control, peer) = tokio::join!(Control::connect(address), async {
                    accept_test_stream(listener.accept().await.unwrap().0, false).await
                });
                (control.unwrap().0, peer)
            })
            .await
            .expect("Unix control handshake")
        })
    }

    fn expect_reply(rt: &tokio::runtime::Runtime, peer: &mut UnixPeer, payload: Value) {
        use futures::StreamExt;

        let request = rt.block_on(async {
            let text = tokio::time::timeout(Duration::from_secs(2), peer.next())
                .await
                .expect("no reply reached the fixture")
                .unwrap()
                .unwrap()
                .into_text()
                .unwrap();
            serde_json::from_str::<Value>(&text).unwrap()
        });
        assert_eq!(request["method"], "client.reply");
        assert_eq!(request["payload"], payload);
    }

    fn write_hosts(hosts: Value) -> std::path::PathBuf {
        let path = Settings::settings_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, json!({"script_questions_version": 1, "remote_hosts": hosts}).to_string()).unwrap();
        path
    }

    #[::core::prelude::v1::test]
    fn unix_question_surfaces_share_the_sidebar_label_without_sharing_grants() {
        use crate::sidebar_hosts::ordered_hosts;

        with_test_workspace(
            module_path!(),
            "unix_question_surfaces_share_the_sidebar_label_without_sharing_grants",
            |workspace, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                for suffix in ["?marker=private", "#marker"] {
                    // Only the deliberate suffix should affect endpoint redaction.
                    let dir = crate::test_socket::private_tempdir_in(std::path::Path::new("/var/tmp"));
                    let plain = dir.path().join("fixture.sock");
                    let socket = dir.path().join(format!("fixture.sock{suffix}"));
                    let file = write_hosts(json!([{"id": "plain", "name": plain, "address": plain}]));
                    let before = std::fs::read(&file).unwrap();
                    let (suffixed, unsuffixed) = {
                        let _guard = rt.enter();
                        let bind = |path| tokio::net::UnixListener::bind(path).unwrap();
                        (bind(&socket), bind(&plain))
                    };
                    let (ctl, mut first_peer) = unix_fixture(&rt, &suffixed);
                    let attach = |ws: &mut Workspace, ctl: rex_core::control::Control| {
                        let connection = ctl.connection();
                        crate::workspace::tests::bootstrap_test_control(ws, ctl, connection);
                    };
                    let ask = |ws: &mut Workspace, id, window: &Window, cx: &mut Context<Workspace>| {
                        let payload = json!({"call_id": id, "prompt": {"kind": "input", "title": "Fixture"}});
                        ws.prompt_requested(ws.accepted_epoch(), &payload, Instant::now(), window, cx);
                    };
                    let replace = |address: &std::path::Path, cx: &mut App| {
                        workspace
                            .update(cx, |ws, window, cx| {
                                let local = ws.local_server.clone();
                                window.replace_root(cx, |window, cx| {
                                    let mut ws =
                                        test_workspace_root_at(rt.handle(), address.to_str().unwrap(), window, cx);
                                    ws.local_server = local;
                                    ws.settings = Settings::load_from_path(&file);
                                    ws.started_via_cli_server = true;
                                    crate::workspace::tests::mark_test_attached(&mut ws);
                                    ws
                                });
                            })
                            .unwrap();
                    };
                    replace(&socket, cx);
                    workspace
                        .update(cx, |ws, window, cx| {
                            attach(ws, ctl);
                            let row = ordered_hosts(&ws.local_server, ws.endpoint(), &ws.settings.remote_hosts)
                                .into_iter()
                                .find(|row| row.is_current)
                                .unwrap();
                            assert_eq!(row.name, format!("{} (2)", plain.display()));
                            ask(ws, "first", window, cx);
                            expect_reply(&rt, &mut first_peer, prompt::decline("first", REFUSED));
                            let notice = ws.question_notices.toast.as_ref().unwrap();
                            assert_eq!(notice.text.as_ref(), format!("Allow questions from {}", row.name));
                            let grant = notice.question_grant.clone().unwrap();
                            assert_eq!(grant.target, GrantTarget::Attachment);
                            ws.grant_script_questions(&grant, cx);
                            assert!(ws.script_questions.queue.is_empty());

                            ws.note_pane_key();
                            ask(ws, "later", window, cx);
                            ws.settle_prompts(window, cx);
                            assert!(!ws.has_script_question_card());
                            assert_eq!(ws.waiting_question_label().unwrap(), format!("Question from {}", row.name));
                            assert!(ws.open_waiting_question(window, cx));
                            assert_eq!(
                                ws.palette.as_ref().unwrap().test_section().unwrap().as_ref(),
                                format!("From {}", row.name),
                            );
                            ws.dismiss_palette(window, cx);
                            expect_reply(&rt, &mut first_peer, prompt::reply("later", &Answer::Cancelled));
                        })
                        .unwrap();
                    for (id, address, listener) in
                        [("new-attachment", &socket, &suffixed), ("unsuffixed", &plain, &unsuffixed)]
                    {
                        let (ctl, mut peer) = unix_fixture(&rt, listener);
                        if address != &socket {
                            replace(address, cx);
                        }
                        workspace
                            .update(cx, |ws, window, cx| {
                                attach(ws, ctl);
                                ask(ws, id, window, cx);
                                expect_reply(&rt, &mut peer, prompt::decline(id, REFUSED));
                                assert!(ws.script_questions.queue.is_empty());
                            })
                            .unwrap();
                    }
                    assert_eq!(std::fs::read(&file).unwrap(), before);
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_presenter_does_not_take_a_second_script_question() {
        with_test_workspace_at(
            module_path!(),
            "a_presenter_does_not_take_a_second_script_question",
            "/lab/question.sock",
            |owner, cx| {
                use futures::StreamExt;
                let path = write_hosts(json!([]));
                std::fs::write(
                    &path,
                    json!({"script_questions_version":1,"local_allow_script_questions":true}).to_string(),
                )
                .unwrap();
                let (rt, mut peer, presenter) = owner
                    .update(cx, |ws, _, cx| {
                        use crate::workspace::tests::bootstrap_test_terminal_peer;
                        let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                        (rt, peer, ws.open_test_presenter("w1", cx))
                    })
                    .unwrap();
                presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
                owner
                    .update(cx, |ws, window, cx| {
                        let request = json!({"call_id":"question", "prompt":{"kind":"input", "title":"Lab question"}});
                        for _ in 0..2 {
                            ws.prompt_requested(ws.accepted_epoch(), &request, Instant::now(), window, cx);
                        }
                        assert_eq!(ws.script_questions.queue.waiting.len(), 1);
                        assert!(ws.open_waiting_question(window, cx));
                        ws.answer_prompt(&Answer::Cancelled, cx);
                        ws.answer_prompt(&Answer::Cancelled, cx);
                    })
                    .unwrap();
                let frame = rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap()
                });
                let wire: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                assert_eq!(wire["method"], "client.reply");
                assert_eq!(wire["payload"], prompt::reply("question", &Answer::Cancelled));
                assert!(
                    rt.block_on(async { tokio::time::timeout(Duration::from_millis(150), peer.next()).await }).is_err()
                );
            },
        );
    }

    fn allow_local_questions() {
        let path = write_hosts(json!([]));
        std::fs::write(path, json!({"script_questions_version":1,"local_allow_script_questions":true}).to_string())
            .unwrap();
    }

    fn show_question(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        show_prompt(ws, json!({"kind":"input", "title":"Lab question"}), window, cx);
    }

    fn show_prompt(ws: &mut Workspace, prompt: Value, window: &mut Window, cx: &mut Context<Workspace>) {
        let request = json!({"call_id":"question", "prompt": prompt});
        ws.prompt_requested(ws.accepted_epoch(), &request, Instant::now(), window, cx);
        assert!(ws.open_waiting_question(window, cx));
    }

    fn type_keys(owner: gpui_kit::WindowHandle<Workspace>, app: &mut gpui_kit::TestApp, keys: &[&'static str]) {
        app.update(|cx| {
            cx.update_window(owner.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                for key in keys {
                    window.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
                }
            })
            .unwrap();
        });
    }

    async fn receive_answer(peer: &mut TestPeer, text: &str) -> Value {
        receive_question_reply(peer, &Answer::Text(text.into())).await
    }

    async fn receive_question_reply(peer: &mut TestPeer, answer: &Answer) -> Value {
        use futures::StreamExt;
        let frame = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
        let wire: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(wire["method"], "client.reply");
        assert_eq!(wire["payload"], prompt::reply("question", answer));
        wire["id"].clone()
    }

    async fn reply_result(peer: &mut TestPeer, id: Value, code: Option<&str>) {
        use futures::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        let mut result = json!({"type":"response","id":id,"seq":0,"payload":{}});
        if let Some(code) = code {
            result["error"] = json!({"code":code,"message":"fixture-only detail"});
        }
        peer.send(Message::text(result.to_string())).await.unwrap();
    }

    fn settle_reply(
        rt: &tokio::runtime::Runtime,
        app: &mut gpui_kit::TestApp,
        owner: gpui_kit::WindowHandle<Workspace>,
        settled: impl Fn(&Workspace) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
            app.run_until_parked();
            if app.update(|cx| settled(owner.read(cx).unwrap())) {
                return;
            }
            assert!(Instant::now() < deadline, "the answer never settled");
        }
    }

    #[::core::prelude::v1::test]
    fn rejected_answer_keeps_the_same_question_editable() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "rejected_answer_keeps_the_same_question_editable",
            "/lab/question.sock",
            |owner, app| {
                use futures::StreamExt;
                allow_local_questions();
                let (rt, mut peer, field) = app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                            show_question(ws, window, cx);
                            let field = ws.palette.as_ref().unwrap().input.clone();
                            field.update(cx, |input, cx| input.set_value("invalid", window, cx));
                            ws.answer_prompt(&Answer::Text("invalid".into()), cx);
                            ws.answer_prompt(&Answer::Text("extra".into()), cx);
                            ws.dismiss_palette(window, cx);
                            assert!(ws.has_script_question_card());
                            (rt, peer, field.entity_id())
                        })
                        .unwrap()
                });
                rt.block_on(async {
                    let id = receive_answer(&mut peer, "invalid").await;
                    assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
                    reply_result(&mut peer, id, Some("bad_request")).await;
                });
                settle_reply(&rt, app, owner, |ws| ws.script_question_reply_notice().is_some_and(|(_, danger)| danger));
                app.update(|cx| {
                    owner
                        .update(cx, |ws, _, cx| {
                            let p = ws.palette.as_ref().unwrap();
                            assert_eq!(p.input.entity_id(), field);
                            assert_eq!(p.query(cx), "invalid");
                            ws.answer_prompt(&Answer::Text("Lab Beta".into()), cx);
                        })
                        .unwrap()
                });
                rt.block_on(async {
                    let id = receive_answer(&mut peer, "Lab Beta").await;
                    reply_result(&mut peer, id, None).await;
                });
                settle_reply(&rt, app, owner, |ws| ws.script_questions.queue.shown.is_none());
                app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            ws.settle_prompts(window, cx);
                            assert!(!ws.has_script_question_card());
                        })
                        .unwrap()
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_delayed_success_keeps_the_submitted_answer_and_selection_visible() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "a_delayed_success_keeps_the_submitted_answer_and_selection_visible",
            "/lab/question.sock",
            |owner, app| {
                use futures::StreamExt;
                allow_local_questions();
                let (rt, mut peer) = app.update(|cx| {
                    crate::workspace::bind_keys(cx);
                    owner
                        .update(cx, |ws, window, cx| {
                            let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                            let prompt = json!({"kind":"pick", "title":"Lab question", "value":"Lab",
                                "items":[{"id":"one","title":"Lab One"}, {"id":"two","title":"Lab Two"}]});
                            show_prompt(ws, prompt, window, cx);
                            (rt, peer)
                        })
                        .unwrap()
                });
                type_keys(owner, app, &["tab"]);
                app.update(|cx| assert_eq!(owner.read(cx).unwrap().palette.as_ref().unwrap().selected, 1));
                type_keys(owner, app, &["shift-tab"]);
                let answer = Answer::Ids(vec!["one".into()]);
                app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            let p = ws.palette.as_ref().unwrap();
                            assert_eq!(p.selected, 0);
                            assert_eq!(p.chosen(), Some(crate::palette::Action::Answer(answer.clone())));
                            ws.palette_accept(window, cx);
                            ws.run_pending(window, cx);
                        })
                        .unwrap()
                });
                let id = rt.block_on(receive_question_reply(&mut peer, &answer));
                let selection = app.update(|cx| {
                    let p = owner.read(cx).unwrap().palette.as_ref().unwrap();
                    p.input.read(cx).selected_range()
                });
                app.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("Lab Beta".into())));
                for key in [
                    "tab",
                    "shift-tab",
                    "up",
                    "down",
                    "home",
                    "end",
                    "left",
                    "shift-left",
                    "ctrl-a",
                    "ctrl-v",
                    "d",
                    "enter",
                ] {
                    type_keys(owner, app, &[key]);
                    app.update(|cx| {
                        let p = owner.read(cx).unwrap().palette.as_ref().unwrap();
                        assert_eq!(p.selected, 0, "highlight after {key}");
                        assert_eq!(p.query(cx), "Lab", "text after {key}");
                        assert_eq!(p.input.read(cx).selected_range(), selection, "text selection after {key}");
                    });
                }
                rt.block_on(async {
                    assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
                    reply_result(&mut peer, id, None).await;
                });
                settle_reply(&rt, app, owner, |ws| ws.script_questions.queue.shown.is_none());
                app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            ws.settle_prompts(window, cx);
                            assert!(!ws.has_script_question_card());
                        })
                        .unwrap();
                });
            },
        );
    }

    fn check_question_focus_during_reply(test: &'static str, command: Command, layout: crate::settings::ToolbarLayout) {
        with_test_clipboard_workspace_at(module_path!(), test, "/lab/question.sock", move |owner, app| {
            allow_local_questions();
            let (rt, mut peer, field) = app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                        ws.settings.toolbar_layout = layout;
                        if command == Command::FocusTabFilter {
                            ws.sidebar_open = false;
                        }
                        if command == Command::Find {
                            let terminal = ghostty_vt::terminal::Terminal::new(Default::default()).unwrap();
                            let pane = rex_core::pane::Pane::for_terminal(terminal).unwrap();
                            crate::workspace::tests::install_test_mirror(ws, "b1", pane);
                            assert_eq!(ws.main_focused_block(), Some("b1"));
                            assert!(ws.terminals.contains("b1"));
                        }
                        show_question(ws, window, cx);
                        let field = ws.palette.as_ref().unwrap().input.clone();
                        field.update(cx, |input, cx| input.set_value("invalid", window, cx));
                        ws.answer_prompt(&Answer::Text("invalid".into()), cx);
                        (rt, peer, field)
                    })
                    .unwrap()
            });
            let id = rt.block_on(receive_answer(&mut peer, "invalid"));
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let sidebar_was_open = ws.sidebar_open;
                        ws.command_in(command, window, cx);
                        assert!(field.read(cx).focus_handle(cx).is_focused(window));
                        assert_eq!(ws.sidebar_open, sidebar_was_open);
                        assert!(!ws.activity_open());
                        assert!(!ws.switcher_is_open());
                        assert!(!ws.sidebar_state.filter_focused);
                        assert!(ws.stage_rename().is_none());
                        assert!(ws.surface.find.is_none());
                    })
                    .unwrap();
            });
            rt.block_on(reply_result(&mut peer, id, Some("bad_request")));
            settle_reply(&rt, app, owner, |ws| ws.script_question_reply_notice().is_some_and(|(_, danger)| danger));
            type_keys(owner, app, &["ctrl-a", "x"]);
            app.update(|cx| assert_eq!(field.read(cx).value().as_ref(), "x"));
        });
    }

    #[::core::prelude::v1::test]
    fn activity_does_not_take_focus_from_a_sending_question() {
        use crate::settings::ToolbarLayout;
        for layout in [ToolbarLayout::Above, ToolbarLayout::Left] {
            check_question_focus_during_reply(
                "activity_does_not_take_focus_from_a_sending_question",
                Command::ViewActivity,
                layout,
            );
        }
    }

    #[::core::prelude::v1::test]
    fn session_switcher_does_not_take_focus_from_a_sending_question() {
        check_question_focus_during_reply(
            "session_switcher_does_not_take_focus_from_a_sending_question",
            Command::OpenSessions,
            crate::settings::ToolbarLayout::Above,
        );
    }

    #[::core::prelude::v1::test]
    fn sidebar_filter_does_not_take_focus_from_a_sending_question() {
        check_question_focus_during_reply(
            "sidebar_filter_does_not_take_focus_from_a_sending_question",
            Command::FocusTabFilter,
            crate::settings::ToolbarLayout::Left,
        );
    }

    #[::core::prelude::v1::test]
    fn inline_rename_does_not_take_focus_from_a_sending_question() {
        check_question_focus_during_reply(
            "inline_rename_does_not_take_focus_from_a_sending_question",
            Command::RenameSession,
            crate::settings::ToolbarLayout::Left,
        );
    }

    #[::core::prelude::v1::test]
    fn find_does_not_take_focus_from_a_sending_question() {
        check_question_focus_during_reply(
            "find_does_not_take_focus_from_a_sending_question",
            Command::Find,
            crate::settings::ToolbarLayout::Above,
        );
    }

    #[::core::prelude::v1::test]
    fn late_answer_cannot_close_a_replacement_question() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "late_answer_cannot_close_a_replacement_question",
            "/lab/question.sock",
            |owner, app| {
                allow_local_questions();
                let (rt, mut peer) = app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            let (rt, _, peer) = crate::workspace::tests::bootstrap_test_terminal_peer(ws);
                            show_question(ws, window, cx);
                            ws.answer_prompt(&Answer::Text("late".into()), cx);
                            ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":"question"}), cx);
                            ws.settle_prompts(window, cx);
                            show_question(ws, window, cx);
                            (rt, peer)
                        })
                        .unwrap()
                });
                rt.block_on(async {
                    let id = receive_answer(&mut peer, "late").await;
                    reply_result(&mut peer, id, Some("not_found")).await;
                });
                settle_reply(&rt, app, owner, |ws| {
                    ws.toast.as_ref().is_some_and(|t| t.text.starts_with("That question ended"))
                });
                app.update(|cx| {
                    let ws = owner.read(cx).unwrap();
                    assert!(ws.has_script_question_card());
                    assert!(ws.script_question_reply_notice().is_none());
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn an_unanswered_reply_is_not_sent_again() {
        with_test_clipboard_workspace_at(
            module_path!(),
            "an_unanswered_reply_is_not_sent_again",
            "/lab/question.sock",
            |owner, app| {
                use futures::StreamExt;
                allow_local_questions();
                let (rt, mut peer) = app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            let (rt, peer) =
                                crate::workspace::tests::install_test_terminal_peer_with_short_reply_deadline(ws);
                            show_question(ws, window, cx);
                            ws.answer_prompt(&Answer::Text("unanswered".into()), cx);
                            (rt, peer)
                        })
                        .unwrap()
                });
                rt.block_on(receive_answer(&mut peer, "unanswered"));
                settle_reply(&rt, app, owner, |ws| {
                    ws.toast.as_ref().is_some_and(|t| t.text.starts_with("Couldn't confirm your answer"))
                });
                app.update(|cx| {
                    owner
                        .update(cx, |ws, window, cx| {
                            ws.settle_prompts(window, cx);
                            assert!(!ws.has_script_question_card());
                            ws.answer_prompt(&Answer::Text("unanswered".into()), cx);
                        })
                        .unwrap()
                });
                rt.block_on(async {
                    assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn question_labels_preserve_names_and_never_resolve_an_ambiguous_grant() {
        with_test_workspace(
            module_path!(),
            "question_labels_preserve_names_and_never_resolve_an_ambiguous_grant",
            |workspace, cx| {
                let file = write_hosts(json!([
                    {"id": "first", "name": "Build", "address": "build.test"},
                    {"id": "second", "name": "Build", "address": "other.test"},
                    {"id": "paused", "name": "Paused", "address": "/lab/paused.sock#marker", "paused": true},
                    {"id": "collision", "name": "/lab/fixture.sock", "address": "/lab/fixture.sock"},
                    {"id": "alias-a", "name": "A", "address": "/lab/fixture.sock#marker"},
                    {"id": "alias-b", "name": "B", "address": "unix:///lab/fixture.sock#marker"},
                ]));
                let (rt, local) = workspace.update(cx, |ws, _, _| (ws.rt.clone(), ws.local_server.clone())).unwrap();
                for (address, name) in [
                    (local.as_str(), "This Computer"),
                    ("wss://BUILD.TEST:443/", "Build"),
                    ("other.test", "Build (2)"),
                    ("plain.test", "plain.test"),
                    ("/lab/paused.sock#marker", "/lab/paused.sock"),
                    ("/lab/fixture.sock#marker", "/lab/fixture.sock (2)"),
                ] {
                    workspace
                        .update(cx, |_, window, cx| {
                            window.replace_root(cx, |window, cx| {
                                let mut ws = test_workspace_root_at(&rt, address, window, cx);
                                ws.local_server = local.clone();
                                ws.settings = Settings::load_from_path(&file);
                                ws.started_via_cli_server = true;
                                ws
                            });
                        })
                        .unwrap();
                    workspace.update(cx, |ws, _, _| assert_eq!(ws.question_host_name(), name)).unwrap();
                }
                workspace
                    .update(cx, |ws, _, _| {
                        let source = ws.question_attachment();
                        assert_eq!(ws.question_permission(&source), (false, None));
                    })
                    .unwrap();
            },
        );
    }

    fn source(incarnation: u64, connection: u64) -> Source {
        Source { workspace: 1.into(), incarnation, connection }
    }

    #[test]
    fn a_new_unsaved_attachment_gets_its_own_grant_control() {
        let mut notices = QuestionNotices::default();
        let mut refuse = |target: &GrantTarget, endpoint: &str, source: &Source| {
            notices.first_refusal(endpoint.to_owned(), target, source)
        };
        let first = source(1, 1);
        let next = source(1, 2);
        assert!(refuse(&GrantTarget::Attachment, "unsaved", &first));
        assert!(!refuse(&GrantTarget::Attachment, "unsaved", &first));
        assert!(refuse(&GrantTarget::Attachment, "unsaved", &next));
        assert!(refuse(&GrantTarget::Local, "local", &first));
        assert!(!refuse(&GrantTarget::Local, "local", &next));
    }

    fn add(q: &mut Queue, s: &Source, id: &str, overlay: bool, now: Instant) -> Result<(), Call> {
        let prompt = Prompt::parse(&json!({"call_id": id, "prompt": {"kind": "input"}})).unwrap();
        q.enqueue(Call { source: s.clone(), id: id.into(), deadline: None }, prompt, overlay, now)
    }

    #[test]
    fn a_pane_key_defers_at_999_ms_but_not_1000_and_waiting_does_not_steal_focus_later() {
        let start = Instant::now();
        let s = source(1, 1);
        let at = |ms| start + Duration::from_millis(ms);
        for (ms, opens) in [(999, false), (1000, true)] {
            let mut q = Queue { last_key: Some(start), ..Queue::default() };
            add(&mut q, &s, "ask", false, at(ms)).unwrap();
            // Rendering after inactivity doesn't undo the choice made at receipt.
            assert_eq!(q.open(false, false, at(1100)).is_some(), opens);
            if !opens {
                assert_eq!(q.open(true, false, at(1100)).unwrap().call_id, "ask");
            }
        }
        let mut q = Queue::default();
        add(&mut q, &s, "idle", false, start).unwrap();
        assert!(q.open(false, false, start).is_some());
    }

    #[test]
    fn overlays_and_pane_keys_are_also_checked_just_before_display() {
        let start = Instant::now();
        let s = source(1, 1);
        for (overlay_at_receipt, overlay_at_draw, key_between) in
            [(true, false, false), (false, true, false), (false, false, true)]
        {
            let mut q = Queue::default();
            add(&mut q, &s, "ask", overlay_at_receipt, start).unwrap();
            q.last_key = key_between.then_some(start);
            assert!(q.open(false, overlay_at_draw, start).is_none());
            assert!(q.open(false, false, start + Duration::from_secs(5)).is_none());
            assert!(q.open(true, false, start).is_some());
        }
    }

    #[test]
    fn fifteen_more_follow_the_head_and_a_seventeenth_waiting_call_is_refused() {
        let now = Instant::now();
        let s = source(1, 1);
        let mut q = Queue::default();
        add(&mut q, &s, "shown", false, now).unwrap();
        q.open(false, false, now).unwrap();
        for i in 0..WAITING_LIMIT {
            add(&mut q, &s, &i.to_string(), false, now).unwrap();
        }
        let excess = add(&mut q, &s, "excess", false, now).unwrap_err();
        assert_eq!(
            excess.decline(FULL),
            json!({"call_id":"excess", "error":{
                "code":"not_supported", "message":"too many questions are waiting in this window"
            }})
        );
        assert!(!q.contains(&s, "excess"));
        assert!(q.open(true, false, now).is_none(), "do not interrupt the displayed question");
        q.end(&s, "shown");
        for i in 0..WAITING_LIMIT {
            assert!(q.open(false, false, now).is_none(), "an earlier question was waiting at receipt");
            let answered = q.open(true, false, now).unwrap();
            assert_eq!(answered.call_id, i.to_string());
            assert_eq!(q.shown.take().unwrap().call.id, answered.call_id);
            assert!(q.shown.take().is_none(), "close has no second reply to send");
        }
        assert!(q.open(true, false, now).is_none());
    }

    #[test]
    fn withdrawal_and_expiry_remove_only_the_matching_call_without_a_reply() {
        let now = Instant::now();
        let s = source(1, 1);
        let mut q = Queue::default();
        for id in ["first", "shown", "middle", "expired", "last"] {
            add(&mut q, &s, id, false, now).unwrap();
        }
        q.end(&s, "first");
        q.end(&s, "middle");
        assert_eq!(q.open(true, false, now).unwrap().call_id, "shown");
        q.end(&s, "shown");
        assert!(q.shown.is_none());
        let deadline = now + Duration::from_millis(2);
        q.waiting.front_mut().unwrap().call.deadline = Some(deadline);
        assert_eq!(q.deadline(), Some(deadline));
        assert!(q.reconcile(Some(&s), true, deadline).is_empty());
        assert_eq!(q.deadline(), None);
        assert_eq!(q.open(true, false, deadline).unwrap().call_id, "last");
    }

    #[test]
    fn revocation_does_not_decline_a_question_with_an_answer_in_flight() {
        let now = Instant::now();
        let s = source(1, 1);
        let mut q = Queue::default();
        add(&mut q, &s, "answering", false, now).unwrap();
        q.open(false, false, now).unwrap();
        q.shown.as_mut().unwrap().reply = ReplyState::Submitting;
        add(&mut q, &s, "waiting", false, now).unwrap();
        let declined = q.reconcile(Some(&s), false, now);
        assert_eq!(declined.iter().map(|call| call.id.as_str()).collect::<Vec<_>>(), ["waiting"]);
        assert!(q.is_empty());
    }

    #[test]
    fn revocation_drains_live_calls_once_but_never_replies_on_a_new_connection() {
        let now = Instant::now();
        let old = source(1, 1);
        let new = source(1, 2);
        let other = source(2, 2);
        let mut q = Queue::default();
        add(&mut q, &old, "same-id", false, now).unwrap();
        q.open(false, false, now).unwrap();
        add(&mut q, &old, "waiting", false, now).unwrap();
        assert!(q.reconcile(Some(&new), false, now).is_empty());
        add(&mut q, &new, "same-id", false, now).unwrap();
        q.end(&old, "same-id");
        q.end(&other, "same-id");
        assert_eq!(q.open(false, false, now).unwrap().call_id, "same-id");
        add(&mut q, &new, "waiting", false, now).unwrap();
        let declined = q.reconcile(Some(&new), false, now);
        assert_eq!(declined.len(), 2);
        assert_eq!(
            declined[0].decline(REFUSED),
            json!({"call_id":"same-id", "error":{
                "code":"not_supported", "message":"script questions are not allowed from this host"
            }})
        );
        assert_eq!(declined[1].id, "waiting");
        assert!(q.reconcile(Some(&new), false, now).is_empty());
        assert!(q.shown.is_none());
    }
}
