use std::{collections::HashSet, future::Future, pin::Pin, sync::Arc};

use gpui_kit::{Pixels, Point};
use rex_core::{
    control::{self, Control},
    session::{
        self,
        create::{Create, NewSplit, NewWindow, is_create_unconfirmed},
    },
    tunnel::lists_flavor,
    view::{SessionView, Window},
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{Capture, Target, Zone, tiled_contains};
use crate::workspace::{Msg, Ordered, SurfaceKey, Workspace, file_drag};

mod cross_tab;
pub(crate) use cross_tab::PendingDrops;
use cross_tab::{CrossFirst, CrossPlan, FocusUnconfirmed, Placement};

const VIEW: &str = "session.view";
const MOVE: &str = "session.move_block";
const FLOAT: &str = "session.float_block";
const SWAP: &str = "session.swap_blocks";
const NEW_SPLIT: &str = NewSplit::METHOD;
const NEW_WINDOW: &str = NewWindow::METHOD;
const CLOSE: &str = "block.close";
const FOCUS: &str = "session.focus_block";
const FOCUS_WINDOW: &str = "session.focus_window";

#[derive(Clone, Copy, Default)]
pub(in crate::workspace) struct Capabilities {
    pub move_block: bool,
    pub swap_blocks: bool,
    pub focus_window: bool,
}

pub(crate) struct MethodCache {
    control_id: u64,
    connection: u64,
    methods: HashSet<String>,
    shell: bool,
    /// The server's host, when it can say which files a drag holds.
    file_host: Option<String>,
}

impl MethodCache {
    #[cfg(test)]
    pub(in crate::workspace) fn test_methods(control_id: u64, connection: u64) -> Self {
        Self {
            control_id,
            connection,
            methods: [VIEW, MOVE, FLOAT, SWAP, FOCUS, FOCUS_WINDOW].map(str::to_owned).into(),
            shell: false,
            file_host: None,
        }
    }

    fn pending(control_id: u64, connection: u64) -> Self {
        Self { control_id, connection, methods: HashSet::new(), shell: false, file_host: None }
    }

    pub(in crate::workspace) fn matches(&self, control_id: u64, connection: u64) -> bool {
        self.control_id == control_id && self.connection == connection
    }

    pub(in crate::workspace) fn set_shell(&mut self, shell: bool) {
        self.shell = shell;
    }

    fn needs_creator_list(&self) -> bool {
        self.supports_cross_tab() && self.has(CLOSE) && (self.has(NEW_WINDOW) || self.has(NEW_SPLIT))
    }

    /// Returns whether the server lists the lookup a file drag needs.
    async fn fetch(&mut self, ctl: &Control) -> bool {
        let Ok(help) = ctl.call_on_connection(self.connection, "help.all", json!({})).await else { return false };
        // These are session methods, not methods contributed by a block creator.
        self.methods = help["methods"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|method| method["name"].as_str().map(str::to_owned))
            .collect();
        help["block_types"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|block| block["methods"].as_array().into_iter().flatten())
            .any(|method| method["invoke"]["method"] == file_drag::METHOD)
    }

    fn has(&self, method: &str) -> bool {
        self.methods.contains(method)
    }

    fn supports_cross_tab(&self) -> bool {
        [VIEW, MOVE, FOCUS].into_iter().all(|method| self.has(method))
    }

    fn supports(&self, placement: &Placement) -> bool {
        self.supports_cross_tab()
            && match placement {
                Placement::Beside { .. } => true,
                Placement::Wrap { .. } => self.shell && self.has(NEW_SPLIT) && self.has(CLOSE),
                Placement::NewTab => self.shell && self.has(NEW_WINDOW) && self.has(CLOSE),
            }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            move_block: self.has(MOVE),
            swap_blocks: self.has(SWAP),
            focus_window: self.has(FOCUS_WINDOW) && self.has(VIEW),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Split { direction: &'static str, side: &'static str },
    Swap,
}

impl Action {
    fn from_zone(zone: Zone, cross_tab: bool) -> Self {
        let (direction, side) = match zone {
            Zone::Left => ("horizontal", "before"),
            Zone::Right => ("horizontal", "after"),
            Zone::Top => ("vertical", "before"),
            Zone::Bottom => ("vertical", "after"),
            Zone::Middle if cross_tab => ("horizontal", "before"),
            Zone::Middle => return Self::Swap,
        };
        Self::Split { direction, side }
    }

    fn supported(self, capabilities: Capabilities) -> bool {
        match self {
            Self::Split { .. } => capabilities.move_block,
            Self::Swap => capabilities.swap_blocks,
        }
    }
}

#[derive(Clone)]
enum Route {
    Tile { window: String, block: String, action: Action },
    Tab { window: String },
    NewTab,
}

impl Route {
    fn window(&self) -> Option<&str> {
        match self {
            Self::Tile { window, .. } | Self::Tab { window } => Some(window),
            Self::NewTab => None,
        }
    }
}

#[derive(Clone)]
pub struct PaneDrop {
    surface: SurfaceKey,
    connection: u64,
    session: String,
    origin: String,
    active: String,
    hover_to: Option<String>,
    source: String,
    route: Route,
    release_at: Option<Point<Pixels>>,
    pending: Option<u64>,
    focus_order: Option<Arc<oneshot::Sender<()>>>,
}

type Answer = Pin<Box<dyn Future<Output = anyhow::Result<CrossFirst>> + Send>>;

pub struct Submission {
    answer: Answer,
    cross: Option<CrossPlan>,
}

pub enum CrossView {
    Skipped,
    Final(Value),
    NeedsRecovery,
    Recovered(Option<Value>),
}

pub enum Update {
    Methods(MethodCache),
    /// The host whose files a drag can name. It follows the methods, so a slow answer delays only file drags.
    FileHost {
        control_id: u64,
        connection: u64,
        host: Option<String>,
    },
    Ready {
        control_id: u64,
        job: PaneDrop,
        preflight: Value,
        ready: oneshot::Sender<Submission>,
    },
    Holder {
        control_id: u64,
        pending: u64,
        block: String,
        window: Option<String>,
        noted: oneshot::Sender<()>,
    },
    CrossFinished {
        control_id: u64,
        job: PaneDrop,
        view: CrossView,
        error: Option<String>,
    },
    Failed {
        surface: SurfaceKey,
        control_id: u64,
        connection: u64,
        session: String,
        rejected_source: Option<String>,
        message: String,
    },
}

fn tiled_layer(window: Window<'_>) -> Option<&Value> {
    window.raw()["layers"].as_array()?.iter().find(|layer| layer["kind"] == "tiled")
}

impl PaneDrop {
    #[cfg(test)]
    pub(super) fn test_tab_destination(&self) -> Option<&str> {
        match &self.route {
            Route::Tab { window } => Some(window),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn test_split(&self) -> Option<(&'static str, &'static str)> {
        match &self.route {
            Route::Tile { action: Action::Split { direction, side }, .. } => Some((direction, side)),
            _ => None,
        }
    }

    fn is_cross_tab(&self) -> bool {
        self.route.window() != Some(self.origin.as_str())
    }

    fn matches_view(&self, view: SessionView<'_>) -> bool {
        view.supersedes(&self.session, 0)
            && view.active_window_id().is_some_and(|id| id == self.active || self.hover_to.as_deref() == Some(id))
            && view.window(&self.origin).is_some_and(|w| !super::zoomed(w) && tiled_contains(w, &self.source))
            && match &self.route {
                Route::Tile { window, block, .. } => {
                    self.source != *block
                        && self.active == *window
                        && view.window(window).is_some_and(|w| !super::zoomed(w) && tiled_contains(w, block))
                }
                Route::Tab { window } => self.origin != *window && Placement::on_tab(view, window).is_some(),
                Route::NewTab => true,
            }
    }

    fn matches_workspace(&self, ws: &Workspace) -> bool {
        ws.current_control(self.connection)
            && ws.last_direct_epoch() == self.connection
            && ws.shown_id() == self.session
            && !ws.was_destroyed()
            && !ws.terminals.is_suppressed(&self.source)
            && (ws.main_tab_id() == Some(&self.active) || ws.main_tab_id() == self.hover_to.as_deref())
            && self.matches_view(ws.snapshot())
    }

    fn supported(&self, ws: &Workspace, cross: Option<&CrossPlan>) -> bool {
        if let Some(cross) = cross {
            ws.pane_drop_method_cache().is_some_and(|cache| cache.supports(&cross.placement))
                && cross.placement.anchor_block().is_none_or(|block| !ws.terminals.is_suppressed(block))
        } else {
            !self.is_cross_tab()
                && matches!(&self.route, Route::Tile { block, action, .. }
                if !ws.terminals.is_suppressed(block) && action.supported(ws.pane_drop_capabilities()))
        }
    }

    fn move_payload(&self, anchor: &str, direction: &str, side: &str) -> Value {
        json!({
            "session_id": self.session, "block_id": self.source, "anchor_block_id": anchor,
            "direction": direction, "side": side, "ratio": 0.5,
        })
    }

    fn submit(&self, ctl: &Control, cross: Option<CrossPlan>) -> Submission {
        let answer = if let Some(plan) = &cross {
            plan.placement.first(self, ctl)
        } else {
            let Route::Tile { block, action, .. } = &self.route else { unreachable!("cross-tab drop has no plan") };
            let (method, payload) = match action {
                Action::Split { direction, side } => (MOVE, self.move_payload(block, direction, side)),
                Action::Swap => {
                    (SWAP, json!({"session_id": self.session, "block_id": self.source, "other_block_id": block}))
                }
            };
            let reply = ctl.request_on_connection(self.connection, method, payload);
            Box::pin(async move { reply.await.map(|_| CrossFirst::Moved) })
        };
        Submission { answer, cross }
    }

    async fn read_view(&self, ctl: &Control) -> anyhow::Result<Value> {
        ctl.call_on_connection(self.connection, VIEW, json!({"session_id": self.session}))
            .await
            .map(session::unwrap_view)
    }

    pub(in crate::workspace) async fn run(
        mut self,
        ctl: &Control,
        replies: &mpsc::UnboundedSender<Msg>,
        control_id: u64,
    ) {
        // Later UI focus requests must stay behind the whole transaction, not
        // just behind its first mutation.
        let _focus_order = self.focus_order.take();
        if ctl.connection() != self.connection || !ctl.is_up() {
            self.finish_cross(replies, control_id, CrossView::Skipped, None);
            return;
        }
        // Earlier ordered work can close or move a pane before this drop reaches the wire.
        let raw = match self.read_view(ctl).await {
            Ok(raw) => raw,
            Err(error) => {
                let message = format!("Couldn't check where to drop the pane: {error:#}");
                if self.is_cross_tab() {
                    self.finish_cross(replies, control_id, CrossView::Skipped, Some(message));
                } else {
                    self.report_failure(replies, control_id, false, message);
                }
                return;
            }
        };
        let view = SessionView::of(&raw);
        if !self.matches_view(view) {
            self.finish_cross(replies, control_id, CrossView::Skipped, None);
            return;
        }
        let (ready, answer) = oneshot::channel();
        let update = Update::Ready { control_id, job: self.clone(), preflight: raw, ready };
        if replies.send(Msg::PaneDrop(update)).is_err() {
            return;
        }
        // Let the GUI recheck the shown session and submit in the same turn. The
        // worker waits for that exact reply before starting another ordered job.
        let Ok(Submission { answer, cross }) = answer.await else {
            self.finish_cross(replies, control_id, CrossView::Skipped, None);
            return;
        };
        let first = answer.await;
        if let Some(cross) = cross {
            let (view, error) = cross
                .finish(&self, ctl, first, |holder, window| {
                    let (noted, paused) = oneshot::channel();
                    if let Some(pending) = self.pending {
                        let _ = replies.send(Msg::PaneDrop(Update::Holder {
                            control_id,
                            pending,
                            block: holder.to_owned(),
                            window: window.map(str::to_owned),
                            noted,
                        }));
                    }
                    paused
                })
                .await;
            let create_notice = error.as_ref().and_then(|error| {
                let method = rex_core::session::create::unconfirmed_create_method(error)?;
                let thing = super::super::CreatedThing::for_method(method)?;
                Some(thing.unconfirmed(error))
            });
            let failure = if create_notice.is_none() { error.as_ref().map(drop_failure) } else { None };
            self.finish_cross(replies, control_id, view.map_or(CrossView::NeedsRecovery, CrossView::Final), failure);
            if let Some(text) = create_notice {
                let _ = replies.send(Msg::CreateUnconfirmed { control_id, text });
            }
            return;
        }
        let Err(error) = first else { return };
        let unknown = control::is_outcome_unknown(&error);
        self.report_failure(replies, control_id, !unknown, drop_failure(&error));
    }

    fn finish_cross(
        self,
        replies: &mpsc::UnboundedSender<Msg>,
        control_id: u64,
        view: CrossView,
        error: Option<String>,
    ) {
        if self.is_cross_tab() {
            let _ = replies.send(Msg::PaneDrop(Update::CrossFinished { control_id, job: self, view, error }));
        }
    }

    fn report_failure(self, replies: &mpsc::UnboundedSender<Msg>, control_id: u64, rejected: bool, message: String) {
        let _ = replies.send(Msg::PaneDrop(Update::Failed {
            surface: self.surface,
            control_id,
            connection: self.connection,
            session: self.session,
            rejected_source: rejected.then_some(self.source),
            message,
        }));
    }
}

fn drop_failure(error: &anyhow::Error) -> String {
    if let Some(focus) = error.downcast_ref::<FocusUnconfirmed>() {
        focus.to_string()
    } else if is_create_unconfirmed(error) {
        format!("The pane drop wasn't confirmed and wasn't sent again: {error:#}")
    } else {
        format!("Couldn't drop the pane: {}", super::super::creation_error_toast(error))
    }
}

impl Workspace {
    fn pane_drop_method_cache(&self) -> Option<&MethodCache> {
        self.pane_drop_methods
            .as_ref()
            .filter(|cache| cache.matches(self.incarnation(), self.accepted_epoch()))
            .filter(|cache| self.current_control(cache.connection))
    }

    pub(in crate::workspace) fn file_drag_host(&self) -> Option<&str> {
        self.pane_drop_method_cache()?.file_host.as_deref()
    }

    pub(in crate::workspace) fn pane_drop_capabilities(&self) -> Capabilities {
        self.pane_drop_method_cache().map_or_else(Capabilities::default, MethodCache::capabilities)
    }

    pub(in crate::workspace) fn float_tab_supported(&self, select: bool) -> bool {
        self.pane_drop_method_cache().is_some_and(|cache| {
            [VIEW, MOVE, FLOAT].into_iter().all(|method| cache.has(method)) && (!select || cache.has(FOCUS_WINDOW))
        })
    }

    pub(in crate::workspace) fn cross_tab_tile_drop_supported(&self) -> bool {
        self.pane_drop_method_cache().is_some_and(MethodCache::supports_cross_tab)
    }

    pub(in crate::workspace) fn tab_drop_supported(&self, window: &str) -> bool {
        Placement::on_tab(self.snapshot(), window).is_some_and(|placement| {
            placement.anchor_block().is_none_or(|block| !self.terminals.is_suppressed(block))
                && self.pane_drop_method_cache().is_some_and(|cache| cache.supports(&placement))
        })
    }

    pub(in crate::workspace) fn new_tab_drop_supported(&self) -> bool {
        self.pane_drop_method_cache().is_some_and(|cache| cache.supports(&Placement::NewTab))
    }

    pub(in crate::workspace) fn enqueue_pane_drop(&mut self, capture: &Capture, target: Target, at: Point<Pixels>) {
        let control_id = self.incarnation();
        if capture.incarnation != control_id {
            return;
        }
        let view = self.snapshot();
        let Some(active) = self.main_tab_id() else { return };
        let route = match target {
            Target::Tile { window, block, zone } => {
                let action = Action::from_zone(zone, capture.window != window);
                Route::Tile { window, block, action }
            }
            Target::Tab { window } => Route::Tab { window },
            Target::NewTab => Route::NewTab,
        };
        let mut job = PaneDrop {
            surface: capture.surface,
            connection: capture.connection,
            session: capture.session.clone(),
            origin: capture.window.clone(),
            active: active.to_owned(),
            hover_to: capture.hover.requested().map(str::to_owned),
            source: capture.source.clone(),
            route,
            release_at: Some(at),
            pending: None,
            focus_order: None,
        };
        if job.matches_workspace(self)
            && job.supported(self, CrossPlan::new(&job, view).as_ref())
            && let Some(tx) = &self.ordered_tx
        {
            if job.is_cross_tab() {
                job.pending = Some(self.pane_drop_pending.begin(control_id, &job));
                job.focus_order = Some(Arc::new(self.focus_order.track(job.connection)));
            }
            let pending = job.pending;
            if tx.send(Ordered::PaneDrop(job)).is_err()
                && let Some(id) = pending
            {
                self.pane_drop_pending.cancel(id);
            }
        }
    }

    pub(in crate::workspace) fn fetch_pane_drop_methods(&mut self) {
        let (control_id, connection) = (self.incarnation(), self.accepted_epoch());
        let Some(ctl) = self.installed_control().cloned().filter(|_| self.current_control(connection)) else { return };
        if self.pane_drop_methods.as_ref().is_some_and(|cache| cache.matches(control_id, connection)) {
            return;
        }
        // Keep the stamp even when the probe fails, so a socket gets one probe.
        self.pane_drop_methods = Some(MethodCache::pending(control_id, connection));
        let mut cache = MethodCache::pending(control_id, connection);
        let tx = self.msg_tx.clone();
        let names_files = self.current_control_revision().is_some_and(|revision| revision >= file_drag::MIN_REVISION);
        self.rt.spawn(async move {
            let drags = cache.fetch(&ctl).await;
            let _ = tx.send(Msg::PaneDrop(Update::Methods(cache)));
            if drags
                && names_files
                && let Ok(status) = ctl.call_on_connection(connection, "server.status", json!({})).await
            {
                let host = status["host_id"].as_str().filter(|host| !host.is_empty()).map(str::to_owned);
                let _ = tx.send(Msg::PaneDrop(Update::FileHost { control_id, connection, host }));
            }
        });
    }

    pub(in crate::workspace) fn on_pane_drop_update(&mut self, update: Update) {
        let key = match &update {
            Update::Ready { job, .. } => Some(job.surface),
            Update::Failed { surface, .. } => Some(*surface),
            _ => None,
        };
        if let Some(key) = key {
            self.with_surface(key, |ws| ws.apply_pane_drop_update(update));
        } else {
            // Authorized drops still have to reconcile server state when their window is gone.
            self.apply_pane_drop_update(update);
        }
    }

    fn apply_pane_drop_update(&mut self, update: Update) {
        match update {
            Update::Methods(mut cache)
                if cache.matches(self.incarnation(), self.accepted_epoch())
                    && self.current_control(cache.connection) =>
            {
                let connection = cache.connection;
                if let Some(list) = self.creators.applied_list(connection) {
                    cache.set_shell(lists_flavor(list, session::SHELL_FLAVOR));
                }
                let needs_creators = cache.needs_creator_list();
                self.pane_drop_methods = Some(cache);
                if needs_creators {
                    self.ensure_creator_list();
                }
            }
            Update::FileHost { control_id, connection, host } => {
                if let Some(cache) = &mut self.pane_drop_methods
                    && cache.matches(control_id, connection)
                {
                    cache.file_host = host;
                }
            }
            Update::Ready { control_id, job, preflight, ready }
                if control_id == self.incarnation()
                    && !ready.is_closed()
                    && job.matches_workspace(self)
                    && !self.announced_after(
                        &job.session,
                        SessionView::of(&preflight).revision().max(self.view_floor()),
                    ) =>
            {
                let preflight = SessionView::of(&preflight);
                let use_preflight = preflight.revision() > self.view_floor();
                let baseline = if use_preflight { preflight } else { self.snapshot() };
                let revision = baseline.revision();
                let cross = CrossPlan::new(&job, baseline);
                let shows_destination = cross.as_ref().is_some_and(|plan| plan.shows_destination(&job));
                if let Some(ctl) = self.installed_control().filter(|_| job.supported(self, cross.as_ref())).cloned() {
                    if let Some(id) = job.pending {
                        self.pane_drop_pending.authorize(id);
                    }
                    if ready.send(job.submit(&ctl, cross)).is_err() {
                        return;
                    }
                    let now = std::time::Instant::now();
                    if job.is_cross_tab() {
                        let destination = job.route.window().map(str::to_owned);
                        self.surface.tiled_drop_presentation.submitted_transfer(
                            job.source,
                            job.origin,
                            destination,
                            job.release_at.filter(|_| shows_destination),
                            revision,
                            now,
                        );
                    } else if let Route::Tile { window, block, action } = job.route
                        && window == job.origin
                        && self.surface.stage_window.as_deref() == Some(&window)
                    {
                        let mut presentation = std::mem::take(&mut self.surface.tiled_drop_presentation);
                        let baseline = if use_preflight { preflight } else { self.snapshot() };
                        presentation.submitted(
                            job.source,
                            block,
                            action,
                            revision,
                            self.pane_drop_tab_in(baseline),
                            now,
                        );
                        self.surface.tiled_drop_presentation = presentation;
                    }
                }
            }
            Update::Holder { control_id, pending, block, window, noted } => {
                self.note_pane_drop_holder(control_id, pending, block, window);
                let _ = noted.send(());
            }
            Update::CrossFinished { control_id, job, view, error } => {
                self.finish_cross_tab_drop(control_id, &job, view, error);
            }
            Update::Failed { control_id, connection, session, rejected_source, message, .. }
                if control_id == self.incarnation()
                    && connection == self.accepted_epoch()
                    && self.installed_control().is_some_and(|ctl| ctl.connection() == connection)
                    && session == self.shown_id()
                    && !self.was_destroyed() =>
            {
                if let Some(block) = rejected_source {
                    self.surface.tiled_drop_presentation.rejected(&block);
                }
                self.toast(message, true);
                if self.current_control(connection) {
                    self.refresh_view();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod cross_tests;

#[cfg(test)]
mod pause_tests;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::{SinkExt, StreamExt};
    use tokio::task::JoinHandle;
    use tokio_tungstenite::tungstenite::Message;

    use super::*;
    use crate::workspace::{
        Attachments, ordered_queue,
        tests::{
            TestPeer,
            drag_resize::{reply, request},
            test_control_peer, with_test_clipboard_workspace,
        },
    };

    pub(super) const ID: u64 = 17;
    pub(super) const SESSION: &str = "fixture";

    pub(super) async fn bounded<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), f).await.expect("pane drop fixture timed out")
    }

    fn drop_job(connection: u64, zone: Zone) -> PaneDrop {
        PaneDrop {
            surface: SurfaceKey::Main,
            connection,
            session: SESSION.into(),
            origin: "tab".into(),
            active: "tab".into(),
            hover_to: None,
            source: "source".into(),
            route: Route::Tile { window: "tab".into(), block: "target".into(), action: Action::from_zone(zone, false) },
            release_at: None,
            pending: None,
            focus_order: None,
        }
    }

    pub(super) fn view() -> Value {
        let mut view = json!({
            "session_id": SESSION, "active_window_id": "tab", "revision": 4,
            "windows": [{"window_id": "tab", "layers": [
                {"kind": "tiled", "blocks": [
                    {"block_id": "source", "flavor": "fixture.placeholder"},
                    {"block_id": "target", "flavor": "fixture.placeholder"}],
                    "layout": {"split": {"direction":"horizontal", "ratio":0.68,
                        "before":{"block_id":"source"}, "after":{"block_id":"target"}}}},
                {"kind": "floating", "blocks": [{"block_id": "float", "flavor": "fixture.placeholder"}]},
            ]}],
        });
        rex_core::block_view::stamp_rows(&mut view, rex_core::control::API_REVISION);
        view
    }

    pub(super) fn start(
        ctl: &Control,
        control_id: u64,
    ) -> (ordered_queue::OrderedTx, mpsc::UnboundedReceiver<Msg>, JoinHandle<()>) {
        let attachments = Attachments::new(ctl.clone(), ctl.connection(), SESSION.into());
        let (tx, rx) = ordered_queue::channel();
        let (replies, results) = mpsc::unbounded_channel();
        (tx, results, tokio::spawn(ordered_queue::run_ordered(rx, ctl.clone(), attachments, replies, control_id)))
    }

    pub(super) async fn read(peer: &mut TestPeer, view: Value) {
        let id = request(peer, "session.view", json!({"session_id": SESSION})).await;
        reply(peer, id, view).await;
    }

    pub(super) async fn ready(
        results: &mut mpsc::UnboundedReceiver<Msg>,
        control_id: u64,
    ) -> (PaneDrop, oneshot::Sender<Submission>) {
        let Some(Msg::PaneDrop(Update::Ready { control_id: seen, job, preflight, ready })) =
            bounded(results.recv()).await
        else {
            panic!("expected a drop authorization request");
        };
        assert_eq!((seen, SessionView::of(&preflight).revision()), (control_id, 4));
        (job, ready)
    }

    pub(super) async fn finish(
        worker: JoinHandle<()>,
        ctl: Control,
        mut peer: TestPeer,
        mut results: mpsc::UnboundedReceiver<Msg>,
    ) {
        bounded(worker).await.unwrap();
        assert!(bounded(results.recv()).await.is_none(), "unexpected worker result");
        ctl.close();
        bounded(async {
            loop {
                match peer.next().await.unwrap().unwrap() {
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => (),
                    other => panic!("unexpected request after the drop: {other:?}"),
                }
            }
        })
        .await;
    }

    #[tokio::test]
    async fn all_five_drops_keep_their_order_and_send_exactly_one_mutation_each() {
        let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
        let (tx, mut results, worker) = start(&ctl, ID);
        let cases = [
            (Zone::Left, "horizontal", "before"),
            (Zone::Right, "horizontal", "after"),
            (Zone::Top, "vertical", "before"),
            (Zone::Bottom, "vertical", "after"),
            (Zone::Middle, "", ""),
        ];
        for (zone, _, _) in cases {
            tx.send(Ordered::PaneDrop(drop_job(ctl.connection(), zone))).unwrap();
        }
        drop(tx);
        for (zone, direction, side) in cases {
            read(&mut peer, json!({"view": view()})).await;
            let (job, ready) = ready(&mut results, ID).await;
            assert!(ready.send(job.submit(&ctl, None)).is_ok());
            let id = if zone == Zone::Middle {
                request(
                    &mut peer,
                    "session.swap_blocks",
                    json!({"session_id": SESSION, "block_id": "source", "other_block_id": "target"}),
                )
                .await
            } else {
                request(
                    &mut peer,
                    "session.move_block",
                    json!({
                        "session_id": SESSION, "block_id": "source", "anchor_block_id": "target",
                        "direction": direction, "side": side, "ratio": 0.5,
                    }),
                )
                .await
            };
            reply(&mut peer, id, json!({})).await;
        }
        finish(worker, ctl, peer, results).await;
    }

    #[test]
    fn workspace_authorizes_only_a_drop_that_still_matches_the_shown_view() {
        with_test_clipboard_workspace(
            module_path!(),
            "workspace_authorizes_only_a_drop_that_still_matches_the_shown_view",
            |ws, app| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                // The announcement stays in the workspace, so exercise the epoch mismatch first.
                for (case, (still_tiled, announced, advance_direct_epoch)) in
                    [(true, false, false), (false, false, false), (true, false, true), (true, true, false)]
                        .into_iter()
                        .enumerate()
                {
                    let control_id = ID + case as u64;
                    let authorized = still_tiled && !announced && !advance_direct_epoch;
                    let (ctl, mut peer, mut results, worker) = rt.block_on(async {
                        let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
                        let (tx, results, worker) = start(&ctl, control_id);
                        tx.send(Ordered::PaneDrop(drop_job(ctl.connection(), Zone::Middle))).unwrap();
                        drop(tx);
                        read(&mut peer, view()).await;
                        (ctl, peer, results, worker)
                    });
                    let Some(msg @ Msg::PaneDrop(Update::Ready { .. })) = rt.block_on(bounded(results.recv())) else {
                        panic!("expected a drop authorization request");
                    };
                    let mut shown = view();
                    if still_tiled {
                        // The first swap reached Rex but not the displayed view.
                        shown["revision"] = 3.into();
                        let split = &mut shown["windows"][0]["layers"][0]["layout"]["split"];
                        split["before"]["block_id"] = "target".into();
                        split["after"]["block_id"] = "source".into();
                    } else {
                        shown["revision"] = 5.into();
                        let layers = shown["windows"][0]["layers"].as_array_mut().unwrap();
                        let target = layers[0]["blocks"].as_array_mut().unwrap().pop().unwrap();
                        layers[1]["blocks"].as_array_mut().unwrap().push(target);
                    }
                    app.update(|cx| {
                        ws.update(cx, |ws, _, cx| {
                            let connection = ctl.connection();
                            ws.rt = rt.handle().clone();
                            let direct_epoch = if advance_direct_epoch { connection + 1 } else { connection };
                            crate::workspace::tests::bootstrap_test_display(ws, SESSION, direct_epoch);
                            crate::workspace::tests::mark_test_attached(ws);
                            crate::workspace::tests::bootstrap_test_control_as(ws, control_id, ctl.clone(), connection);
                            ws.pane_drop_methods = Some(MethodCache::test_methods(control_id, connection));
                            ws.surface.stage_window = Some("tab".into());
                            crate::workspace::tests::show_test_snapshot(ws, shown);
                            if announced {
                                // The held preflight and the painted layout both precede an announcement.
                                ws.displayed.announce(SESSION, 5);
                            }
                            ws.on_msg(msg, cx);
                            if authorized {
                                let mut landed = ws.snapshot().raw().clone();
                                landed["revision"] = 5.into();
                                let view = SessionView::of(&landed);
                                let tab = ws.pane_drop_tab_in(view);
                                ws.surface.tiled_drop_presentation.observe(
                                    view.revision(),
                                    tab,
                                    std::time::Instant::now(),
                                );
                                assert_eq!(ws.surface.tiled_drop_presentation.raised(), Some("source"));
                            }
                        })
                        .unwrap();
                    });
                    rt.block_on(async {
                        if authorized {
                            let id = request(
                                &mut peer,
                                "session.swap_blocks",
                                json!({"session_id": SESSION, "block_id": "source", "other_block_id": "target"}),
                            )
                            .await;
                            reply(&mut peer, id, json!({})).await;
                        }
                        finish(worker, ctl, peer, results).await;
                    });
                }
            },
        );
    }

    #[tokio::test]
    async fn stale_scope_and_missing_or_floating_panes_never_send_a_mutation() {
        let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
        let (tx, mut results, worker) = start(&ctl, ID);
        let generation = ctl.connection();
        tx.send(Ordered::PaneDrop(drop_job(generation - 1, Zone::Middle))).unwrap();
        let mut cases = vec![];
        for (key, value) in [("session_id", "elsewhere"), ("active_window_id", "elsewhere")] {
            let mut stale = view();
            stale[key] = json!(value);
            cases.push(stale);
        }
        for (index, id) in [(0, "closed"), (1, "other")] {
            let mut stale = view();
            stale["windows"][0]["layers"][0]["blocks"][index]["block_id"] = json!(id);
            cases.push(stale);
        }
        let mut floated = view();
        let layers = floated["windows"][0]["layers"].as_array_mut().unwrap();
        let target = layers[0]["blocks"].as_array_mut().unwrap().pop().unwrap();
        layers[1]["blocks"].as_array_mut().unwrap().push(target);
        cases.push(floated);
        let mut zoomed = view();
        zoomed["windows"][0]["tiled_zoomed_block_id"] = json!("source");
        cases.push(zoomed);
        for _ in &cases {
            tx.send(Ordered::PaneDrop(drop_job(generation, Zone::Middle))).unwrap();
        }
        let mut own = drop_job(generation, Zone::Middle);
        own.route = Route::Tile { window: "tab".into(), block: own.source.clone(), action: Action::Swap };
        tx.send(Ordered::PaneDrop(own)).unwrap();
        tx.send(Ordered::PaneDrop(drop_job(generation, Zone::Middle))).unwrap();
        drop(tx);
        for stale in cases {
            read(&mut peer, stale).await;
        }
        read(&mut peer, view()).await;
        read(&mut peer, view()).await;
        // The shown session can change on the GUI while the read is in flight.
        let (_, ready) = ready(&mut results, ID).await;
        drop(ready);
        finish(worker, ctl, peer, results).await;
    }

    #[tokio::test]
    async fn refused_or_unanswered_drops_report_without_retry_or_blocking_the_queue() {
        for unanswered in [false, true] {
            let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
            let ctl = if unanswered { ctl.with_short_reply_deadline() } else { ctl };
            let (tx, mut results, worker) = start(&ctl, ID);
            let job = drop_job(ctl.connection(), Zone::Middle);
            tx.send(Ordered::PaneDrop(job)).unwrap();
            tx.send(Ordered::Call("session.list".into(), json!({}))).unwrap();
            drop(tx);
            read(&mut peer, view()).await;
            let (job, ready) = ready(&mut results, ID).await;
            assert!(ready.send(job.submit(&ctl, None)).is_ok());
            let id = request(
                &mut peer,
                "session.swap_blocks",
                json!({"session_id": SESSION, "block_id": "source", "other_block_id": "target"}),
            )
            .await;
            if !unanswered {
                let error =
                    json!({"type": "response", "id": id, "error": {"code": "refused", "message": "swap refused"}});
                bounded(peer.send(Message::text(error.to_string()))).await.unwrap();
            }
            let result = bounded(results.recv()).await;
            let Some(Msg::PaneDrop(Update::Failed {
                control_id, connection, session, rejected_source, message, ..
            })) = result
            else {
                panic!("expected the drop failure");
            };
            assert_eq!((control_id, connection, session.as_str()), (ID, ctl.connection(), SESSION));
            assert_eq!(rejected_source.as_deref(), (!unanswered).then_some("source"));
            assert!(message.contains(if unanswered {
                "wasn't confirmed and wasn't sent again"
            } else {
                "swap refused"
            }));
            if unanswered {
                reply(&mut peer, id, json!({})).await;
            }
            let next = request(&mut peer, "session.list", json!({})).await;
            reply(&mut peer, next, json!({})).await;
            finish(worker, ctl, peer, results).await;
        }
    }

    #[tokio::test]
    async fn failed_validation_reports_without_a_mutation() {
        let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
        let (tx, mut results, worker) = start(&ctl, ID);
        tx.send(Ordered::PaneDrop(drop_job(ctl.connection(), Zone::Middle))).unwrap();
        drop(tx);
        let id = request(&mut peer, "session.view", json!({"session_id": SESSION})).await;
        let error = json!({"type": "response", "id": id, "error": {"code": "refused", "message": "view refused"}});
        bounded(peer.send(Message::text(error.to_string()))).await.unwrap();
        assert!(
            matches!(bounded(results.recv()).await, Some(Msg::PaneDrop(Update::Failed { control_id: ID, connection, session, rejected_source: None, message, .. }))
            if connection == ctl.connection() && session == SESSION && message.contains("view refused"))
        );
        finish(worker, ctl, peer, results).await;
    }

    #[test]
    fn a_strip_release_during_a_sent_hover_accepts_only_its_two_possible_active_tabs() {
        let mut job = drop_job(1, Zone::Right);
        job.route = Route::Tab { window: "other".into() };
        job.hover_to = Some("other".into());
        let mut raw = view();
        raw["windows"].as_array_mut().unwrap().push(json!({
            "window_id": "other", "focused_block_id": "anchor", "layers": [{
                "kind":"tiled", "blocks":[{"block_id":"anchor"}], "layout":{"block_id":"anchor"}
            }]
        }));
        for (active, visible) in [("tab", false), ("other", true)] {
            raw["active_window_id"] = active.into();
            let view = SessionView::of(&raw);
            assert!(job.matches_view(view));
            assert_eq!(CrossPlan::new(&job, view).unwrap().shows_destination(&job), visible);
        }
        raw["active_window_id"] = "unrelated".into();
        assert!(!job.matches_view(SessionView::of(&raw)));
    }

    #[tokio::test]
    async fn support_uses_the_methods_advertised_on_that_connection() {
        let (ctl, _events, mut peer) = bounded(test_control_peer()).await;
        let connection = ctl.connection();
        let mut cache = MethodCache::pending(ID, connection);
        let (_, ()) = tokio::join!(cache.fetch(&ctl), async {
            let id = request(&mut peer, "help.all", json!({})).await;
            reply(&mut peer, id, json!({"methods": [{"name": "session.move_block"}, {"name": "session.view"}]})).await;
        });
        assert!(cache.matches(ID, connection));
        assert!(!cache.matches(ID, connection + 1));
        assert!(!cache.matches(ID + 1, connection));
        assert!(cache.capabilities().move_block);
        assert!(!cache.capabilities().swap_blocks);
        ctl.close();
    }
}
