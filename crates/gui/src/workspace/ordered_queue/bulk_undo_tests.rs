use std::time::Duration;

use futures::SinkExt;
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;

use super::{Msg, Ordered, OrderedTx, UndoOutcome, tests::bulk_undo::*};
use crate::{history::Location, workspace::tests::TestPeer};

const WAIT: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(50);

fn submit_undo(tx: &OrderedTx, connection: u64, origin: &str) -> (oneshot::Receiver<()>, watch::Receiver<()>) {
    let (sent, submitted) = oneshot::channel();
    let (settled, pending) = watch::channel(());
    let origin = Some(Location::new(SESSION, origin, "pane"));
    tx.send(Ordered::UndoClose { connection, navigation: 1, sent, settled, focus: None, origin, input: None }).unwrap();
    (submitted, pending)
}

async fn undo_call(peer: &mut TestPeer) -> Value {
    let call = next_call(peer, WAIT).await;
    assert_eq!(call["method"], "client.undo_close");
    assert_eq!(call["payload"], json!({}));
    call
}

async fn finished(results: &mut mpsc::UnboundedReceiver<Msg>) -> (UndoOutcome, watch::Sender<()>) {
    let Msg::UndoFinished { navigation: 1, outcome, settled, .. } =
        timeout(WAIT, results.recv()).await.unwrap().unwrap()
    else {
        panic!("expected one undo completion")
    };
    (outcome, settled)
}

#[tokio::test]
async fn a_new_batch_with_zero_or_one_completions_uses_one_undo_request() {
    for completed in [false, true] {
        let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
        let connection = ctl.connection();
        let view = close_others_view(false);
        for target in ["tab-b", "tab-c"] {
            tx.send(Ordered::Close(close_other(false, target, connection, 1), None)).unwrap();
        }
        for target in ["gone", if completed { "tab-e" } else { "also-gone" }] {
            tx.send(Ordered::Close(close_other(false, target, connection, 2), None)).unwrap();
        }
        let (sent, _) = submit_undo(&tx, connection, "tab-a");
        answer_closes(&mut peer, false, &["tab-b", "tab-c"], &view).await;
        for _ in 0..if completed { 1 } else { 2 } {
            let attach = next_call(&mut peer, WAIT).await;
            assert_eq!(attach["method"], "session.attach");
            reply(&mut peer, &attach, json!({"view": view})).await;
        }
        if completed {
            answer_closes(&mut peer, false, &["tab-e"], &view).await;
        }
        let call = undo_call(&mut peer).await;
        timeout(WAIT, sent).await.unwrap().unwrap();
        let expected = if completed { "tab-e" } else { "tab-c" };
        reply(&mut peer, &call, json!({"session_id": SESSION, "window_id": expected})).await;
        assert!(
            matches!(finished(&mut results).await.0, UndoOutcome::Restored { tab: Some(tab), .. } if tab == expected)
        );
        no_call(&mut peer, QUIET).await;
        ctl.close();
    }
}

#[tokio::test]
async fn undo_consumes_the_batch_even_when_attachment_refuses_the_connection() {
    let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
    let connection = ctl.connection();
    for target in ["tab-b", "tab-c"] {
        tx.send(Ordered::Close(close_other(false, target, connection, 1), None)).unwrap();
    }
    let (sent, mut pending) = submit_undo(&tx, connection.wrapping_add(1), "tab-a");
    answer_closes(&mut peer, false, &["tab-b", "tab-c"], &close_others_view(false)).await;
    assert!(timeout(WAIT, sent).await.unwrap().is_err());
    assert!(timeout(WAIT, pending.changed()).await.unwrap().is_err());
    assert!(results.try_recv().is_err());
    no_call(&mut peer, QUIET).await;

    let (sent, _) = submit_undo(&tx, connection, "tab-a");
    let call = undo_call(&mut peer).await;
    timeout(WAIT, sent).await.unwrap().unwrap();
    reply(&mut peer, &call, json!({"session_id": SESSION, "window_id": "tab-c"})).await;
    assert!(matches!(finished(&mut results).await.0, UndoOutcome::Restored { tab: Some(tab), .. } if tab == "tab-c"));
    no_call(&mut peer, QUIET).await;
    ctl.close();
}

#[tokio::test]
async fn group_return_uses_the_undo_origin_and_does_not_refocus_a_restored_origin() {
    for restored_origin in [false, true] {
        let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
        let connection = ctl.connection();
        let targets = ["tab-b", "tab-c", "tab-d"];
        for target in targets {
            tx.send(Ordered::Close(close_other(false, target, connection, 1), None)).unwrap();
        }
        let (sent, mut pending) = submit_undo(&tx, connection, if restored_origin { "tab-d" } else { "tab-e" });
        answer_closes(&mut peer, false, &targets, &close_others_view(false)).await;

        let first = undo_call(&mut peer).await;
        timeout(WAIT, sent).await.unwrap().unwrap();
        assert!(pending.has_changed().is_ok());
        reply(&mut peer, &first, json!({"session_id": SESSION, "window_id": "tab-d"})).await;
        let second = undo_call(&mut peer).await;
        peer.send(Message::text(
            json!({
                "type": "response", "id": second["id"], "error": {"code": "refused", "message": "fixture refusal"}
            })
            .to_string(),
        ))
        .await
        .unwrap();

        if !restored_origin {
            let focus = crate::workspace::tests::assert_focus_wire(
                &next_wire(&mut peer, WAIT).await,
                r#""method":"session.focus_window","payload":{"session_id":"lab","window_id":"tab-e"}}"#,
            );
            reply(&mut peer, &focus, json!({})).await;
        }
        let (outcome, settled) = finished(&mut results).await;
        let UndoOutcome::Group { total, restored, unanswered, failure, .. } = outcome else {
            panic!("expected a partial group result");
        };
        assert_eq!((total, restored.len(), unanswered), (3, 1, false));
        assert!(matches!(&restored[0], UndoOutcome::Restored { tab: Some(tab), .. } if tab == "tab-d"));
        assert!(failure.unwrap().contains("fixture refusal"));
        assert!(pending.has_changed().is_ok(), "settled must survive in the UI handoff");
        drop(settled);
        assert!(pending.changed().await.is_err());
        assert!(results.try_recv().is_err());
        no_call(&mut peer, QUIET).await;

        let (_sent, _) = submit_undo(&tx, connection, "tab-a");
        let call = undo_call(&mut peer).await;
        reply(&mut peer, &call, json!({"session_id": SESSION, "window_id": "tab-c"})).await;
        assert!(
            matches!(finished(&mut results).await.0, UndoOutcome::Restored { tab: Some(tab), .. } if tab == "tab-c")
        );
        no_call(&mut peer, QUIET).await;
        ctl.close();
    }
}
