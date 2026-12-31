use std::{cell::Cell, rc::Rc, time::Duration};

#[cfg(test)]
use gpui_kit::{ClipboardEntry, ClipboardItem, Image};
use gpui_kit::{Context, ImageFormat};
use rex_core::{
    control::{self, Control},
    input::{InputFailure, PasteKeyTarget, PasteReservation, PasteWrite},
    upload,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use super::{
    Command, FocusView, Msg, Ordered, SurfaceKey, SwitchIntent, Workspace,
    connection_receipt::InputBinding,
    pane_focus::{FocusReply, PasteAddress},
    pane_write::FailedPaneInput,
    presenter_window::surface_target::SurfaceTarget,
    presenters::Presenter,
    shortcut_for_press,
};
use crate::keybind::{KeyPress, Keymap};

mod confirmation;
mod reader;

pub(crate) use reader::install_pane_clipboard;

const IMAGE_LIMIT: usize = 16 * 1024 * 1024;
const NEEDS_TERMINAL: &str = "Paste needs a live terminal pane.";
const UNCONFIRMED_FOCUS: &str = "Couldn't confirm the focused pane for paste.";
const DISCONNECTED: &str = "Rex is not connected.";
const UNSUPPORTED: &str = "This terminal doesn't support image uploads.";
const UNCONFIRMED: &str = "Rex didn't confirm the image paste. Check the pane before pasting again.";
const SERVER_SIZE: &str = "Rex refused the image: server size limit.";

pub(super) fn use_image_paste(intent: SwitchIntent, copying: bool, finding: bool) -> bool {
    intent == SwitchIntent::Chosen && !copying && !finding
}

// The window can replace its workspace when it changes hosts.
#[derive(Clone, Default)]
pub(super) struct UploadSlot {
    busy: Rc<Cell<bool>>,
}

impl UploadSlot {
    fn start(&self) -> Result<InProgress, &'static str> {
        if self.busy.replace(true) {
            return Err("An image paste is already in progress.");
        }
        Ok(InProgress(self.busy.clone()))
    }
}

struct InProgress(Rc<Cell<bool>>);

impl Drop for InProgress {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

pub(super) struct QueuedPaste {
    key: SurfaceKey,
    connection: u64,
    session: String,
    choice: PasteChoice,
    pending_target: Option<PasteKeyTarget>,
    key_focus: Option<watch::Sender<Option<FocusView>>>,
    content: PasteContent,
    view: watch::Receiver<u64>,
    earlier_keys: oneshot::Receiver<()>,
    input_receipt: InputBinding,
    skip_text_in: Vec<String>,
    _ordered: oneshot::Sender<()>,
}

enum PasteChoice {
    Pane(String),
    Pending { focus: FocusReply, block: Option<String> },
    Refresh,
}

enum PasteDestination {
    Pane(String),
    FocusedAt(u64),
    Refreshed(FocusReply, Value),
}

impl QueuedPaste {
    pub(super) fn discard_text_after(&mut self, failed: &FailedPaneInput) {
        if self.connection == failed.connection && self.session == failed.session {
            self.skip_text_in.push(failed.block.clone());
        }
    }

    pub(super) async fn run(
        mut self,
        worker: &Control,
        control_id: u64,
        replies: &mpsc::UnboundedSender<Msg>,
    ) -> Option<FailedPaneInput> {
        let discard = || self.input_receipt.note_failure(self.connection, InputFailure::WaitingDiscarded);
        let unconfirmed = || {
            discard();
            let _ = replies.send(Msg::Status(UNCONFIRMED_FOCUS.into()));
        };
        if self.earlier_keys.await.is_err() || self.view.has_changed().is_err() {
            discard();
            return None;
        }
        let destination = match self.choice {
            PasteChoice::Pane(block) => PasteDestination::Pane(block),
            PasteChoice::Refresh => {
                // Several pastes may check one unanswered choice. Only the latest
                // paste's own receipt can clear its check for subsequent keys.
                let focus = self.key_focus.as_ref()?.subscribe();
                // Check where focus landed without repeating the unanswered mutation.
                let result = worker
                    .call_on_connection(self.connection, "session.view", json!({"session_id": self.session}))
                    .await;
                let Ok(view) = result else {
                    unconfirmed();
                    return None;
                };
                PasteDestination::Refreshed(focus, view)
            }
            PasteChoice::Pending { mut focus, block } => {
                // The focus reply can arrive either before or after the corresponding view.
                if focus.borrow().is_none() {
                    let _ = focus.changed().await;
                }
                let Some(FocusView::Confirmed(revision)) = *focus.borrow() else {
                    unconfirmed();
                    return None;
                };
                let settled = self.view.wait_for(|&seen| seen >= revision);
                match tokio::time::timeout(Duration::from_secs(5), settled).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(_)) => {
                        discard();
                        return None;
                    }
                    Err(_) => {
                        unconfirmed();
                        return None;
                    }
                }
                // A click names its pane. Only the matching view can resolve a relative choice.
                block.map_or(PasteDestination::FocusedAt(revision), PasteDestination::Pane)
            }
        };
        if self.view.has_changed().is_err() {
            discard();
            return None;
        }
        let (started, completion) = oneshot::channel();
        replies
            .send(Msg::PanePaste(PanePaste {
                key: self.key,
                control_id,
                connection: self.connection,
                session: self.session.clone(),
                destination,
                key_focus: self.key_focus,
                content: self.content,
                skip_text_in: self.skip_text_in,
                started,
            }))
            .ok()?;
        let TextWrite { block, outcome } = completion.await.ok()?;
        match outcome.await {
            Ok(PasteWrite::Acknowledged) => {
                if let Some(target) = self.pending_target {
                    target.confirm(block);
                }
                None
            }
            Ok(PasteWrite::Failed) => {
                Some(FailedPaneInput { connection: self.connection, session: self.session, block })
            }
            Err(_) => None,
        }
    }
}

struct TextWrite {
    block: String,
    outcome: oneshot::Receiver<PasteWrite>,
}

type PasteStarted = oneshot::Sender<TextWrite>;

pub(super) enum PasteContent {
    Clipboard {
        allow_image: bool,
    },
    Captured(reader::CapturedClipboard),
    Text(String),
    /// Holds the place in the pane's input, and hands it over to be filled or given up.
    Place(oneshot::Sender<(PasteTarget, PasteReservation)>),
}

pub struct PanePaste {
    key: SurfaceKey,
    control_id: u64,
    connection: u64,
    session: String,
    destination: PasteDestination,
    key_focus: Option<watch::Sender<Option<FocusView>>>,
    content: PasteContent,
    skip_text_in: Vec<String>,
    started: PasteStarted,
}

impl PasteDestination {
    fn resolve(self, ws: &mut Workspace, cx: &mut Context<Workspace>) -> Option<String> {
        match self {
            Self::Pane(block) => Some(block),
            // A peer can move focus between the worker waking and this UI turn.
            Self::FocusedAt(revision) if ws.view_floor() == revision => ws.focused_block(),
            Self::FocusedAt(_) => None,
            Self::Refreshed(focus, view) => {
                // A rejected read leaves the unanswered choice for the next paste to check.
                let raw = view.get("view").unwrap_or(&view);
                if !raw["revision"].is_u64()
                    || !matches!(raw.get("windows"), Some(Value::Array(_) | Value::Null))
                    || !ws.apply_view(view)
                {
                    return None;
                }
                ws.badge_front_changed(cx);
                let block = ws.focused_block()?;
                if ws
                    .local_pane_focus
                    .as_ref()
                    .and_then(|pending| pending.paste_focus.as_ref())
                    .is_some_and(|paste| paste.same_channel(&focus))
                {
                    ws.local_pane_focus = None;
                }
                Some(block)
            }
        }
    }
}

impl PanePaste {
    pub(super) fn apply(self, ws: &mut Workspace, cx: &mut Context<Workspace>) {
        if self.control_id == ws.incarnation()
            && ws.current_control(self.connection)
            && self.session == ws.shown_id()
            && !self.started.is_closed()
            && ws.has_surface(self.key)
        {
            let Some(block) = self.destination.resolve(ws, cx) else {
                ws.connection_receipt.input.note_failure(self.connection, InputFailure::WaitingDiscarded);
                ws.toast(UNCONFIRMED_FOCUS, true);
                cx.notify();
                return;
            };
            ws.with_surface(self.key, |ws| {
                if ws.start_pane_paste(Some(block), self.content, Some(self.started), &self.skip_text_in, cx)
                    && let Some(focus) = self.key_focus
                {
                    let _ = focus.send(Some(FocusView::Confirmed(ws.view_floor())));
                }
            });
        }
    }
}

pub(super) struct PasteTarget {
    pub(super) block: String,
    pub(super) session: String,
    pub(super) server: String,
    pub(super) connection: u64,
    control: u64,
    surface: Option<SurfaceTarget>,
}

impl PasteTarget {
    fn session_is_shown(&self, ws: &Workspace) -> bool {
        self.server == ws.endpoint() && self.session == ws.shown_id() && !ws.was_destroyed()
    }

    fn pane_is_present(&self, ws: &Workspace) -> bool {
        self.session_is_shown(ws)
            && ws.terminal_presence(&self.session, &self.block) == Some(true)
            && self.surface.as_ref().map_or_else(
                || !ws.keeps_main_tab() || ws.surface_presents(Presenter::Main, &self.block),
                |target| target.is_current(ws),
            )
    }

    pub(super) fn is_current(&self, ws: &Workspace) -> bool {
        let surface = self.surface.as_ref().map_or(SurfaceKey::Main, SurfaceTarget::surface_key);
        !ws.session_input_paused_on(surface)
            && ws.incarnation() == self.control
            && ws.accepted_epoch() == self.connection
            && ws.installed_control().is_none_or(|ctl| ctl.connection() == self.connection)
            && self.pane_is_present(ws)
    }
}

impl Workspace {
    pub(super) fn pane_paste_target(&self, block: Option<String>) -> Option<PasteTarget> {
        let target = PasteTarget {
            block: block.or_else(|| self.focused_block())?,
            session: self.shown_id().to_owned(),
            server: self.endpoint().to_owned(),
            connection: self.accepted_epoch(),
            control: self.incarnation(),
            surface: None,
        };
        (!target.session.is_empty() && target.pane_is_present(self)).then_some(target)
    }

    pub(super) fn paste_on_surface(&mut self, surface: SurfaceTarget, content: PasteContent, cx: &mut Context<Self>) {
        if self.refuse_during_directional_hold(surface.surface_key(), super::directional_hold::PASTE_NOT_SENT, cx) {
            cx.notify();
            return;
        }
        let target = PasteTarget {
            block: surface.block.clone(),
            session: surface.session.clone(),
            server: self.endpoint().to_owned(),
            connection: surface.connection,
            control: self.incarnation(),
            surface: Some(surface),
        };
        if target.is_current(self) {
            self.start_target_paste(target, content, None, &[], cx);
        }
    }

    pub(super) fn paste_key_intent(&self, press: Option<&KeyPress>) -> SwitchIntent {
        // The effective keymap includes the server's bindings. Only client shortcuts authorize an image.
        if press.is_some_and(|press| {
            shortcut_for_press(press, &Keymap::new(&self.settings.shortcuts)) == Some(Command::Paste)
        }) {
            SwitchIntent::Chosen
        } else {
            SwitchIntent::Automatic
        }
    }

    pub(crate) fn queue_pane_clipboard(&mut self, allow_image: bool, cx: &mut Context<Self>) {
        if !self.surface.key.allows_stage_input() {
            return;
        }
        self.leader = None;
        self.queue_pane_paste(self.surface.target.clone(), PasteContent::Clipboard { allow_image }, cx);
    }

    pub(super) fn queue_pane_text(&mut self, block: String, text: String, cx: &mut Context<Self>) {
        let content = PasteContent::Text(text);
        if self.keeps_main_tab() || self.focus_order.pane_input_pending(self.accepted_epoch()) {
            self.queue_pane_paste(Some(block), content, cx);
        } else {
            self.start_pane_paste(Some(block), content, None, &[], cx);
        }
    }

    pub(super) fn queue_pane_paste(&mut self, block: Option<String>, content: PasteContent, cx: &mut Context<Self>) {
        if self.refuse_during_directional_hold(self.surface.key, super::directional_hold::PASTE_NOT_SENT, cx) {
            cx.notify();
            return;
        }
        if !self.surface.key.allows_stage_input()
            || self.main_window_input_pending()
            || self.reject_pending_session_input(cx)
        {
            return;
        }
        if self.keeps_main_tab() {
            let target = match block {
                Some(block) if self.main_pane_is_lent(&block) => {
                    self.hint_lent_pane(cx);
                    None
                }
                Some(block) => self.surface_target(Presenter::Main, &block),
                None => self.main_surface_target(cx),
            };
            if let Some(target) = target {
                self.paste_on_surface(target, content, cx);
            }
            return;
        }
        if block.is_none() && self.switch_input_waiting() {
            match self.capture_pane_paste(content, true, cx) {
                Ok(content) => self.hold_switch_input(super::switching::ReconnectInput::Paste(content)),
                Err(message) => self.show_clipboard_error(Err(message), cx),
            }
            return;
        }
        let connection = self.accepted_epoch();
        let Some((worker, input)) = self.ordered_tx.as_ref().zip(self.input.as_ref()) else {
            self.start_pane_paste(block.or_else(|| self.chosen_pane().map(str::to_owned)), content, None, &[], cx);
            return;
        };
        let follows_focus = block.is_none();
        let choice = match self.local_pane_focus.as_ref().filter(|_| follows_focus) {
            Some(focus) if focus.unanswered() => PasteChoice::Refresh,
            Some(focus) if focus.unseen_at(self.view_floor()) => {
                PasteChoice::Pending { focus: focus.revision.clone(), block: focus.block.clone() }
            }
            _ => {
                let Some(block) = block.or_else(|| self.focused_block()) else {
                    self.toast(NEEDS_TERMINAL, true);
                    cx.notify();
                    return;
                };
                PasteChoice::Pane(block)
            }
        };
        let content = match self.capture_pane_paste(content, false, cx) {
            Ok(content) => content,
            Err(message) => return self.show_clipboard_error(Err(message), cx),
        };
        crate::updates::idle::interrupt(cx);
        // Keys behind a pending paste depend on the same destination check, including
        // a recovery read. Dropping the sender rejects them if the check fails.
        let key_focus = self.local_pane_focus.as_mut().filter(|_| follows_focus).and_then(|focus| {
            if matches!(choice, PasteChoice::Pane(_)) {
                // A fresh paste on the settled pane supersedes the earlier check.
                focus.paste_focus = None;
                return None;
            }
            let (confirmed, reply) = watch::channel(None);
            focus.paste_focus = Some(reply);
            Some(confirmed)
        });
        // Never resolve a dependent key from server focus after the paste has landed.
        let pending_target = (!matches!(choice, PasteChoice::Pane(_))).then(PasteKeyTarget::default);
        let paste_target = match &choice {
            PasteChoice::Pane(block) if self.chosen_pane() == Some(block.as_str()) => {
                Some(PasteAddress::Pane(block.clone()))
            }
            _ => pending_target.clone().map(PasteAddress::Pending),
        }
        .map(|target| (self.shown_id().to_owned(), target));
        let paste = QueuedPaste {
            key: self.surface.key,
            connection,
            session: self.shown_id().to_owned(),
            choice,
            pending_target,
            key_focus,
            view: self.view_progress(),
            earlier_keys: input.focus_fence(connection, self.shown_id()),
            input_receipt: self.connection_receipt.input.clone(),
            content,
            skip_text_in: Vec::new(),
            _ordered: self.focus_order.track_paste(connection, paste_target),
        };
        let _queued = worker.send(Ordered::PanePaste(paste));
        #[cfg(feature = "terminal-bench")]
        if _queued.is_ok() {
            crate::terminal_bench::handoff_input("ordered", "paste");
        }
    }

    fn capture_pane_paste(
        &self,
        content: PasteContent,
        recovering: bool,
        cx: &mut Context<Self>,
    ) -> Result<PasteContent, &'static str> {
        match content {
            PasteContent::Clipboard { allow_image } => {
                reader::capture(self.rt.clone(), self.surface.key, allow_image, recovering, cx)
                    .map(PasteContent::Captured)
            }
            content => Ok(content),
        }
    }

    fn start_pane_paste(
        &mut self,
        block: Option<String>,
        content: PasteContent,
        started: Option<PasteStarted>,
        skip_text_in: &[String],
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.pane_paste_target(block).filter(|t| t.is_current(self)) else {
            self.toast(NEEDS_TERMINAL, true);
            cx.notify();
            return false;
        };
        self.start_target_paste(target, content, started, skip_text_in, cx);
        true
    }

    fn start_target_paste(
        &mut self,
        target: PasteTarget,
        content: PasteContent,
        started: Option<PasteStarted>,
        skip_text_in: &[String],
        cx: &mut Context<Self>,
    ) {
        let allow_text = !skip_text_in.contains(&target.block);
        let text = match content {
            PasteContent::Captured(clipboard) => {
                let text =
                    reader::ClipboardText { started, allowed: allow_text, bracketed: self.bracketed_paste(&target) };
                return clipboard.deliver_to(target, text);
            }
            PasteContent::Clipboard { allow_image } => {
                // The terminal can change modes while X11 negotiates with the clipboard owner.
                let text =
                    reader::ClipboardText { started, allowed: allow_text, bracketed: self.bracketed_paste(&target) };
                return self.paste_from_pane_clipboard(target, reader::begin(cx, allow_image), text, cx);
            }
            _ if !allow_text => {
                if !matches!(content, PasteContent::Text(ref text) if text.is_empty()) {
                    self.connection_receipt.input.note_failure(target.connection, InputFailure::WaitingDiscarded);
                }
                return;
            }
            PasteContent::Text(text) => Some(text),
            PasteContent::Place(holder) => {
                if let Some(place) = self.reserve_pane_paste(&target, started, self.bracketed_paste(&target)) {
                    let _ = holder.send((target, place));
                }
                return;
            }
        };
        if let Some(text) = text
            && let Some(reservation) = self.reserve_pane_paste(&target, started, self.bracketed_paste(&target))
        {
            self.finish_pane_paste(target, reservation, text, cx);
        }
    }

    #[cfg(test)]
    fn paste_from_legacy_clipboard(
        &mut self,
        target: PasteTarget,
        started: Option<PasteStarted>,
        allow_text: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = cx.read_from_clipboard() else { return };
        let result = match clipboard_paste(item) {
            Ok(Paste::Text(text)) if allow_text => {
                if let Some(reservation) = self.reserve_pane_paste(&target, started, self.bracketed_paste(&target)) {
                    self.finish_pane_paste(target, reservation, text, cx);
                }
                Ok(())
            }
            Ok(Paste::Text(text)) => {
                if !text.is_empty() {
                    self.connection_receipt.input.note_failure(target.connection, InputFailure::WaitingDiscarded);
                }
                Ok(())
            }
            Ok(Paste::Empty) => Ok(()),
            Ok(Paste::Image(name, image)) => self.start_image_paste(target, name, image.bytes, None, cx),
            Err(message) => Err(message),
        };
        self.show_clipboard_error(result, cx);
    }

    fn bracketed_paste(&self, target: &PasteTarget) -> bool {
        self.terminals.get(&target.block).is_some_and(|term| term.pane.bracketed_paste())
    }

    fn reserve_pane_paste(
        &self,
        target: &PasteTarget,
        started: Option<PasteStarted>,
        bracketed: bool,
    ) -> Option<PasteReservation> {
        if !target.is_current(self) {
            return None;
        }
        let mut reservation = self.input.as_ref()?.reserve_paste_on_connection(
            target.connection,
            &target.session,
            &target.block,
            bracketed,
        )?;
        if let Some(started) = started {
            started.send(TextWrite { block: target.block.clone(), outcome: reservation.completion() }).ok()?;
        }
        Some(reservation)
    }

    /// Returns whether the pane's input took the text.
    pub(super) fn send_pane_paste(
        &mut self,
        target: &PasteTarget,
        mut reservation: PasteReservation,
        text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        reservation.allow_text_drop(self.snapshot().block(&target.block));
        let sent = target.is_current(self) && reservation.fill(text);
        if sent {
            // Only accepted terminal input may end Copy Mode and clear its selection.
            self.prepare_paste_input(target, cx);
            self.note_pane_key();
        }
        sent
    }

    fn prepare_paste_input(&mut self, target: &PasteTarget, cx: &mut Context<Self>) {
        if let Some(surface) = &target.surface {
            self.prepare_addressed_terminal_input(surface, cx);
        } else {
            self.prepare_terminal_input(&target.block, cx);
        }
    }

    fn show_clipboard_error(&mut self, result: Result<(), &'static str>, cx: &mut Context<Self>) {
        if let Err(message) = result {
            self.toast(message, true);
            cx.notify();
        }
    }

    fn start_image_paste(
        &mut self,
        target: PasteTarget,
        name: &'static str,
        bytes: Vec<u8>,
        claim: Option<InProgress>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if !target.is_current(self) {
            return Err(NEEDS_TERMINAL);
        }
        let ctl = self.installed_control().filter(|ctl| ctl.is_up()).cloned().ok_or(DISCONNECTED)?;
        let claim = claim.map_or_else(|| self.image_paste.start(), Ok)?;
        self.prepare_paste_input(&target, cx);

        let connection = target.connection;
        let send = upload::send_bytes_on_connection(
            &ctl,
            connection,
            target.server.clone(),
            &target.session,
            &target.block,
            name,
            bytes,
        );
        let upload = Self::hold_terminal_upload(cx);
        let task = self.rt.spawn(async move {
            send.await.err().map(|err| failure_message(&err, ctl.is_up(), ctl.connection() == connection))
        });
        cx.spawn(async move |this, cx| {
            let _upload = upload;
            let failure = task.await.unwrap_or(Some("Couldn't paste image: the upload stopped."));
            drop(claim);
            let _ = this.update(cx, |ws, cx| {
                if let Some(message) = failure.filter(|_| target.session_is_shown(ws)) {
                    ws.toast(message, true);
                    cx.notify();
                }
            });
        })
        .detach();
        Ok(())
    }
}

fn failure_message(err: &anyhow::Error, connected: bool, same_connection: bool) -> &'static str {
    if control::is_unanswered(err) || upload::is_outcome_unknown(err) {
        return UNCONFIRMED;
    }
    if let Some(refusal) = err.downcast_ref::<upload::Refused>() {
        return if refusal.code == 1009 { SERVER_SIZE } else { "Couldn't paste image: Rex refused the upload stream." };
    }
    match control::rpc_error_code(err) {
        Some("method_not_found" | "revision_too_low") => UNSUPPORTED,
        Some("too_large") => SERVER_SIZE,
        Some("block_not_found" | "session_not_found") => NEEDS_TERMINAL,
        Some(_) => "Couldn't paste image: Rex refused the upload.",
        None if !connected || control::is_outcome_unknown(err) => DISCONNECTED,
        None if !same_connection => NEEDS_TERMINAL,
        None if err.is::<tokio::time::error::Elapsed>() => "Couldn't paste image: the upload timed out.",
        // Transport errors can include an endpoint or ticket. Don't echo them into the UI.
        None => "Couldn't paste image: the upload stream failed.",
    }
}

#[cfg(test)]
enum Paste {
    Empty,
    Text(String),
    Image(&'static str, Image),
}

#[cfg(test)]
fn clipboard_paste(item: ClipboardItem) -> Result<Paste, &'static str> {
    let mut text = String::new();
    let mut has_image = false;
    for entry in item.into_entries() {
        match entry {
            ClipboardEntry::Image(image) => {
                has_image = true;
                if let Some(name) = image_name(image.format) {
                    check_image(image.format, &image.bytes)?;
                    return Ok(Paste::Image(name, image));
                }
            }
            ClipboardEntry::String(entry) => text.push_str(&entry.text),
            ClipboardEntry::ExternalPaths(_) => {}
        }
    }
    if has_image {
        return Err(UNSUPPORTED_FORMAT);
    }
    Ok(if text.is_empty() { Paste::Empty } else { Paste::Text(text) })
}

fn image_name(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Png => Some("clipboard.png"),
        ImageFormat::Jpeg => Some("clipboard.jpg"),
        ImageFormat::Webp => Some("clipboard.webp"),
        ImageFormat::Gif => Some("clipboard.gif"),
        _ => None,
    }
}

const UNSUPPORTED_FORMAT: &str = "Can't paste this image format. Copy as PNG, JPEG, WebP or GIF.";
const IMAGE_TOO_LARGE: &str = "Image is too large to paste (16 MiB maximum).";
const IMAGE_READ_ERROR: &str = "Couldn't read the clipboard image.";

fn check_image(format: ImageFormat, bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.len() > IMAGE_LIMIT {
        return Err(IMAGE_TOO_LARGE);
    }
    let matches = match format {
        ImageFormat::Png => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        ImageFormat::Jpeg => bytes.starts_with(b"\xff\xd8\xff"),
        ImageFormat::Webp => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        ImageFormat::Gif => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        _ => false,
    };
    matches.then_some(()).ok_or(IMAGE_READ_ERROR)
}

#[cfg(test)]
mod routing_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::ExternalPaths;

    fn image(format: ImageFormat, bytes: Vec<u8>) -> Image {
        Image { format, bytes, id: 0 }
    }

    #[test]
    fn only_local_pane_paste_can_upload_an_image() {
        assert!(use_image_paste(SwitchIntent::Chosen, false, false));
        assert!(!use_image_paste(SwitchIntent::Chosen, true, false));
        assert!(!use_image_paste(SwitchIntent::Chosen, false, true));
        assert!(!use_image_paste(SwitchIntent::Automatic, false, false));
    }

    #[test]
    fn supported_image_keeps_its_encoded_bytes_and_has_a_fixed_name() {
        for (format, bytes, name) in [
            (ImageFormat::Png, b"\x89PNG\r\n\x1a\npayload".as_slice(), "clipboard.png"),
            (ImageFormat::Jpeg, b"\xff\xd8\xffpayload", "clipboard.jpg"),
            (ImageFormat::Webp, b"RIFF\x08\x00\x00\x00WEBPpayload", "clipboard.webp"),
            (ImageFormat::Gif, b"GIF87apayload", "clipboard.gif"),
            (ImageFormat::Gif, b"GIF89apayload", "clipboard.gif"),
        ] {
            let item =
                ClipboardItem { entries: vec!["some URL".to_owned().into(), image(format, bytes.to_vec()).into()] };
            assert!(matches!(clipboard_paste(item), Ok(Paste::Image(n, image)) if n == name && image.bytes == bytes));
        }
    }

    #[test]
    fn image_errors_do_not_fall_back_to_text() {
        for (format, bytes, error) in [
            (ImageFormat::Bmp, b"BM".as_slice(), "Can't paste this image format. Copy as PNG, JPEG, WebP or GIF."),
            (ImageFormat::Webp, b"RIFF\x08\x00\x00\x00", "Couldn't read the clipboard image."),
        ] {
            let item = ClipboardItem { entries: vec![image(format, bytes.to_vec()).into(), "URL".to_owned().into()] };
            assert_eq!(clipboard_paste(item).err(), Some(error));
        }
    }

    #[test]
    fn exact_limit_is_allowed_but_one_more_byte_is_not() {
        let mut image = image(ImageFormat::Png, b"\x89PNG\r\n\x1a\n".to_vec());
        image.bytes.resize(IMAGE_LIMIT, 0);
        assert!(check_image(image.format, &image.bytes).is_ok());
        image.bytes.push(0);
        assert_eq!(check_image(image.format, &image.bytes), Err(IMAGE_TOO_LARGE));
    }

    #[test]
    fn the_busy_slot_does_not_affect_text_or_survive_completion() {
        let path = "file:///some path.png";
        let slot = UploadSlot::default();
        let upload = slot.start().unwrap();
        let next_root = slot.clone();
        assert_eq!(next_root.start().err(), Some("An image paste is already in progress."));
        assert!(
            matches!(clipboard_paste(ClipboardItem::new_string(path.into())), Ok(Paste::Text(text)) if text == path)
        );
        drop(upload);
        assert!(next_root.start().is_ok());
    }

    #[test]
    fn file_manager_entries_alone_are_not_pasted() {
        let item = ClipboardItem::from(ClipboardEntry::ExternalPaths(ExternalPaths(
            ["/some file.png".into()].into_iter().collect(),
        )));
        assert!(matches!(clipboard_paste(item), Ok(Paste::Empty)));
    }

    #[test]
    fn a_reservation_timeout_does_not_suggest_a_retry() {
        let timeout = control::Unanswered { waited: std::time::Duration::from_secs(1) }.into();
        assert_eq!(failure_message(&timeout, false, false), UNCONFIRMED);
    }
}
