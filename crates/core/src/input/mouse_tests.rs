use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

use super::tests::{data, input, nothing_more, settled};
use super::*;
use crate::control::{
    Event,
    tests::{answer, next_request, select_protocol, serve_one, until_closed, welcome},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum MouseDisconnect {
    BeforeRelease,
    ReleaseQueued,
    PressUnanswered,
    ReleaseUnanswered,
}

async fn mouse_disconnect(case: MouseDisconnect) {
    use MouseDisconnect::*;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (disconnect, wait) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let accept = || async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
            ws.next().await.unwrap().unwrap();
            let rev = crate::control::API_REVISION;
            ws.send(Message::text(welcome(rev, 0, rev, "token", true).to_string())).await.unwrap();
            ws
        };
        let mut ws = accept().await;
        let press = next_request(&mut ws).await;
        assert_eq!(data(&press), "\x1b[<0;1;1M");
        if case != PressUnanswered {
            answer(&mut ws, &press, json!({})).await;
        }
        if case == ReleaseQueued {
            assert_eq!(data(&next_request(&mut ws).await), "blocker");
        }
        if case == ReleaseUnanswered {
            assert_eq!(data(&next_request(&mut ws).await), "\x1b[<0;1;1m");
        }
        wait.await.unwrap();
        drop(ws);

        let mut ws = accept().await;
        if matches!(case, BeforeRelease | ReleaseQueued) {
            let release = next_request(&mut ws).await;
            assert_eq!(release["method"], "block.method");
            assert_eq!(release["payload"]["session_id"], "s");
            assert_eq!(release["payload"]["block_id"], "b");
            assert_eq!(data(&release), "\x1b[<0;1;1m");
            answer(&mut ws, &release, json!({})).await;
        }
        nothing_more(&mut ws).await;
    });
    let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    let hold = input.mouse_press(ctl.connection(), "s", "b", b"\x1b[<0;1;1M".to_vec()).unwrap();
    if case != PressUnanswered {
        settled(&input).await;
    }
    if case == ReleaseQueued {
        input.write("s", "b", b"blocker");
    }
    let release = b"\x1b[<0;1;1m".to_vec();
    let (mut recovered, hold) = if matches!(case, ReleaseQueued | ReleaseUnanswered) {
        (Some(hold.release(release.clone())), None)
    } else {
        (None, Some(hold))
    };
    disconnect.send(()).unwrap();
    assert!(matches!(events.recv().await, Some(Event::Lost(_))));
    assert!(!ctl.is_up());
    if let Some(hold) = hold {
        recovered = Some(hold.release(release));
    }
    let Some(Event::Back { connection, .. }) = events.recv().await else { panic!("did not reconnect") };
    let mut recovered = recovered.unwrap();
    recovered.recover(connection);
    recovered.recover(connection);
    peer.await.unwrap();
    ctl.close();
}

#[tokio::test]
async fn mouse_release_during_disconnect_reaches_the_original_pane_once() {
    tokio::time::timeout(Duration::from_secs(5), mouse_disconnect(MouseDisconnect::BeforeRelease)).await.unwrap();
}

#[tokio::test]
async fn queued_mouse_release_is_recovered_if_the_connection_drops_before_it_sends() {
    tokio::time::timeout(Duration::from_secs(5), mouse_disconnect(MouseDisconnect::ReleaseQueued)).await.unwrap();
}

#[tokio::test]
async fn unanswered_mouse_press_does_not_authorize_a_release() {
    tokio::time::timeout(Duration::from_secs(5), mouse_disconnect(MouseDisconnect::PressUnanswered)).await.unwrap();
}

#[tokio::test]
async fn unanswered_mouse_release_is_never_retried() {
    tokio::time::timeout(Duration::from_secs(5), mouse_disconnect(MouseDisconnect::ReleaseUnanswered)).await.unwrap();
}

#[tokio::test]
async fn a_mouse_release_discarded_on_a_live_connection_is_settled() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let press = next_request(&mut ws).await;
        assert_eq!(data(&press), "press");
        answer(&mut ws, &press, json!({})).await;
        let blocker = next_request(&mut ws).await;
        assert_eq!(data(&blocker), "blocker");
        let error = json!({"type":"response", "id":blocker["id"], "seq":0,
            "error":{"code":"refused", "message":"no write"}});
        ws.send(Message::text(error.to_string())).await.unwrap();
        nothing_more(&mut ws).await;
    })
    .await;
    let (ctl, _) = Control::connect(&endpoint).await.unwrap();
    let (input, mut errors) = input(&ctl);
    let hold = input.mouse_press(ctl.connection(), "s", "b", b"press".to_vec()).unwrap();
    settled(&input).await;
    input.write("s", "b", b"blocker");
    let release = hold.release(b"release".to_vec());
    assert!(tokio::time::timeout(Duration::from_secs(2), errors.recv()).await.unwrap().unwrap().contains("refused"));
    assert!(ctl.is_up());
    assert!(!release.pending(), "discarded release was left pending");
    peer.await.unwrap();
    ctl.close();
}

#[tokio::test]
async fn a_deferred_release_discarded_on_a_live_connection_is_not_recoverable() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let press = next_request(&mut ws).await;
        assert_eq!(data(&press), "press");
        answer(&mut ws, &press, json!({})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _) = Control::connect(&endpoint).await.unwrap();
    let (input, _) = input(&ctl);
    let hold = input.mouse_press(ctl.connection(), "s", "b", b"press".to_vec()).unwrap();
    settled(&input).await;
    let (release, write) = hold.prepare_release(b"release".to_vec());
    assert!(release.pending());
    write.unwrap().discard_after_failure();
    assert!(!release.pending());
    ctl.close();
    peer.await.unwrap();
}
