//! Revalidate the presenter’s captured layout before submitting an ordered mutation.

use std::{future::Future, pin::Pin};

use rex_core::{control::Control, session, view::SessionView};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{
    FocusCompletion, Msg, Ordered, Workspace,
    presenter_window::surface_target::SurfaceTarget,
    presenters::{ResolvedScope, Scope, Token, layer_contains, visit_leaves},
};

enum Action {
    Dock { anchor: String, tiled: String },
    Minimize { panes: Vec<String> },
}

impl Action {
    fn method(&self) -> &'static str {
        match self {
            Self::Dock { .. } => "session.move_block",
            Self::Minimize { .. } => "session.set_layer_state",
        }
    }

    fn notice(&self) -> &'static str {
        match self {
            Self::Dock { .. } => "Rex couldn’t confirm Dock Pane. Check the tab before trying again.",
            Self::Minimize { .. } => {
                "Rex couldn’t confirm Minimize Floating Window. Check the tab before trying again."
            }
        }
    }
}

type Answer = Pin<Box<dyn Future<Output = anyhow::Result<Value>> + Send>>;

struct Capture {
    token: Token,
    target: SurfaceTarget,
    scope: Scope,
    tab: String,
    layer: String,
    action: Action,
}

pub(super) struct Job {
    capture: Capture,
    completed: FocusCompletion,
}

pub struct Ready {
    capture: Capture,
    view: Value,
    submit: oneshot::Sender<Option<Answer>>,
}

fn card_panes(layout: &Value) -> Vec<&str> {
    let mut panes = Vec::new();
    visit_leaves(layout, &mut |block| panes.push(block));
    panes.sort_unstable();
    panes
}

impl Capture {
    fn matches(&self, view: SessionView<'_>) -> bool {
        let Some(scope) = self.scope.resolve_in(view) else { return false };
        if view.window_of(&self.target.block).and_then(|tab| tab.id()) != Some(self.tab.as_str()) {
            return false;
        }
        let Some(tab) = view.window(&self.tab) else { return false };
        let Some(layers) = tab.raw()["layers"].as_array() else { return false };
        let has_block = |layer: &Value, kind: &str, block: &str| {
            layer["kind"] == kind
                && matches!(layer["state"].as_str(), None | Some("normal"))
                && layer_contains(&layer["layout"], block)
                && layer["blocks"]
                    .as_array()
                    .is_some_and(|blocks| blocks.iter().any(|entry| entry["block_id"] == block))
        };
        layers.iter().any(|layer| layer["layer_id"] == self.layer && has_block(layer, "floating", &self.target.block))
            && match &self.action {
                // Minimize hides the whole card, not panes that joined it after the click.
                Action::Minimize { panes } => matches!(scope,
                    ResolvedScope::Layer { layout, .. } if card_panes(layout) == *panes),
                Action::Dock { anchor, tiled } => {
                    view.window_of(anchor).and_then(|tab| tab.id()) == Some(self.tab.as_str())
                        && layers.iter().any(|layer| layer["layer_id"] == *tiled && has_block(layer, "tiled", anchor))
                }
            }
    }

    fn payload(&self) -> Value {
        match &self.action {
            Action::Dock { anchor, .. } => json!({
                "session_id": self.target.session, "block_id": self.target.block, "anchor_block_id": anchor,
                "direction": "horizontal", "side": "after", "ratio": 0.5,
            }),
            Action::Minimize { .. } => json!({
                "session_id": self.target.session, "layer_id": self.layer, "state": "minimized",
            }),
        }
    }
}

impl Job {
    pub(super) async fn run(self, worker: &Control, replies: &mpsc::UnboundedSender<Msg>) {
        let target = &self.capture.target;
        let method = self.capture.action.method();
        let notice = self.capture.action.notice();
        let view =
            worker.call_on_connection(target.connection, "session.view", json!({"session_id": target.session})).await;
        let Ok(view) = view else {
            let _ = replies.send(Msg::Status(notice.into()));
            return;
        };
        let (submit, submitted) = oneshot::channel();
        if replies
            .send(Msg::PresenterLayout(Ready { capture: self.capture, view: session::unwrap_view(view), submit }))
            .is_err()
        {
            return;
        }
        let Ok(Some(answer)) = submitted.await else { return };
        let result = answer.await;
        self.completed.finish_presenter(method, &result, worker, replies).await;
        if result.is_err() {
            let _ = replies.send(Msg::Status(notice.into()));
        }
    }
}

impl Ready {
    pub(super) fn submit(self, ws: &Workspace) {
        let capture = &self.capture;
        let target = &capture.target;
        let view = SessionView::of(&self.view);
        let current = target.is_current(ws)
            && ws.presenters.scope(capture.token) == Some(&capture.scope)
            && self.view["revision"].is_u64()
            && view.supersedes(&target.session, ws.view_floor())
            && !ws.announced_after(&target.session, view.revision())
            && !matches!(&capture.action, Action::Dock { anchor, .. } if ws.pane_is_closed(anchor))
            && capture.matches(ws.snapshot())
            && capture.matches(view);
        // Submit on the UI turn that checked both the fresh read and local evidence.
        // A peer can still change the layout afterwards; this is not an atomic server guard.
        let answer = current.then(|| ws.installed_control()).flatten().map(|ctl| {
            Box::pin(ctl.request_on_connection(target.connection, capture.action.method(), capture.payload())) as Answer
        });
        let _ = self.submit.send(answer);
    }
}

impl Workspace {
    pub(super) fn queue_presenter_dock(&mut self, token: Token, target: &SurfaceTarget, anchor: String) {
        let view = self.snapshot();
        let Some(tiled) = view.window_of(&target.block).and_then(|tab| tab.tiled_layer()) else { return };
        let Some(tiled) = tiled["layer_id"].as_str() else { return };
        self.queue_presenter_layout(token, target, Action::Dock { anchor, tiled: tiled.into() });
    }

    pub(super) fn queue_pane_window_minimize(&mut self, token: Token, target: &SurfaceTarget) {
        let Some(ResolvedScope::Layer { layout, .. }) =
            self.presenters.scope(token).and_then(|scope| scope.resolve_in(self.snapshot()))
        else {
            return;
        };
        let panes = card_panes(layout).into_iter().map(str::to_owned).collect();
        self.queue_presenter_layout(token, target, Action::Minimize { panes });
    }

    fn queue_presenter_layout(&mut self, token: Token, target: &SurfaceTarget, action: Action) {
        if self.announced_after(&target.session, self.view_floor()) {
            return;
        }
        let Some(tx) = self.ordered_tx.clone() else { return };
        let view = self.snapshot();
        let Some(scope) = self.presenters.scope(token).cloned() else { return };
        let Some(tab) = view.window_of(&target.block).and_then(|tab| tab.id()) else { return };
        let Some(layer) = self.floating_layer_id(&target.block) else { return };
        let capture = Capture { token, target: target.clone(), scope, tab: tab.into(), layer: layer.into(), action };
        if !capture.matches(view) {
            return;
        }
        let completed = self.expect_tab_window_focus(token, target);
        let _ = tx.send(Ordered::PresenterLayout(Job { capture, completed }));
    }
}
