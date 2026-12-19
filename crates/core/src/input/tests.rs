mod property;

use std::{cell::RefCell, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::control::{
    Event,
    tests::{PeerWs, answer, next_request, select_protocol, welcome},
};

thread_local! {
    pub(super) static BEFORE_DEFERRED_KEY_LOCK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

pub(super) fn input(ctl: &Control) -> (TerminalInput, mpsc::UnboundedReceiver<String>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let input = TerminalInput::new(ctl.clone(), Handle::current(), move |msg| {
        let _ = tx.send(msg);
    });
    (input, rx)
}

#[derive(Clone, Default)]
pub(super) struct Failures(Arc<Mutex<Vec<InputFailure>>>);

impl InputObserver for Failures {
    fn capture(&self, _connection: u64) -> Option<u64> {
        Some(17)
    }

    fn failure(&self, _connection: u64, capture: u64, failure: InputFailure) {
        assert_eq!(capture, 17);
        self.0.lock().unwrap().push(failure);
    }
}

impl Failures {
    pub(super) fn check(&self, expected: &[InputFailure]) {
        assert_eq!(self.0.lock().unwrap().as_slice(), expected);
    }
}

pub(super) fn input_with_failures(
    ctl: &Control,
    observed: bool,
) -> (TerminalInput, mpsc::UnboundedReceiver<String>, Failures) {
    let failures = Failures::default();
    let (input, reports) = if observed {
        let (tx, rx) = mpsc::unbounded_channel();
        let input = TerminalInput::new_observed(
            ctl.clone(),
            Handle::current(),
            move |msg| {
                let _ = tx.send(msg);
            },
            failures.clone(),
        );
        (input, rx)
    } else {
        input(ctl)
    };
    (input, reports, failures)
}

pub(super) fn data(request: &Value) -> &str {
    request["payload"]["args"]["data"].as_str().unwrap()
}

/// Fails if a request arrives within a tenth of a second.
pub(super) async fn nothing_more(ws: &mut PeerWs) {
    let early = tokio::time::timeout(Duration::from_millis(100), next_request(ws)).await;
    assert!(early.is_err(), "sent too soon: {}", early.unwrap());
}

/// Waits until every lane has had its answers.
pub(super) async fn settled(input: &TerminalInput) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !input.shared.state.lock().unwrap().lanes.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("input never settled");
}

pub(super) fn typed(c: char) -> Value {
    crate::keys::RexKey::typed(c).to_json()
}

pub(super) async fn refuse_key(ws: &mut PeerWs, request: &Value) {
    let reply = json!({"type": "response", "id": request["id"], "seq": 0,
        "error": {"code": "not_found", "message": "block not found"}});
    ws.send(Message::text(reply.to_string())).await.unwrap();
}

pub(super) fn physical_press(input: &TerminalInput, c: char) -> KeyHold {
    input.physical_key("s", "b", typed(c), &[], PhysicalKey { code: u32::from(c), pair_release: true }, false).unwrap()
}

pub(super) fn released(c: char) -> Value {
    let mut key = crate::keys::RexKey::typed(c);
    key.action = "release";
    key.text.clear();
    key.to_json()
}
