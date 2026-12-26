use std::future::Future;

use rex_core::{session::create::NewLayer, view::Window};

use super::*;
use crate::layout::{float_axis, float_bounds};

pub(super) const DEFAULT_BOUNDS: [f64; 4] = [0.15, 0.12, 0.7, 0.72];
const CHANGE_UNCONFIRMED: &str = "Float change unconfirmed. Check the tab.";
const TERMINAL_TOO_SMALL: &str = "Terminal is too small to adjust a float";

pub(super) struct Adjust {
    connection: u64,
    window: String,
    layer: String,
}

pub(super) struct Reply {
    connection: u64,
    session: String,
    view: Option<Value>,
    status: Option<&'static str>,
}

impl App {
    fn float_connection(&mut self, received: Option<u64>) -> Option<u64> {
        let Some(connection) = received.filter(|&c| self.display.displayed() == Some(c) && self.accepts(c)) else {
            self.connection_changed();
            return None;
        };
        if self.float_pending || self.attachment.shown_has_newer_announcement() {
            self.status = Some("Waiting for Rex layout".into());
            return None;
        }
        Some(connection)
    }

    fn float_command_connection(&mut self, context: CommandContext) -> Option<u64> {
        let connection = self.float_connection(context.connection)?;
        if context.layout_epoch != Some(self.display.epoch()) {
            self.status = Some("Layout changed. Try the float command again.".into());
            return None;
        }
        Some(connection)
    }

    pub(super) fn new_float(&mut self, context: CommandContext) {
        if self.float_command_connection(context).is_none() {
            return;
        }
        let Some(window) = self.active_window().and_then(|w| Window::of(w).id()) else {
            self.status = Some("Open a window before creating a float".into());
            return;
        };
        self.create_in_session(
            context,
            NewLayer {
                session_id: self.attachment.session().to_owned(),
                window_id: Some(window.to_owned()),
                layout: session::shell_layout(None),
                bounds: DEFAULT_BOUNDS,
                focus: Some(true),
            },
            ShellKind::Float,
        );
    }

    pub(super) fn focus_float(&mut self, context: CommandContext) {
        let Some(connection) = self.float_command_connection(context) else { return };
        let Some((layer, block, raise)) = self.active_window().and_then(next_float) else {
            self.status = Some("No floating pane to focus".into());
            return;
        };
        let (layer, block) = (layer.to_owned(), block.to_owned());
        self.end_relative_focus(super::relative_focus::KEYS_UNCONFIRMED);
        self.supersede_pointer_focus();
        self.reset_navigation();
        let session = self.attachment.session().to_owned();
        let ctl = self.attachment.control().clone();
        let raise = raise.then(|| {
            ctl.request_on_connection(
                connection,
                "session.raise_layer",
                json!({"session_id": session, "layer_id": layer}),
            )
        });
        let focus = FocusRequest::Block(block);
        self.submit_float(connection, "Could not focus the float", async move {
            if let Some(reply) = raise {
                reply.await?;
            }
            ctl.call_on_connection(connection, focus.method(), focus.payload(&session)).await
        });
    }

    pub(super) fn adjust_float(&mut self, context: CommandContext) {
        let Some(connection) = self.float_command_connection(context) else { return };
        if self.navigation.holds_input() {
            self.status = Some("Waiting for Rex layout".into());
            return;
        }
        if !can_adjust(self.pane_area()) {
            self.status = Some(TERMINAL_TOO_SMALL.into());
            return;
        }
        let Some(adjust) = self.active_window().and_then(|raw| adjustment_target(connection, raw)) else {
            self.status = Some("Focus an unzoomed floating pane to adjust it".into());
            return;
        };
        self.show_overlay(Overlay::Float(adjust));
    }

    pub(super) fn float_key(&mut self, adjust: Adjust, key: KeyEvent, received: Option<u64>) {
        if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
            return;
        }
        if received != Some(adjust.connection) || !self.adjustment_is_current(&adjust) {
            self.status = Some("Floating pane or connection changed".into());
            return;
        }
        if !can_adjust(self.pane_area()) {
            self.status = Some(TERMINAL_TOO_SMALL.into());
            return;
        }
        self.float_step(&adjust, key);
        self.overlay = Some(Overlay::Float(adjust));
    }

    fn float_step(&mut self, adjust: &Adjust, key: KeyEvent) {
        let resize = key.modifiers == KeyModifiers::SHIFT;
        if !resize && !key.modifiers.is_empty() {
            return;
        }
        let (axis, step) = match key.code {
            KeyCode::Left => (0, -1),
            KeyCode::Right => (0, 1),
            KeyCode::Up => (1, -1),
            KeyCode::Down => (1, 1),
            _ => return,
        };
        let Some(connection) = self.float_connection(Some(adjust.connection)) else {
            return;
        };
        let Some(bounds) = self
            .active_window()
            .and_then(focused_float)
            .and_then(float_bounds)
            .and_then(|bounds| adjust_bounds(bounds, self.pane_area(), axis, step, resize))
        else {
            self.status = Some("Float has reached the limit on this axis".into());
            return;
        };
        let request = self.attachment.control().request_on_connection(
            connection,
            "session.resize_layer",
            json!({"session_id": self.attachment.session(), "layer_id": adjust.layer, "bounds": bounds}),
        );
        self.submit_float(connection, "Rex refused the float adjustment", request);
    }

    fn submit_float(
        &mut self,
        connection: u64,
        failure: &'static str,
        request: impl Future<Output = Result<Value>> + Send + 'static,
    ) {
        self.float_pending = true;
        let (ctl, tx, session) =
            (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
        self.tasks.spawn(async move {
            let status = request
                .await
                .err()
                .map(|error| if control::is_outcome_unknown(&error) { CHANGE_UNCONFIRMED } else { failure });
            // The next step starts from the server's bounds, including after a refused or partial action.
            let view =
                read_view(&ctl, connection, &session).await.ok().map(session::unwrap_view).filter(Value::is_object);
            let _ = tx.send(AppMsg::FloatDone(Reply { connection, session, view, status }));
        });
    }

    pub(super) fn float_done(&mut self, reply: Reply) {
        self.float_pending = false;
        if reply.session != self.attachment.session() || self.attachment.is_closed() || !self.accepts(reply.connection)
        {
            return;
        }
        if (reply.view.is_none() || reply.status == Some(CHANGE_UNCONFIRMED))
            && matches!(self.overlay, Some(Overlay::Float(_)))
        {
            self.overlay = None;
        }
        if let Some(view) = reply.view {
            self.on_view(reply.connection, view);
        } else {
            self.refresh_view(reply.connection);
            self.status = Some(reply.status.unwrap_or("Could not read the float layout. Check the tab.").into());
            return;
        }
        if let Some(status) = reply.status {
            self.status = Some(status.into());
        }
    }

    fn adjustment_is_current(&self, adjust: &Adjust) -> bool {
        self.accepts(adjust.connection)
            && self.active_window().is_some_and(|window| {
                window["window_id"] == adjust.window
                    && focused_float(window).is_some_and(|layer| layer["layer_id"] == adjust.layer)
            })
    }

    pub(super) fn check_float(&mut self) {
        let Some(Overlay::Float(adjust)) = &self.overlay else { return };
        let status = if !self.adjustment_is_current(adjust) {
            "Floating pane or connection changed"
        } else if !can_adjust(self.pane_area()) {
            TERMINAL_TOO_SMALL
        } else {
            return;
        };
        self.overlay = None;
        self.status = Some(status.into());
    }

    pub(super) fn draw_float_status(&self, frame: &mut Frame, y: u16, bar: Color) {
        frame.cursor = None;
        let text = if self.float_pending {
            " Waiting for Rex layout · Esc done"
        } else {
            self.status.as_deref().unwrap_or(" Arrows move · Shift+arrows resize · Esc done")
        };
        frame.put_clipped(0, y, frame.cols, text, &Cell { fg: Color::Cyan, bg: bar, ..Cell::default() });
    }
}

fn visible_floats(window: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    window["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|layer| layer["kind"] != "tiled" && layer["state"] != "minimized" && layer["layer_id"].is_string())
}

fn adjustment_target(connection: u64, raw: &Value) -> Option<Adjust> {
    let window = Window::of(raw);
    let layer = focused_float(raw)?;
    Some(Adjust { connection, window: window.id()?.to_owned(), layer: layer["layer_id"].as_str()?.to_owned() })
}

fn focused_float(raw: &Value) -> Option<&Value> {
    let window = Window::of(raw);
    if window.fullscreen_zoomed_block_id().is_some() {
        return None;
    }
    let block = window.focused_block_id()?;
    let layer = visible_floats(raw).find(|layer| layer_has_block(layer, block))?;
    float_bounds(layer)?;
    Some(layer)
}

fn layer_has_block(layer: &Value, block: &str) -> bool {
    layer["blocks"].as_array().into_iter().flatten().any(|b| b["block_id"] == block)
}

fn next_float(window: &Value) -> Option<(&str, &str, bool)> {
    let focused = Window::of(window).focused_block_id();
    let mut layers = visible_floats(window);
    let front = layers.next_back()?;
    let target = if let Some(focused) = focused
        && visible_floats(window).any(|layer| layer_has_block(layer, focused))
    {
        layers.find(|layer| !layer_has_block(layer, focused)).unwrap_or(front)
    } else {
        front
    };
    let block = focused
        .filter(|&id| layer_has_block(target, id))
        .or_else(|| target["blocks"].as_array()?.iter().find_map(|b| b["block_id"].as_str()))?;
    Some((target["layer_id"].as_str()?, block, !std::ptr::eq(target, front)))
}

fn can_adjust(area: Rect) -> bool {
    area.w >= 3 && area.h >= 3
}

fn adjust_bounds(mut bounds: [f64; 4], area: Rect, axis: usize, step: i16, resize: bool) -> Option<[f64; 4]> {
    if !can_adjust(area) {
        return None;
    }
    let available = [area.w, area.h][axis];
    let (start, len) = float_axis(bounds[axis], bounds[axis + 2], available);
    let (next_start, next_len) = if resize {
        (start, len.saturating_add_signed(step).clamp(3, available - start))
    } else {
        (start.saturating_add_signed(step).min(available - len), len)
    };
    if (start, len) == (next_start, next_len) {
        return None;
    }
    bounds[axis] = f64::from(next_start) / f64::from(available);
    bounds[axis + 2] = f64::from(next_len) / f64::from(available);
    Some(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        test_peer::Peer,
        tests::{key, no_request, prefix},
    };

    fn window() -> Value {
        json!({
            "window_id":"w", "focused_block_id":"front", "tiled_zoomed_block_id":"tile",
            "layers":[
                {"kind":"tiled", "bounds":[0,0,1,1], "layout":{"block_id":"tile"},
                    "blocks":[{"block_id":"tile", "owner":"fixture", "flavor":"fixture.placeholder"}]},
                {"kind":"floating", "layer_id":"a", "bounds":[0.25,0.25,0.5,0.5], "layout":{"block_id":"back"},
                    "blocks":[{"block_id":"back", "owner":"fixture", "flavor":"fixture.placeholder"}]},
                {"kind":"floating", "layer_id":"b", "bounds":[0.25,0.25,0.5,0.5], "layout":{"block_id":"front"},
                    "blocks":[{"block_id":"front", "owner":"fixture", "flavor":"fixture.placeholder"}]},
                {"kind":"floating", "layer_id":"c", "state":"minimized", "bounds":[0,0,1,1],
                    "blocks":[{"block_id":"hidden", "owner":"fixture", "flavor":"fixture.placeholder"}]},
            ]
        })
    }

    fn view(window: Value) -> Value {
        json!({"session_id":"s", "active_window_id":"w", "revision":1, "windows":[window]})
    }

    async fn fixture() -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>) {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, _) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, messages) = mpsc::unbounded_channel();
        let mut app = App::new(endpoint, ctl, "s".into(), (1, view(window())), (80, 25), data_tx, msg_tx);
        app.render_to(&mut Vec::new()).unwrap();
        (app, peer, messages)
    }

    fn command(app: &mut App, c: char) {
        prefix(app);
        key(app, KeyCode::Char(c), KeyModifiers::NONE);
    }

    #[test]
    fn steps_use_the_drawn_grid_and_respect_edges_and_minimum_frame() {
        let bounds = [0.25, 0.20, 0.50, 0.40];
        let area = Rect { x: 4, y: 3, w: 20, h: 10 };
        assert_eq!(adjust_bounds(bounds, area, 0, 1, false), Some([0.30, 0.20, 0.50, 0.40]));
        assert_eq!(adjust_bounds(bounds, area, 1, 1, true), Some([0.25, 0.20, 0.50, 0.50]));
        for (bounds, area, step, resize) in [
            (bounds, Rect { w: 2, ..area }, 1, true),
            ([0.0, 0.0, 0.15, 0.30], area, -1, true),
            ([0.75, 0.20, 0.25, 0.40], area, 1, true),
            ([0.75, 0.20, 0.25, 0.40], area, 1, false),
        ] {
            assert_eq!(adjust_bounds(bounds, area, 0, step, resize), None);
        }
    }

    #[test]
    fn focus_cycles_in_stack_order_and_adjustment_preserves_tiled_zoom() {
        let mut w = window();
        assert_eq!(next_float(&w), Some(("a", "back", true)));
        assert!(focused_float(&w).is_some());
        w["zoomed_block_id"] = json!("front");
        assert!(focused_float(&w).is_none());
        assert_eq!(next_float(&w), Some(("a", "back", true)));
        w["focused_block_id"] = json!("tile");
        w["zoomed_block_id"] = json!("tile");
        assert_eq!(next_float(&w), Some(("b", "front", false)));
    }

    #[tokio::test]
    async fn float_commands_use_the_server_layer_and_normal_pane_close() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut peer, mut msgs) = fixture().await;
            command(&mut app, 'F');
            let create = peer.next().await;
            assert_eq!(create["method"], "session.new_layer");
            assert_eq!(create["payload"]["window_id"], "w");
            assert_eq!(create["payload"]["layout"], session::shell_layout(None));
            assert_eq!(create["payload"]["focus"], true);
            assert!(create["payload"]["idempotency_key"].is_string());
            peer.answer(&create, json!({"layer_id":"new", "block_ids":["new-block"], "revision":2})).await;

            command(&mut app, 'O');
            let raise = peer.next().await;
            assert_eq!(raise["method"], "session.raise_layer");
            assert_eq!(raise["payload"], json!({"session_id":"s", "layer_id":"a"}));
            peer.answer(&raise, json!({"revision":3})).await;
            let focus = peer.next().await;
            assert_eq!(focus["method"], "session.focus_block");
            assert_eq!(focus["payload"], json!({"session_id":"s", "block_id":"back"}));
            peer.answer(&focus, json!({"revision":4})).await;
            let read = peer.next().await;
            assert_eq!(read["method"], "session.view");
            let mut w = window();
            w["layers"].as_array_mut().unwrap().swap(1, 2);
            w["focused_block_id"] = json!("back");
            let mut updated = view(w);
            updated["revision"] = json!(4);
            peer.answer(&read, updated).await;
            app.on_msg(msgs.recv().await.unwrap());
            app.render_to(&mut Vec::new()).unwrap();
            command(&mut app, 'x');
            let close = peer.next().await;
            assert_eq!(close["method"], "block.close");
            assert_eq!(close["payload"], json!({"session_id":"s", "block_id":"back", "undoable":true}));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn refused_step_keeps_server_bounds_and_drops_input_while_pending() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, mut peer, mut msgs) = fixture().await;
            command(&mut app, 'm');
            let right = |app: &mut App| key(app, KeyCode::Right, KeyModifiers::NONE);
            right(&mut app);
            let request = peer.next().await;
            assert_eq!(request["method"], "session.resize_layer");
            assert_eq!(
                request["payload"],
                json!({"session_id":"s", "layer_id":"b", "bounds":[21.0/80.0, 0.25, 0.5, 0.5]})
            );
            right(&mut app);
            no_request(&mut peer).await;
            peer.send(json!({"type":"response", "id":request["id"],
                "error":{"code":"forbidden", "message":"fixture refusal"}}))
                .await;
            let read = peer.next().await;
            assert_eq!(read["method"], "session.view");
            peer.answer(&read, view(window())).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.status.as_deref(), Some("Rex refused the float adjustment"));
            assert_eq!(
                float_bounds(focused_float(app.active_window().unwrap()).unwrap()),
                Some([0.25, 0.25, 0.5, 0.5])
            );
            no_request(&mut peer).await;

            key(&mut app, KeyCode::Right, KeyModifiers::SHIFT);
            let resize = peer.next().await;
            assert_eq!(resize["method"], "session.resize_layer");
            assert_eq!(resize["payload"]["bounds"], json!([0.25, 0.25, 41.0 / 80.0, 0.5]));
        })
        .await
        .unwrap();
    }
}
