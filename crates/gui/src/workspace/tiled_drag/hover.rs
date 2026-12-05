use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui_kit::{AppContext, Context, Task, Window};
use rex_core::{control::Control, session, view::SessionView};
use serde_json::json;
use tokio::sync::mpsc;

use super::{Capture, Location, tiled_contains, zoomed};
use crate::{
    toolbar::PaneDropStripHit,
    workspace::{Drag, Msg, Ordered, Workspace},
};

const DWELL: Duration = Duration::from_millis(600);

pub(super) struct Hover {
    pub(super) shown: String,
    shown_by: Option<Gate>,
    dwell: Option<(String, Instant)>,
    timer: Option<Task<()>>,
    pending: Option<Focus>,
}

impl Hover {
    pub(super) fn new(shown: String) -> Self {
        Self { shown, shown_by: None, dwell: None, timer: None, pending: None }
    }

    pub(super) fn point_at(&mut self, tab: Option<String>, now: Instant) -> bool {
        // The timer may have fired while an earlier ordered job was still busy.
        if self.pending.as_ref().is_some_and(|p| tab.as_deref() != Some(&p.to) && p.gate.cancel()) {
            self.pending = None;
        }
        let tab = tab.filter(|tab| self.pending.is_none() && tab != &self.shown);
        if self.dwell.as_ref().map(|(id, _)| id) == tab.as_ref() {
            return false;
        }
        self.timer = None;
        self.dwell = tab.map(|tab| (tab, now + DWELL));
        self.dwell.is_some()
    }

    fn due(&self, now: Instant) -> Option<&str> {
        self.dwell.as_ref().filter(|(_, deadline)| now >= *deadline).map(|(tab, _)| tab.as_str())
    }

    fn left(&mut self) {
        self.dwell = None;
        self.timer = None;
    }

    pub(super) fn observe(&mut self, active: &str) -> bool {
        if active == self.shown {
            return true;
        }
        if let Some(focus) = self.pending.take_if(|p| p.to == active && p.gate.may_own_switch()) {
            self.shown = active.to_owned();
            self.shown_by = Some(focus.gate);
            self.left();
            true
        } else {
            false
        }
    }

    pub(super) fn stop(&self) {
        if let Some(p) = &self.pending {
            p.gate.cancel();
        }
    }

    pub(super) fn requested(&self) -> Option<&str> {
        self.pending.as_ref().filter(|p| p.gate.may_own_switch()).map(|p| p.to.as_str())
    }

    pub(super) fn tile_targets_ready(&self) -> bool {
        !self.failed_switch() && self.requested().is_none() && self.shown_by.as_ref().is_none_or(Gate::confirmed)
    }

    pub(super) fn failed_switch(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.gate.failed()) || self.shown_by.as_ref().is_some_and(Gate::failed)
    }

    fn origin(&self) -> SwitchFrom {
        SwitchFrom { tab: self.shown.clone(), owner: self.shown_by.clone() }
    }

    fn pending_origin(&self) -> Option<SwitchFrom> {
        self.pending
            .as_ref()
            .filter(|p| p.gate.may_own_switch())
            .map(|p| SwitchFrom { tab: p.to.clone(), owner: Some(p.gate.clone()) })
    }

    fn owns(&self, gate: &Gate) -> bool {
        self.shown_by.as_ref().is_some_and(|owner| owner.same(gate))
            || self.pending.as_ref().is_some_and(|p| p.gate.same(gate))
    }

    #[cfg(test)]
    pub(super) fn test_sent(capture: &mut Capture, to: &str) {
        let focus = Focus::new(capture, None, to.to_owned());
        focus.gate.submit(|| ());
        focus.gate.answer(true);
        capture.hover.pending = Some(focus);
    }

    fn can_restore(&self, original: &str, active: &str, navigation_unchanged: bool) -> bool {
        navigation_unchanged && active == self.shown && (active != original || self.requested().is_some())
    }
}

pub(in crate::workspace) struct ReturnFromHover {
    pub(in crate::workspace) origin: Location,
    shown: SwitchFrom,
    pending: Option<SwitchFrom>,
}

impl ReturnFromHover {
    pub(in crate::workspace) fn owns_view(&self, view: SessionView<'_>) -> bool {
        view.active_window_id().is_some_and(|id| {
            id != self.origin.tab && (self.shown.matches(id) || self.pending.as_ref().is_some_and(|p| p.matches(id)))
        })
    }
}

#[derive(Clone, Default)]
pub(in crate::workspace) struct Gate(Arc<Mutex<Submission>>);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Submission {
    #[default]
    Waiting,
    Sent,
    Confirmed,
    Failed,
    Cancelled,
}

impl Gate {
    pub(in crate::workspace) fn cancel(&self) -> bool {
        let mut state = self.0.lock().unwrap();
        if *state == Submission::Waiting {
            *state = Submission::Cancelled;
        }
        *state == Submission::Cancelled
    }

    fn waiting(&self) -> bool {
        *self.0.lock().unwrap() == Submission::Waiting
    }

    fn may_own_switch(&self) -> bool {
        matches!(*self.0.lock().unwrap(), Submission::Sent | Submission::Confirmed)
    }

    fn confirmed(&self) -> bool {
        *self.0.lock().unwrap() == Submission::Confirmed
    }

    fn failed(&self) -> bool {
        *self.0.lock().unwrap() == Submission::Failed
    }

    fn answer(&self, success: bool) {
        *self.0.lock().unwrap() = if success { Submission::Confirmed } else { Submission::Failed };
    }

    fn submit<T>(&self, send: impl FnOnce() -> T) -> Option<T> {
        let mut state = self.0.lock().unwrap();
        if *state != Submission::Waiting {
            return None;
        }
        *state = Submission::Sent;
        Some(send())
    }

    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone)]
struct SwitchFrom {
    tab: String,
    owner: Option<Gate>,
}

impl SwitchFrom {
    fn matches(&self, tab: &str) -> bool {
        self.tab == tab && self.owner.as_ref().is_none_or(Gate::confirmed)
    }
}

#[derive(Clone)]
pub(crate) struct Focus {
    surface: crate::workspace::SurfaceKey,
    incarnation: u64,
    connection: u64,
    session: String,
    source_window: String,
    source_block: String,
    from: SwitchFrom,
    alternate: Option<SwitchFrom>,
    to: String,
    gate: Gate,
}

impl Focus {
    #[cfg(test)]
    pub(super) fn test_destination(&self) -> &str {
        &self.to
    }

    fn new(capture: &Capture, alternate: Option<SwitchFrom>, to: String) -> Self {
        Self {
            surface: capture.surface,
            incarnation: capture.incarnation,
            connection: capture.connection,
            session: capture.session.clone(),
            source_window: capture.window.clone(),
            source_block: capture.source.clone(),
            from: capture.hover.origin(),
            alternate,
            to,
            gate: Gate::default(),
        }
    }

    pub(in crate::workspace) async fn run(self, ctl: &Control, replies: &mpsc::UnboundedSender<Msg>) {
        let result = self.switch(ctl).await;
        let _ = replies.send(Msg::TiledHover(self, result));
    }

    fn accepts(&self, view: SessionView<'_>) -> bool {
        view.supersedes(&self.session, 0)
            && view.active_window_id().is_some_and(|id| {
                id != self.to && (self.from.matches(id) || self.alternate.as_ref().is_some_and(|a| a.matches(id)))
            })
            && view.window(&self.source_window).is_some_and(|w| !zoomed(w) && tiled_contains(w, &self.source_block))
            && view.window(&self.to).is_some_and(|w| !zoomed(w))
    }

    async fn switch(&self, ctl: &Control) -> anyhow::Result<bool> {
        // In particular, Escape can arrive before a sent switch's view. Read
        // after that ordered call instead of guessing from the displayed tab.
        if !self.gate.waiting() {
            return Ok(false);
        }
        let reply =
            ctl.call_on_connection(self.connection, "session.view", json!({"session_id": self.session})).await?;
        if !self.accepts(SessionView::of(&session::unwrap_view(reply))) {
            return Ok(false);
        }
        let answer = self.gate.submit(|| {
            ctl.request_on_connection(
                self.connection,
                "session.focus_window",
                json!({
                    "session_id": self.session, "window_id": self.to,
                }),
            )
        });
        let Some(answer) = answer else { return Ok(false) };
        let result = answer.await;
        self.gate.answer(result.is_ok());
        result.map(|_| true)
    }
}

#[cfg(test)]
mod tests;

impl Workspace {
    #[cfg(test)]
    pub(super) fn test_queue_hover(&mut self, to: &str) {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { panic!("no tiled drag") };
        let request = Focus::new(capture, None, to.to_owned());
        assert!(self.queue_tiled_focus(request.clone()));
        request.gate.submit(|| ()).unwrap();
        request.gate.answer(true);
        let Some(Drag::Tiled(capture)) = &mut self.surface.drag else { unreachable!() };
        capture.hover.pending = Some(request);
    }

    fn hover_pill(&self, capture: &Capture) -> Option<String> {
        // Hover switches are temporary server focus changes, not main-window tab choices.
        if self.presenters.keeps_main_tab() {
            return None;
        }
        let PaneDropStripHit::Tab(id) = self.pane_drop_strip_hit(capture.active_pointer()?)? else { return None };
        (self.pane_drop_capabilities().focus_window
            && (id == capture.window || self.cross_tab_tile_drop_supported())
            && self.snapshot().windows().any(|w| w.id() == Some(&id) && !zoomed(w)))
        .then_some(id)
    }

    /// Called after paint as well as on motion: a sliding or folding strip can
    /// move a pill under a stationary pointer, or take it away again.
    pub(super) fn update_tiled_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { return };
        let tab = self.hover_pill(capture);
        let Some(Drag::Tiled(capture)) = &mut self.surface.drag else { unreachable!() };
        if !capture.hover.point_at(tab, Instant::now()) {
            return;
        }
        let key = self.surface.key;
        let handle = window.window_handle();
        capture.hover.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DWELL).await;
            let _ = cx.update_window(handle, |_, window, cx| {
                key.update(&this, cx, |ws, cx| ws.fire_tiled_hover(window, cx));
            });
        }));
    }

    fn fire_tiled_hover(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { return };
        let Some(tab) = capture.hover.due(Instant::now()) else { return };
        if !window.is_window_active()
            || !self.tiled_capture_current(capture)
            || self.hover_pill(capture).as_deref() != Some(tab)
        {
            return;
        }
        let request = Focus::new(capture, None, tab.to_owned());
        if self.queue_tiled_focus(request.clone()) {
            let Some(Drag::Tiled(capture)) = &mut self.surface.drag else { unreachable!() };
            capture.hover.pending = Some(request);
            capture.hover.left();
            cx.notify();
        }
    }

    fn queue_tiled_focus(&mut self, request: Focus) -> bool {
        let gate = request.gate.clone();
        if !self.ordered_tx.as_ref().is_some_and(|tx| tx.send(Ordered::TiledHover(request)).is_ok()) {
            return false;
        }
        if let Some(old) = self.surface.tiled_focus_gate.replace(gate) {
            old.cancel();
        }
        // Back can run after the ordered switch but before its view is shown.
        self.expect_focus_change();
        true
    }

    pub(in crate::workspace) fn tiled_hover_return(&self) -> Option<ReturnFromHover> {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { return None };
        let origin = capture.focus_before_drag.clone()?;
        let shown = capture.hover.origin();
        let pending = capture.hover.pending_origin();
        ((shown.tab != origin.tab || pending.is_some()) && self.tiled_capture_current(capture))
            .then_some(ReturnFromHover { origin, shown, pending })
    }

    pub(in crate::workspace) fn cancel_tiled_navigation(&mut self) {
        if let Some(gate) = self.surface.tiled_focus_gate.take() {
            gate.cancel();
        }
        self.cancel_tiled_drag();
    }

    pub(in crate::workspace) fn escape_tiled_drag(&mut self) -> bool {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { return false };
        // Freeze the submission before deciding if an undo is necessary.
        capture.hover.stop();
        let restore = self.tiled_capture_current(capture)
            && self.main_tab_id().is_some_and(|active| {
                capture.hover.can_restore(&capture.window, active, self.navigation == capture.navigation)
            });
        let request = restore.then(|| Focus::new(capture, capture.hover.pending_origin(), capture.window.clone()));
        self.cancel_tiled_drag();
        if let Some(request) = request {
            self.queue_tiled_focus(request);
        }
        true
    }

    pub(in crate::workspace) fn on_tiled_hover(&mut self, request: Focus, result: anyhow::Result<bool>) {
        self.with_surface(request.surface, |ws| ws.apply_tiled_hover(request, result));
    }

    fn apply_tiled_hover(&mut self, request: Focus, result: anyhow::Result<bool>) {
        if request.incarnation != self.incarnation()
            || request.session != self.shown_id()
            || !self.current_control(request.connection)
            || !self.surface.tiled_focus_gate.as_ref().is_some_and(|g| g.same(&request.gate))
        {
            return;
        }
        self.surface.tiled_focus_gate = None;
        let dragging = matches!(&self.surface.drag, Some(Drag::Tiled(capture))
            if capture.hover.owns(&request.gate));
        if dragging && !matches!(result, Ok(true)) {
            self.cancel_tiled_drag();
        }
        if let Err(error) = result {
            self.toast(format!("Couldn't switch tabs during the pane drag: {error:#}"), true);
        }
        self.refresh_view();
    }
}
