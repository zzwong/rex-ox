use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::FutureExt as _;
use rex_core::{
    control::{self, Control},
    input::QueuedKeyTarget,
    session::{self, FocusRequest},
};
use serde_json::{Value, json};
use tokio::sync::{OnceCell, mpsc, oneshot, watch};

use super::{
    Attachments, FocusCompletion, Msg, SurfaceKey, SurfaceTarget, UndoOutcome, Workspace, image_paste, move_tab,
    navigation,
    pane_focus::{CancelledPresenterFocus, FocusCall},
    pane_write::{self, FailedPaneInput, PaneWrite},
    tiled_drag, transfer_tab,
    undo_close::undo_result,
};
use crate::{
    closing::BulkKind,
    drag_resize::{DragUpdate, Gesture},
};

/// Work for the queue of ordered requests.
pub(super) enum Ordered {
    Call(String, Value),
    RemoteCall(u64, String, Value),
    DragResize(DragUpdate),
    PaneDrop(tiled_drag::protocol::PaneDrop),
    FloatTab(super::float_tab::Job),
    PresenterLayout(super::presenter_layout::Job),
    QuickDock {
        source: SurfaceTarget,
        anchor: SurfaceTarget,
        payload: Value,
    },
    TiledHover(tiled_drag::hover::Focus),
    SetTheme {
        connection: u64,
        payload: Value,
    },
    // Keep the ordering receipt behind earlier input even after cancellation.
    CancelledTab(oneshot::Sender<()>),
    Focus {
        connection: u64,
        call: FocusCall,
        sent: oneshot::Sender<()>,
        completed: Option<FocusCompletion>,
        ignore_missing: bool,
        error_notice: Option<&'static str>,
    },
    PostRestoreView {
        token: super::PresenterToken,
        connection: u64,
        session: String,
    },
    BindingKey {
        key: rex_core::input::DeferredFocusKey,
        answered: oneshot::Receiver<bool>,
        focus: FocusCompletion,
    },
    KeyAfterFocus {
        key: rex_core::input::DeferredFocusKey,
        focus: Option<super::pane_focus::FocusReply>,
        sent: oneshot::Sender<()>,
        discard: PasteKeyDiscard,
    },
    PanePaste(image_paste::QueuedPaste),
    PaneWrite(pane_write::PaneWrite),
    Close(crate::closing::UndoableClose, Option<FocusCompletion>),
    MoveTab(move_tab::MoveTab, Option<FocusCompletion>),
    TransferTab(transfer_tab::TransferTab, Option<FocusCompletion>),
    Navigate(navigation::Navigate),
    NewShell {
        connection: u64,
        session: String,
        method: &'static str,
        has_command: bool,
        create: super::shell_creation::CreateShell,
        pick: Option<u64>,
        settled: oneshot::Sender<()>,
        completed: FocusCompletion,
    },
    UndoClose {
        connection: u64,
        navigation: u64,
        sent: oneshot::Sender<()>,
        settled: watch::Sender<()>,
        focus: Option<FocusCompletion>,
        origin: Option<crate::history::Location>,
    },
    /// Move Pane to New Tab, whose calls each need the one before's answer.
    MoveToNewTab {
        connection: u64,
        session: String,
        block: String,
        create: anyhow::Result<session::create::Creation<session::create::NewWindow>>,
        focus: Option<FocusCompletion>,
    },
    /// Move into Current Tab: every pane of one tab into another, in order.
    MoveIntoCurrentTab {
        connection: u64,
        session: String,
        blocks: Vec<String>,
        anchor: String,
        focus: Option<FocusCompletion>,
    },
}

/// Addressed requests rely on the server to validate their IDs, not its current focus.
pub(super) fn uses_server_focus(method: &str, payload: &Value) -> bool {
    match method {
        "session.focus_direction"
        | "session.focus_next_pane"
        | "session.focus_previous_pane"
        | "session.focus_next_window"
        | "session.focus_previous_window" => true,
        "session.zoom_block" => payload["block_id"].is_null(),
        "session.new_layer" => payload["window_id"].is_null(),
        "session.new_split" => payload["anchor_id"].is_null(),
        _ => false,
    }
}

/// A presenter boundary retires the old route, even if it closes before work resumes.
#[derive(Clone)]
pub(super) struct FocusRoute(Arc<Mutex<bool>>);

impl Default for FocusRoute {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(true)))
    }
}

impl FocusRoute {
    pub(super) fn submit<T>(route: Option<Self>, request: impl FnOnce() -> T) -> Option<T> {
        match route {
            Some(route) => {
                let live = route.0.lock().unwrap();
                live.then(request)
            }
            None => Some(request()),
        }
    }
}

struct Queued {
    job: Ordered,
    route: Option<FocusRoute>,
}

pub(super) fn focus_target_gone(error: &anyhow::Error) -> bool {
    matches!(control::rpc_error_code(error), Some("not_found" | "block_not_found" | "session_not_found"))
}

/// The server runs ordered requests one at a time, so once it leaves one
/// unanswered, the ones queued behind it usually go unanswered too. Only
/// the first of such a run gets a toast, until the server answers again.
#[derive(Default)]
struct Stall {
    told: bool,
}

impl Stall {
    fn toast(&mut self, method: &str, err: &anyhow::Error) -> Option<String> {
        (!std::mem::replace(&mut self.told, true)).then(|| format!("{method}: {err:#}"))
    }

    fn clear(&mut self) {
        self.told = false;
    }
}

// Raw reports can arrive continuously while the worker waits for a paste.
const MAX_PANE_WRITE_BYTES: usize = 1 << 20;

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Queued>,
    focus_route: FocusRoute,
    pane_drop_active: bool,
    close_active: bool,
    pane_write_bytes: usize,
    pane_write_overflow: bool,
    serial: u64,
    closed: bool,
    #[cfg(test)]
    before_pane_write: Option<Box<dyn FnOnce() + Send>>,
}

impl Queue {
    fn cancel_drag(&mut self, gesture: &Gesture) {
        gesture.cancel();
        self.jobs.retain(|queued| !matches!(&queued.job, Ordered::DragResize(update) if update.gesture == *gesture));
    }

    fn pop(&mut self) -> Option<Queued> {
        let job = self.jobs.pop_front()?;
        if let Ordered::PaneWrite(write) = &job.job {
            self.pane_write_bytes -= write.size();
            if self.pane_write_bytes == 0 {
                self.pane_write_overflow = false;
            }
        }
        Some(job)
    }
}

#[derive(Clone)]
pub(super) struct OrderedTx {
    queue: Arc<Mutex<Queue>>,
    wake: mpsc::Sender<()>,
}

pub(super) struct OrderedRx {
    queue: Arc<Mutex<Queue>>,
    wake: mpsc::Receiver<()>,
    #[cfg(test)]
    pub(super) before_drag_submit: Option<Box<dyn FnOnce() + Send>>,
}

pub(super) enum PaneWriteEnqueue {
    Queued,
    Overflow,
    Closed,
}

pub(super) fn channel() -> (OrderedTx, OrderedRx) {
    let queue = Arc::new(Mutex::new(Queue::default()));
    let (tx, rx) = mpsc::channel(1);
    (
        OrderedTx { queue: queue.clone(), wake: tx },
        OrderedRx {
            queue,
            wake: rx,
            #[cfg(test)]
            before_drag_submit: None,
        },
    )
}

impl OrderedTx {
    #[allow(clippy::result_large_err, reason = "return the unsent job like mpsc::Sender::send")]
    pub(super) fn send(&self, job: Ordered) -> Result<(), mpsc::error::SendError<Ordered>> {
        let mut queue = self.queue.lock().unwrap();
        if queue.closed {
            return Err(mpsc::error::SendError(job));
        }
        if let Ordered::DragResize(next) = &job {
            if next.gesture.is_cancelled() {
                return Err(mpsc::error::SendError(job));
            }
            if let Some(i) = queue.jobs.iter().rposition(|queued| {
                matches!(&queued.job, Ordered::DragResize(old)
                    if old.generation == next.generation && old.session == next.session
                        && old.window == next.window && old.target == next.target)
            }) {
                // Keep intervening ordered requests ahead of the new position.
                queue.jobs.remove(i);
            }
        }
        let route = match &job {
            Ordered::Call(method, payload) | Ordered::RemoteCall(_, method, payload) => {
                uses_server_focus(method, payload)
            }
            Ordered::Focus { call, .. } => call.uses_server_focus(),
            _ => false,
        }
        .then(|| queue.focus_route.clone());
        queue.jobs.push_back(Queued { job, route });
        self.notify(&mut queue);
        Ok(())
    }

    pub(super) fn queued_tab(
        &self,
        receipt: &watch::Receiver<Option<super::pane_focus::FocusView>>,
        cancel: bool,
    ) -> bool {
        let mut queue = self.queue.lock().unwrap();
        let Some(Queued { job, .. }) = queue.jobs.back_mut() else { return false };
        let Ordered::Focus {
            call:
                FocusCall::Select {
                    request:
                        FocusRequest::Window(_) | FocusRequest::NextWindow { .. } | FocusRequest::PreviousWindow { .. },
                    ..
                },
            completed: Some(focus),
            sent,
            ..
        } = job
        else {
            return false;
        };
        if !receipt.same_channel(&focus.reply.subscribe()) {
            return false;
        }
        if cancel {
            let receipt = std::mem::replace(sent, oneshot::channel().0);
            *job = Ordered::CancelledTab(receipt);
        }
        true
    }

    pub(super) fn focus_route(&self) -> FocusRoute {
        self.queue.lock().unwrap().focus_route.clone()
    }

    pub(super) fn invalidate_focus_route(&self) {
        let mut queue = self.queue.lock().unwrap();
        let retired = std::mem::take(&mut queue.focus_route);
        *retired.0.lock().unwrap() = false;
    }

    pub(super) fn queue_pane_write(
        &self,
        charge: usize,
        replies: &mpsc::UnboundedSender<Msg>,
        job: impl FnOnce() -> PaneWrite,
    ) -> PaneWriteEnqueue {
        let mut queue = self.queue.lock().unwrap();
        if queue.closed {
            return PaneWriteEnqueue::Closed;
        }
        if charge > MAX_PANE_WRITE_BYTES - queue.pane_write_bytes {
            if !std::mem::replace(&mut queue.pane_write_overflow, true) {
                let _ =
                    replies.send(Msg::Status("Terminal input was dropped: the Rex server is too far behind.".into()));
            }
            return PaneWriteEnqueue::Overflow;
        }
        #[cfg(test)]
        if let Some(before_pane_write) = queue.before_pane_write.take() {
            before_pane_write();
        }
        let job = job();
        let added = match queue.jobs.back_mut() {
            Some(Queued { job: Ordered::PaneWrite(last), .. }) => last.append(job),
            _ => Err(job),
        };
        if let Err(job) = added {
            queue.jobs.push_back(Queued { job: Ordered::PaneWrite(job), route: None });
        }
        queue.pane_write_bytes += charge;
        self.notify(&mut queue);
        PaneWriteEnqueue::Queued
    }

    fn notify(&self, queue: &mut Queue) {
        queue.serial += 1;
        // One wake suffices even when more work arrives before the worker can run.
        let _ = self.wake.try_send(());
    }

    pub(super) fn pane_drop_pending(&self) -> bool {
        let queue = self.queue.lock().unwrap();
        queue.pane_drop_active || queue.jobs.iter().any(|queued| matches!(queued.job, Ordered::PaneDrop(_)))
    }

    pub(super) fn close_pending(&self) -> bool {
        let queue = self.queue.lock().unwrap();
        queue.close_active || queue.jobs.iter().any(|queued| matches!(queued.job, Ordered::Close(..)))
    }

    pub(super) fn serial(&self) -> u64 {
        self.queue.lock().unwrap().serial
    }

    pub(super) fn cancel_drag(&self, gesture: &Gesture) {
        self.queue.lock().unwrap().cancel_drag(gesture);
    }

    pub(super) fn cancel_drags(&self) {
        self.retain_drags(|_| false);
    }

    pub(super) fn retain_drags(&self, mut valid: impl FnMut(&crate::drag_resize::DragUpdate) -> bool) {
        self.queue.lock().unwrap().jobs.retain(|queued| match &queued.job {
            Ordered::DragResize(update) if !valid(update) => {
                update.gesture.cancel();
                false
            }
            _ => true,
        });
    }
}

impl OrderedRx {
    async fn recv<T>(
        &mut self,
        submit_drag: impl Fn(&crate::drag_resize::DragUpdate) -> T,
    ) -> Option<(Queued, Option<T>)> {
        loop {
            let next = {
                let mut queue = self.queue.lock().unwrap();
                queue.pop().map(|job| {
                    // Replacement and scope invalidation must see every resize until it is sent.
                    let answer = match &job.job {
                        Ordered::DragResize(update) => update.gesture.submit_if_live(|| {
                            #[cfg(test)]
                            if let Some(before_submit) = self.before_drag_submit.take() {
                                before_submit();
                            }
                            submit_drag(update)
                        }),
                        Ordered::Close(..) => {
                            queue.close_active = true;
                            None
                        }
                        Ordered::PaneDrop(_) => {
                            queue.pane_drop_active = true;
                            None
                        }
                        _ => None,
                    };
                    (job, answer)
                })
            };
            if next.is_some() {
                return next;
            }
            self.wake.recv().await?;
        }
    }

    fn cancel_drag(&self, gesture: &Gesture) {
        self.queue.lock().unwrap().cancel_drag(gesture);
    }

    fn discard_pane_input(&self, failed: FailedPaneInput) {
        let pane = Arc::new(failed);
        let mut check = None;
        for Queued { job, .. } in &mut self.queue.lock().unwrap().jobs {
            if let Ordered::KeyAfterFocus { key, discard, .. } = job {
                match key.target(pane.connection, &pane.session) {
                    Some(QueuedKeyTarget::Pane(block)) if block == pane.block => discard.certain = true,
                    Some(QueuedKeyTarget::Focus) if !discard.certain => {
                        let check = check.get_or_insert_with(|| {
                            Arc::new(PasteFocusCheck { pane: pane.clone(), matches: OnceCell::new() })
                        });
                        discard.checks.push(check.clone());
                    }
                    _ => {}
                }
            } else {
                if let Ordered::PanePaste(later) = job {
                    later.discard_text_after(&pane);
                }
                // Only adjacent keys can share a focus check; navigation may or may not move focus.
                check = None;
                if let Ordered::PaneWrite(write) = job {
                    write.discard_after(&pane);
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn try_recv(&mut self) -> Result<Ordered, mpsc::error::TryRecvError> {
        use mpsc::error::TryRecvError;
        self.queue
            .lock()
            .unwrap()
            .pop()
            .map(|queued| queued.job)
            .ok_or_else(|| if self.wake.is_closed() { TryRecvError::Disconnected } else { TryRecvError::Empty })
    }
}

#[cfg(test)]
impl OrderedTx {
    pub(super) fn before_pane_write(&self, f: impl FnOnce() + Send + 'static) {
        self.queue.lock().unwrap().before_pane_write = Some(Box::new(f));
    }

    pub(super) fn locked_for_submission(&self) -> bool {
        matches!(self.queue.try_lock(), Err(std::sync::TryLockError::WouldBlock))
    }

    pub(super) fn pending(&self) -> usize {
        self.queue.lock().unwrap().jobs.len()
    }
}

#[derive(Default)]
pub(super) struct PasteKeyDiscard {
    certain: bool,
    checks: Vec<Arc<PasteFocusCheck>>,
}

struct PasteFocusCheck {
    pane: Arc<FailedPaneInput>,
    matches: OnceCell<bool>,
}

impl PasteKeyDiscard {
    async fn should_discard(&self, worker: &Control) -> bool {
        if self.certain {
            return true;
        }
        for check in &self.checks {
            let pane = &check.pane;
            if *check
                .matches
                .get_or_init(|| async {
                    // Only a confirmed move to a different pane makes these older keys safe to send.
                    let view = worker
                        .call_seq_on_connection_within(
                            pane.connection,
                            "session.view",
                            json!({"session_id": pane.session}),
                            Duration::from_secs(5),
                        )
                        .await;
                    view.ok()
                        .and_then(|(view, _)| session::focused_block(&session::unwrap_view(view)))
                        .is_none_or(|block| block == pane.block)
                })
                .await
            {
                return true;
            }
        }
        false
    }
}

impl Drop for OrderedRx {
    fn drop(&mut self) {
        let jobs = {
            let mut queue = self.queue.lock().unwrap();
            queue.closed = true;
            std::mem::take(&mut queue.jobs)
        };
        drop(jobs);
    }
}

fn reconcile_view(
    worker: &Control,
    control_id: u64,
    connection: u64,
    session: String,
    replies: &mpsc::UnboundedSender<Msg>,
) {
    // If the socket is gone, reconnect does its own view read. Otherwise let this read
    // run without adding another deadline to the ordered focus queue.
    let answer = worker.request_on_connection(connection, "session.view", json!({"session_id": session}));
    let replies = replies.clone();
    tokio::spawn(async move {
        if let Ok(view) = answer.await {
            let _ = replies.send(Msg::View { control_id, connection, session, view });
        }
    });
}

#[derive(Clone, Copy)]
struct BulkMemory {
    batch: u64,
    kind: BulkKind,
    completed: usize,
}

fn group_focus_request<'a>(
    origin: Option<&'a crate::history::Location>,
    kind: Option<BulkKind>,
    total: usize,
    restored: &[UndoOutcome],
    unanswered: bool,
) -> Option<(&'a str, FocusRequest)> {
    if total <= 1 || restored.is_empty() || unanswered {
        return None;
    }
    let origin = origin?;
    let same_session = restored.iter().all(|outcome| {
        matches!(
            outcome,
            UndoOutcome::Restored { session, .. } | UndoOutcome::RestoredPane { session, .. }
                if session == &origin.session
        )
    });
    // An origin taken before the closes settled can name a member; focusing it would undo nothing.
    let origin_restored = restored.iter().any(|outcome| match outcome {
        UndoOutcome::Restored { tab: Some(tab), .. } => tab == &origin.tab,
        UndoOutcome::RestoredPane { block, .. } => block == &origin.pane,
        _ => false,
    });
    if !same_session || origin_restored {
        return None;
    }
    let request = match kind? {
        BulkKind::Tabs => FocusRequest::Window(origin.tab.clone()),
        BulkKind::Panes => FocusRequest::Block(origin.pane.clone()),
    };
    Some((&origin.session, request))
}

pub(super) async fn run_ordered(
    mut rx: OrderedRx,
    worker: Control,
    attachments: Attachments,
    replies: mpsc::UnboundedSender<Msg>,
    control_id: u64,
) {
    let mut stall = Stall::default();
    let mut last_bulk: Option<BulkMemory> = None;
    while let Some((Queued { job, route }, answer)) = rx
        .recv(|update| {
            let (method, payload) = update.request();
            (method, worker.request_on_connection(update.generation, method, payload))
        })
        .await
    {
        let (method, result, report_error) = match job {
            Ordered::Call(method, payload) => {
                let Some(answer) = FocusRoute::submit(route, || worker.request(&method, payload)) else { continue };
                (method, answer.await, false)
            }
            Ordered::RemoteCall(connection, method, payload) => {
                let Some(answer) =
                    FocusRoute::submit(route, || worker.request_on_connection(connection, &method, payload))
                else {
                    continue;
                };
                (method, answer.await, false)
            }
            Ordered::DragResize(update) => {
                let Some((method, answer)) = answer else { continue };
                let result = answer.await.and_then(|v| {
                    v["revision"].as_u64().ok_or_else(|| anyhow::anyhow!("{method}: resize reply has no revision"))
                });
                let notice = match &result {
                    // The pane window records its own warning, independent of Main's toast throttle.
                    _ if update.gesture.layer_stage => None,
                    Err(error) if control::is_unanswered(error) => {
                        if update.gesture.is_cancelled() {
                            None
                        } else {
                            stall.toast(method, error)
                        }
                    }
                    _ => {
                        stall.clear();
                        None
                    }
                };
                if result.is_err() {
                    // The server may still apply an unanswered resize. Don't send any more for this gesture.
                    rx.cancel_drag(&update.gesture);
                }
                let _ = replies.send(Msg::DragResizeResult { control_id, update, result, unanswered_notice: notice });
                continue;
            }
            Ordered::PaneDrop(job) => {
                job.run(&worker, &replies, control_id).await;
                rx.queue.lock().unwrap().pane_drop_active = false;
                continue;
            }
            Ordered::FloatTab(job) => {
                job.run(&replies).await;
                continue;
            }
            Ordered::PresenterLayout(job) => {
                job.run(&worker, &replies).await;
                continue;
            }
            Ordered::QuickDock { source, anchor, payload } => {
                let worker = worker.clone();
                let method = "session.move_block";
                let answer = source
                    .submit(&replies, move |ws, source| {
                        use super::presenter_layout::has_block;
                        let layers = ws.stage_tab()?.raw()["layers"].as_array()?;
                        (anchor.is_current(ws)
                            && layers.iter().any(|layer| has_block(layer, "floating", &source.block))
                            && layers.iter().any(|layer| has_block(layer, "tiled", &anchor.block)))
                        .then(|| worker.request_on_connection(source.connection, method, payload))
                    })
                    .await;
                let Some(answer) = answer else { continue };
                (method.to_owned(), answer.await, false)
            }
            Ordered::TiledHover(job) => {
                job.run(&worker, &replies).await;
                continue;
            }
            Ordered::SetTheme { connection, payload } => {
                let result = worker.call_on_connection(connection, "block.method", payload).await;
                ("block.method".to_owned(), result, false)
            }
            Ordered::CancelledTab(sent) => {
                let _ = sent.send(());
                continue;
            }
            Ordered::Focus { connection, call, sent, completed, ignore_missing, error_notice } => {
                let selects_block = matches!(call.selection(), Some(FocusRequest::Block(_)));
                let method = call.method();
                let answer = if let Some(focus) = completed.as_ref()
                    && let Some(target) = focus.surface.clone()
                {
                    let worker = worker.clone();
                    let submit = move || {
                        FocusRoute::submit(route, || {
                            worker.request_on_connection(connection, method, call.into_payload())
                        })
                    };
                    if selects_block && focus.directional {
                        target.submit_directional_focus(&replies, submit).await
                    } else if method == "client.action" {
                        target.submit_binding(&replies, focus, submit).await
                    } else {
                        target.submit(&replies, move |_, _| submit()).await
                    }
                } else {
                    FocusRoute::submit(route, || worker.request_on_connection(connection, method, call.into_payload()))
                };
                let Some(answer) = answer else {
                    if selects_block
                        && let Some(focus) = completed
                        && let Some(SurfaceKey::Presenter(token)) =
                            focus.surface.as_ref().map(SurfaceTarget::surface_key)
                    {
                        let cancelled = CancelledPresenterFocus { token, receipt: focus.reply.subscribe() };
                        let _ = replies.send(Msg::PresenterFocusCancelled(cancelled));
                    }
                    continue;
                };
                let presenter = completed.as_ref().is_some_and(|focus| focus.read.is_some());
                let failure_notice = completed.as_ref().and_then(|focus| focus.failure_notice);
                let quiet = completed.as_ref().and_then(|focus| focus.hold.as_ref()).map(|hold| hold.quiet());
                // A script can change focus any time before it finishes running.
                let script = if presenter && method == "client.action" {
                    Some(sent)
                } else {
                    let _ = sent.send(());
                    None
                };
                let result = answer.await;
                let reported = if let Some(completed) = completed {
                    if presenter {
                        completed.finish_presenter(method, &result, &worker, &replies).await
                    } else {
                        completed.finish(&result, &worker, &replies)
                    }
                } else {
                    false
                };
                if let Some(sent) = script {
                    let _ = sent.send(());
                }
                if let Some(notice) = error_notice {
                    if result.is_err() {
                        let _ = replies.send(Msg::Status(notice.to_owned()));
                    }
                    continue;
                }
                let report = !reported && (!ignore_missing || !result.as_ref().is_err_and(focus_target_gone));
                // A directional hold that held keys says the move failed in its own notice.
                if report
                    && result.is_err()
                    && quiet.is_some_and(|quiet| quiet.load(std::sync::atomic::Ordering::Relaxed))
                {
                    continue;
                }
                if report
                    && result.is_err()
                    && let Some(notice) = failure_notice
                {
                    let _ = replies.send(Msg::Status(notice.into()));
                    continue;
                }
                (method.to_owned(), result, report)
            }
            Ordered::PostRestoreView { token, connection, session } => {
                // Read after the ordered mutations, not from a view already in flight at Restore.
                let view = worker
                    .call_on_connection(connection, "session.view", json!({"session_id": session}))
                    .await
                    .ok()
                    .map(session::unwrap_view)
                    .filter(|view| {
                        view["revision"].is_u64()
                            && rex_core::view::SessionView::of(view).supersedes(&session, 0)
                            && matches!(view.get("windows"), Some(Value::Array(_) | Value::Null))
                    });
                let _ = replies.send(Msg::PostRestoreView { token, control_id, connection, session, view });
                continue;
            }
            Ordered::BindingKey { key, answered, focus } => {
                if let Some(target) = focus.surface.clone() {
                    // A binding already has a reserved lane slot. Release it on this UI turn;
                    // dropping the deferred key instead cancels the slot.
                    if target.submit_binding(&replies, &focus, move || key.send().now_or_never()).await.is_none() {
                        continue;
                    }
                } else {
                    // A move's reply may have raised the floor while this binding waited behind it.
                    let (clear, cleared) = oneshot::channel();
                    let check = move |ws: &Workspace| {
                        if !ws.binding_below_directional_floor(SurfaceKey::Main) {
                            let _ = clear.send(());
                        }
                    };
                    if replies.send(Msg::SubmitSurface(Box::new(check))).is_err() || cleared.await.is_err() {
                        continue;
                    }
                    key.send().await;
                }
                focus.observe(&worker, &replies, answered.await == Ok(false)).await;
                continue;
            }
            Ordered::KeyAfterFocus { key, focus, sent, discard } => {
                // The focus request may have gone directly to Rex, outside this queue.
                let confirmed = match focus {
                    Some(mut reply) => {
                        reply.wait_for(|view| matches!(view, Some(super::FocusView::Confirmed(_)))).await.is_ok()
                    }
                    None => true,
                };
                // Keep a discarded key's receipt in order so later focus cannot pass surviving input.
                if !confirmed || discard.should_discard(&worker).await {
                    key.discard();
                } else {
                    key.send().await;
                }
                let _ = sent.send(());
                continue;
            }
            Ordered::PanePaste(paste) => {
                if let Some(failed) = paste.run(&worker, control_id, &replies).await {
                    rx.discard_pane_input(failed);
                }
                continue;
            }
            Ordered::PaneWrite(mut write) => {
                if let Some(failed) = write.run().await {
                    rx.discard_pane_input(failed);
                }
                continue;
            }
            Ordered::MoveTab(job, focus) => {
                let unknown = job.run(&worker).await;
                if let Some(focus) = focus {
                    focus.observe(&worker, &replies, unknown).await;
                }
                continue;
            }
            Ordered::TransferTab(job, focus) => {
                let unknown = job.run(&worker, &replies, control_id).await;
                if let Some(focus) = focus {
                    focus.observe(&worker, &replies, unknown).await;
                }
                continue;
            }
            Ordered::Close(close, focus) => {
                let stamp = close.bulk().zip(close.close_others_kind());
                let run = close.run_close(&replies, &attachments).await;
                rx.queue.lock().unwrap().close_active = false;
                match stamp {
                    Some((batch, kind)) => match &mut last_bulk {
                        Some(memory) if memory.batch == batch => {
                            memory.completed += usize::from(run.completed);
                        }
                        _ => {
                            last_bulk = Some(BulkMemory { batch, kind, completed: usize::from(run.completed) });
                        }
                    },
                    None => last_bulk = None,
                }
                if let Some(focus) = focus {
                    focus.observe(&worker, &replies, run.outcome_unknown).await;
                }
                continue;
            }
            Ordered::Navigate(job) => {
                job.run(&attachments, &replies).await;
                continue;
            }
            Ordered::NewShell { connection, session, method, has_command, create, pick, settled, completed } => {
                let Some(result) = create.await else { continue };
                let failure_notice = completed.failure_notice;
                let origin = completed.surface.clone();
                let revision = result.as_ref().map(|created| created.revision);
                if matches!(revision, Ok(None)) && completed.read.is_some() {
                    completed.observe(&worker, &replies, false).await;
                } else {
                    completed.finish_revision(revision);
                }
                if let Some(navigation) = pick {
                    let created = result.as_ref().ok().and_then(|r| r.window_id.clone().zip(r.revision));
                    let _ = replies.send(Msg::MainTabCreated { control_id, connection, navigation, created });
                }
                if let Err(error) = result {
                    let unconfirmed = session::create::is_create_unconfirmed(&error);
                    let notice = if let (Some(origin), Some(text)) = (origin, failure_notice) {
                        if unconfirmed {
                            reconcile_view(&worker, control_id, connection, session, &replies);
                        }
                        Msg::PaneWindowNotice { origin, text, fallback: unconfirmed }
                    } else if unconfirmed && let Some(thing) = super::CreatedThing::for_method(method) {
                        reconcile_view(&worker, control_id, connection, session, &replies);
                        Msg::CreateUnconfirmed { control_id, text: thing.unconfirmed(&error) }
                    } else if let Some(notice) = failure_notice {
                        Msg::Status(notice.into())
                    } else {
                        let error = super::shell_creation_error(method, has_command, error);
                        Msg::Status(super::creation_error_toast(&error))
                    };
                    let _ = replies.send(notice);
                }
                let _ = settled.send(());
                continue;
            }
            Ordered::UndoClose { connection, navigation, sent, settled, focus, origin } => {
                let memory = last_bulk.take().filter(|memory| memory.completed > 0);
                let total = memory.map_or(1, |memory| memory.completed);
                let kind = memory.map(|memory| memory.kind);
                if let Ok(mut attach) = attachments.begin(connection).await {
                    let mut sent = Some(sent);
                    let mut unknown = false;
                    let mut single = None;
                    let mut restored = Vec::new();
                    let mut unanswered = false;
                    let mut failure = None;
                    for _ in 0..total {
                        let answer = worker.request_on_connection(connection, session::close::UNDO_METHOD, json!({}));
                        if let Some(sent) = sent.take() {
                            let _ = sent.send(());
                        }
                        let result = answer.await;
                        match result {
                            Ok(value) => {
                                stall.clear();
                                let outcome = undo_result(Ok(value));
                                if total == 1 {
                                    single = Some(outcome);
                                } else {
                                    match outcome {
                                        outcome @ (UndoOutcome::Restored { .. } | UndoOutcome::RestoredPane { .. }) => {
                                            restored.push(outcome);
                                        }
                                        UndoOutcome::Failed(message) => {
                                            failure = Some(message);
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Err(e) if control::is_unanswered(&e) => {
                                unknown = true;
                                unanswered = true;
                                if total == 1 {
                                    single = stall.toast("Undo Close", &e).map(UndoOutcome::Failed);
                                } else {
                                    let _ = stall.toast("Undo Close", &e);
                                }
                                break;
                            }
                            Err(e) => {
                                stall.clear();
                                unknown |= control::is_outcome_unknown(&e);
                                let outcome = undo_result(Err(e));
                                if total == 1 {
                                    single = Some(outcome);
                                } else if let UndoOutcome::Failed(message) = outcome {
                                    failure = Some(message);
                                    break;
                                }
                            }
                        }
                    }
                    let focus_request = group_focus_request(origin.as_ref(), kind, total, &restored, unanswered);
                    let outcome = if total == 1 {
                        single
                    } else if restored.is_empty() && !unanswered && failure.is_none() {
                        Some(UndoOutcome::Empty)
                    } else {
                        kind.map(|kind| UndoOutcome::Group { kind, total, restored, unanswered, failure })
                    };
                    if let Some((session, request)) = focus_request {
                        // Best effort: if it fails, focus stays on what the last undo reopened.
                        let focused =
                            worker.request_on_connection(connection, request.method(), request.payload(session)).await;
                        unknown |= focused.as_ref().is_err_and(control::is_outcome_unknown);
                    }
                    if let Some(focus) = focus {
                        focus.observe(&worker, &replies, unknown).await;
                    }
                    if let Some(outcome) = outcome {
                        let empty = matches!(outcome, UndoOutcome::Empty);
                        // Keep remote focus blocked until the workspace handles the restore.
                        let _ = replies.send(Msg::UndoFinished { connection, navigation, outcome, settled });
                        if empty {
                            attach.clear_history().await;
                        }
                    }
                }
                continue;
            }
            Ordered::MoveToNewTab { connection, session, block, create, focus } => {
                let moved = match create {
                    Ok(create) => session::move_to_new_window(&worker, connection, &session, &block, create).await,
                    Err(error) => Err(error),
                };
                if let Some(focus) = focus {
                    focus.observe(&worker, &replies, moved.as_ref().is_err_and(control::is_outcome_unknown)).await;
                }
                if moved.as_ref().is_err_and(session::create::is_create_unconfirmed) {
                    reconcile_view(&worker, control_id, connection, session, &replies);
                }
                let msg = match moved {
                    Err(e) if session::create::unconfirmed_create_method(&e).is_some() => {
                        let text = super::CreatedThing::Tab.unconfirmed(&e);
                        let _ = replies.send(Msg::CreateUnconfirmed { control_id, text });
                        None
                    }
                    Err(e) if control::is_unanswered(&e) => {
                        stall.toast("Move Pane to New Tab", &e.context("Could not confirm the outcome"))
                    }
                    Err(e) if control::is_outcome_unknown(&e) => {
                        Some(format!("Could not confirm the move to a new tab (outcome unknown): {e:#}"))
                    }
                    Err(e) => Some(format!("Couldn't move the pane to a new tab: {}", super::creation_error_toast(&e))),
                    Ok(()) => None,
                };
                if let Some(text) = msg {
                    let _ = replies.send(Msg::Status(text));
                }
                continue;
            }
            Ordered::MoveIntoCurrentTab { connection, session, blocks, anchor, focus } => {
                let moved = session::move_into_window(&worker, connection, &session, &blocks, &anchor).await;
                if let Some(focus) = focus {
                    focus.observe(&worker, &replies, moved.as_ref().is_err_and(control::is_outcome_unknown)).await;
                }
                let msg = match moved {
                    Err(e) if control::is_unanswered(&e) => stall.toast("Move into Current Tab", &e),
                    Err(e) => Some(format!("Couldn't move the panes here: {e:#}")),
                    Ok(_) => None,
                };
                if let Some(text) = msg {
                    let _ = replies.send(Msg::Status(text));
                }
                continue;
            }
        };
        let msg = match result {
            Err(e) if control::is_unanswered(&e) => stall.toast(&method, &e).map(Msg::Status),
            Err(e) if method == "client.action" && control::rpc_error_kind(&e) == Some(control::RpcKind::TimedOut) => {
                stall.clear();
                Some(Msg::Status("Rex ran out of time. Check for changes before trying again.".into()))
            }
            Err(e) if report_error => {
                stall.clear();
                Some(Msg::Status(format!("{method}: {e:#}")))
            }
            // A script's action can hand this client actions to
            // perform, and its failure is the user's to see.
            result => {
                stall.clear();
                (method == "client.action").then(|| match result {
                    Ok(v) => Msg::ClientActions(v["client_actions"].as_array().cloned().unwrap_or_default()),
                    Err(e) => Msg::Status(format!("{e:#}")),
                })
            }
        };
        if let Some(msg) = msg {
            let _ = replies.send(msg);
        }
    }
}

impl Workspace {
    // Menus and pending picks can submit RPCs without dispatching a command.
    // Dedicated attachment and split jobs have their own lease checks.
    pub(super) fn allows_quick_rpc(&self, method: &str, payload: &Value) -> bool {
        if !self.is_quick_terminal() {
            return true;
        }
        if payload["session_id"].as_str().is_some_and(|id| id != self.shown_id()) {
            return false;
        }
        let here = |field: &str| {
            payload[field].as_str().is_some_and(|id| self.surface_presents(super::presenters::Presenter::Main, id))
        };
        match method {
            "session.focus_block"
            | "session.float_block"
            | "session.zoom_block"
            | "session.set_block_label"
            | "block.close" => here("block_id"),
            "session.move_block" => here("block_id") && here("anchor_block_id"),
            session::PaneResize::METHOD => here("before_block_id") && here("after_block_id"),
            "session.set_layer_state" => payload["layer_id"].as_str().is_some_and(|id| {
                self.stage_tab().is_some_and(|tab| {
                    tab.raw()["layers"]
                        .as_array()
                        .is_some_and(|layers| layers.iter().any(|layer| layer["layer_id"] == id))
                })
            }),
            "session.view" | "session.list" | "session.list_blocks" => true,
            _ => !method.starts_with("session."),
        }
    }

    /// Calls a method in the background. Its effect comes back as events,
    /// and a failure shows as a toast.
    pub fn call(&self, method: &str, payload: Value) {
        if !self.allows_quick_rpc(method, &payload) {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        let route = if uses_server_focus(method, &payload) {
            if self.main_stage_requires_address() {
                return;
            }
            self.ordered_tx.as_ref().map(OrderedTx::focus_route)
        } else {
            None
        };
        let (tx, method) = (self.msg_tx.clone(), method.to_owned());
        // Keep menu and keyboard reorders on their usual RPC path while making
        // an in-flight reorder visible to the transfer eligibility check.
        let reorder = (method == "session.move_window").then(|| self.tab_transfers.track_direct_reorder());
        let connection = self.remote_control.dispatch_connection();
        self.rt.spawn(async move {
            let result = match connection {
                Some(connection) => {
                    let Some(answer) =
                        FocusRoute::submit(route, || ctl.request_on_connection(connection, &method, payload))
                    else {
                        return;
                    };
                    answer.await
                }
                None => {
                    let Some(answer) = FocusRoute::submit(route, || ctl.request(&method, payload)) else { return };
                    answer.await
                }
            };
            if let Err(e) = result {
                let _ = tx.send(Msg::Status(format!("{method}: {e:#}")));
            }
            if let Some(reorder) = reorder {
                drop(reorder);
                let _ = tx.send(Msg::DirectTabReorderSettled);
            }
        });
    }

    /// Like `call`, but in order with the other ordered calls.
    pub fn call_ordered(&self, method: &str, payload: Value) {
        if !self.allows_quick_rpc(method, &payload)
            || (self.main_stage_requires_address() && uses_server_focus(method, &payload))
        {
            return;
        }
        if let Some(tx) = &self.ordered_tx {
            let job = if self.is_quick_terminal() && method == "session.move_block" {
                let target = |field: &str| self.quick_pane_target(payload[field].as_str()?);
                let Some(source) = target("block_id") else { return };
                let Some(anchor) = target("anchor_block_id") else { return };
                if self.remote_control.dispatch_connection().is_some_and(|epoch| epoch != source.connection) {
                    return;
                }
                Ordered::QuickDock { source, anchor, payload }
            } else {
                match self.remote_control.dispatch_connection() {
                    Some(connection) => Ordered::RemoteCall(connection, method.to_owned(), payload),
                    None => Ordered::Call(method.to_owned(), payload),
                }
            };
            let _ = tx.send(job);
        }
    }
}

#[cfg(test)]
mod bulk_undo_tests;
#[cfg(test)]
mod tests;
