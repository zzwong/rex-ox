//! Script questions belong to the host and control connection that delivered them.

use std::{
    collections::{HashSet, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{Context, Focusable, InputPreference, KeystrokeEvent, Subscription, Task, Window};
use rex_core::{
    control::{is_outcome_unknown, rpc_error_code},
    prompt::{self, Answer, Prompt},
    server::permission_endpoint,
};
use serde_json::Value;

use super::{Command, Link, SurfaceKey, Workspace, shortcut_with_physical};
use crate::{
    history::Location,
    settings::{RemoteHost, Settings},
};

mod placement;

const WAITING_LIMIT: usize = 16;
pub(super) const TYPING_WINDOW: Duration = Duration::from_secs(1);
const QUESTION_PAUSE: Duration = Duration::from_millis(500);
const ENDED: &str =
    "The question ended. Keys weren’t sent to the pane. Click or pause for half a second to resume typing.";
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
    surface: SurfaceKey,
    pane: Option<prompt::AskingPane>,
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
    withdrawn: Option<SurfaceKey>,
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

    fn open_on(&mut self, surface: SurfaceKey, explicit: bool, defer: bool, now: Instant) -> Option<Prompt> {
        let defer = defer || self.typing(now);
        let head = self.waiting.front_mut()?;
        head.explicit |= defer;
        if self.shown.is_some() || (!explicit && head.explicit) {
            return None;
        }
        let question = self.waiting.pop_front()?;
        self.withdrawn = None;
        self.shown = Some(Shown {
            surface,
            pane: question.prompt.pane.clone(),
            call: Rc::new(question.call),
            reply: ReplyState::Editing,
        });
        Some(question.prompt)
    }

    fn end(&mut self, source: &Source, id: &str) {
        let matches = |c: &Call| &c.source == source && c.id == id;
        self.waiting.retain(|q| !matches(&q.call));
        if self.shown.as_ref().is_some_and(|shown| matches(&shown.call)) {
            self.withdraw();
        }
    }

    // Only an external dismissal can surprise someone still typing an answer.
    fn withdraw(&mut self) -> Option<Call> {
        let shown = self.shown.take().filter(|shown| shown.reply != ReplyState::Submitting)?;
        self.withdrawn = Some(shown.surface);
        Some(Rc::unwrap_or_clone(shown.call))
    }

    fn reconcile(&mut self, source: Option<&Source>, allowed: bool, now: Instant) -> Vec<Call> {
        self.waiting.retain(|q| q.call.live(source, now));
        if self.shown.as_ref().is_some_and(|shown| !shown.call.live(source, now)) {
            self.withdraw();
        }
        if allowed {
            Vec::new()
        } else {
            // Revoking permission removes the question, but can't take back an answer already sent.
            self.withdraw().into_iter().chain(self.waiting.drain(..).map(|q| q.call)).collect()
        }
    }

    fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.shown.is_none()
    }

    fn clear(&mut self) {
        self.waiting.clear();
        self.withdraw();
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

pub(super) struct QuestionPause {
    target: Location,
    last: Instant,
}

impl Workspace {
    fn question_fallback(&self) -> Option<Location> {
        let block = match self.surface.key {
            SurfaceKey::Main => self.chosen_pane()?,
            SurfaceKey::Presenter(token) => self.presenter_input_block(token)?,
        };
        Some(Location::new(self.shown_id(), self.stage_tab()?.id()?, block))
    }

    pub(crate) fn end_question_pause(&mut self) {
        self.script_questions.queue.withdrawn.take_if(|key| *key == self.surface.key);
        self.surface.question_pause = None;
    }

    fn paused_pane(&mut self, window: &Window, now: Instant) -> Option<&mut QuestionPause> {
        let mut pause = self.surface.question_pause.take()?;
        if now.saturating_duration_since(pause.last) >= QUESTION_PAUSE
            || !window.is_window_active()
            || !self.surface.focus.is_focused(window)
            || self.shown_id() != pause.target.session
        {
            return None;
        }
        let target = self.question_fallback()?;
        // Rex can withdraw the question before the view that removes its pane arrives.
        if target != pause.target && self.snapshot().block(&pause.target.pane).is_some() {
            return None;
        }
        pause.target = target;
        Some(self.surface.question_pause.insert(pause))
    }

    pub(super) fn swallow_question_input(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let Some(pause) = self.paused_pane(window, now) else { return false };
        pause.last = now;
        match self.surface.key {
            SurfaceKey::Main => {
                // The first repeat of a discarded press can arrive after the pause expires.
                self.clear_key_repeat();
                self.toast_wrapped(ENDED, false);
            }
            SurfaceKey::Presenter(_) => self.surface.pane_window_notice = Some(ENDED),
        }
        cx.notify();
        true
    }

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

    pub(super) fn note_server_action_key(&mut self) {
        // Only typing after the shortcut should defer a question the action asks.
        self.script_questions.queue.last_key = None;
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
                Ok(mut prompt) => {
                    let revision = self.current_control_revision().unwrap_or_default();
                    prompt.pane = prompt::AskingPane::from_event(payload, revision);
                    let defer = match self.asking_surface(&prompt) {
                        Some(key) if self.asking_pane_unfocused(&prompt, key) => true,
                        Some(SurfaceKey::Main) => {
                            self.defer_question(window, cx)
                                || (prompt.pane.is_some() && !self.surface.focus.is_focused(window))
                        }
                        Some(SurfaceKey::Presenter(_)) => false,
                        None => true,
                    };
                    if let Err(call) = self.script_questions.queue.enqueue(call, prompt, defer, now) {
                        let payload = prompt::decline_busy(&call.id, revision, FULL);
                        self.send_question_reply(call, payload);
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
        self.settle_surface_question(false, window, cx);
    }

    pub(super) fn settle_surface_question(&mut self, typing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.reconcile_questions(now, false);
        if self.has_script_question_card() && !self.question_on(self.surface.key) {
            let withdrawn = self.script_questions.queue.withdrawn.take_if(|key| *key == self.surface.key);
            let editing = self.palette.as_ref().is_some_and(|p| p.input.read(cx).focus_handle(cx).is_focused(window));
            self.dismiss_palette(window, cx);
            if withdrawn.is_some()
                && editing
                && let Some(target) = self.question_fallback()
            {
                self.surface.question_pause = Some(QuestionPause { target, last: now });
            }
        }
        // A change of target ends the pause even if the user returns before typing again.
        self.paused_pane(window, now);
        let Some(head) = self.script_questions.queue.waiting.front() else {
            self.schedule_question_check(cx);
            return;
        };
        let target = self.asking_surface(&head.prompt);
        if target.unwrap_or_default() != self.surface.key {
            return;
        }
        let defer = match target {
            None => true,
            Some(key) if self.asking_pane_unfocused(&head.prompt, key) => true,
            Some(SurfaceKey::Main) => self.defer_question(window, cx),
            Some(SurfaceKey::Presenter(_)) => typing || self.presenter_busy(window),
        };
        if let Some(prompt) = self.script_questions.queue.open_on(self.surface.key, false, defer, now) {
            self.reconcile_questions(now, true);
            if self.question_on(self.surface.key) {
                self.show_script_question(prompt, self.question_host_name(), window, cx);
            }
        }
        self.schedule_question_check(cx);
    }

    pub(crate) fn open_waiting_question(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let waiting = self.has_waiting_question();
        let now = Instant::now();
        self.reconcile_questions(now, true);
        if self.blocks_palette_toggle(window) {
            return true;
        }
        if !self.has_waiting_question() {
            return waiting;
        }
        if let Some(shown) = &self.script_questions.queue.shown {
            let owner = match shown.surface {
                SurfaceKey::Main => Some(self.main_surface()),
                key => self.surface_for(key),
            };
            if let Some(surface) = owner.filter(|surface| surface.key != self.surface.key) {
                let handle = surface.window_handle;
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| super::raise_window(window, None, cx));
                });
            }
            return true;
        }
        let Some(prompt) = self.script_questions.queue.open_on(self.surface.key, true, false, now) else {
            return true;
        };
        self.close_find(window, cx);
        if self.surface.key == SurfaceKey::Main {
            self.close_resume_card(window, cx);
            self.close_switcher(window, cx);
            self.close_activity(window, cx);
            self.close_context_menu(cx);
            self.close_tab_menu(cx);
            self.settle_open(window, cx);
        } else {
            self.close_context_menu(cx);
        }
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
        self.waiting_surface() == Some(self.surface.key)
    }

    pub(crate) fn show_waiting_question(&self) -> bool {
        // Neither the chip nor the toolbar it holds open may move a drop target during capture.
        !self.pane_drag_captures_pointer() && self.has_waiting_question()
    }

    pub(crate) fn pane_question_source(&self, pane: &prompt::AskingPane) -> prompt::PaneSource {
        let queue = &self.script_questions.queue;
        let shown = queue.shown.iter().filter_map(|q| q.pane.as_ref());
        let waiting = queue.waiting.iter().filter_map(|q| q.prompt.pane.as_ref());
        pane.source_among(self.question_view(), shown.chain(waiting))
    }

    pub(crate) fn waiting_question_label(&self, mut fits: impl FnMut(&str) -> bool) -> Option<String> {
        if !self.show_waiting_question() {
            return None;
        }
        let n = self.script_questions.queue.waiting.len();
        let count = if n == 1 { String::new() } else { format!(" ({n})") };
        let Some(pane) = &self.script_questions.queue.waiting.front()?.prompt.pane else {
            return Some(format!("Question from {}{count}", self.question_host_name()));
        };
        let source = self.pane_question_source(pane);
        let full = format!("Question from {}{count}", source.location);
        // Leave space for the ellipsis before adding titles. Never ellipsize the position.
        if fits(&format!("{full}…")) {
            Some(format!("{full}{}", source.titles))
        } else if fits(&format!("? {}", source.location)) {
            Some(format!("? {}", source.location))
        } else {
            Some(format!("? {}", source.compact))
        }
    }

    pub(crate) fn script_question_submitting(&self) -> bool {
        self.script_questions
            .queue
            .shown
            .as_ref()
            .is_some_and(|shown| shown.surface == self.surface.key && shown.reply == ReplyState::Submitting)
    }

    pub(crate) fn script_question_reply_notice(&self) -> Option<(&'static str, bool)> {
        match self.script_questions.queue.shown.as_ref().filter(|shown| shown.surface == self.surface.key)?.reply {
            ReplyState::Editing => None,
            ReplyState::Submitting => Some(("Sending your answer…", false)),
            ReplyState::Rejected => Some(("Rex rejected your answer. Change it and submit again.", true)),
        }
    }

    pub(crate) fn answer_prompt(&mut self, answer: &Answer, cx: &mut Context<Self>) {
        self.reconcile_questions(Instant::now(), true);
        let ctl = self.installed_control().cloned();
        let Some(shown) = self
            .script_questions
            .queue
            .shown
            .as_mut()
            .filter(|shown| shown.surface == self.surface.key && shown.reply != ReplyState::Submitting)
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
                        let surface = shown.surface;
                        let card = match surface {
                            SurfaceKey::Main => self.palette.as_ref(),
                            SurfaceKey::Presenter(_) => {
                                self.surface_for(surface).and_then(|s| s.question_card.as_deref())
                            }
                        };
                        if let Some(p) = card {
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
        if !self.question_on(self.surface.key) {
            return;
        }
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
mod pane_tests;
#[cfg(test)]
mod tests;
