use super::*;
use crate::{
    input::{PasteReservation, PasteWrite, TerminalInput},
    keys::RexKey,
    paste::TEXT_DROP_LIMIT,
    view::SessionView,
};

async fn fixture(answer: Answer) -> (Rex, TerminalInput, mpsc::UnboundedReceiver<String>) {
    let rex = Rex::start(answer).await;
    let ctl = Control::connect(&rex.endpoint).await.unwrap().0;
    let (tx, rx) = mpsc::unbounded_channel();
    let input = TerminalInput::new(ctl, tokio::runtime::Handle::current(), move |msg| {
        let _ = tx.send(msg);
    });
    (rex, input, rx)
}

fn reserve(input: &TerminalInput, bracketed: bool) -> PasteReservation {
    let view = json!({"windows":[{"layers":[{"blocks":[{
        "block_id":"target", "creator_name":"com.superlogical.terminal", "drop":["file", "text/plain"]
    }]}]}]});
    let mut slot = input.reserve_paste("session", "target", bracketed).unwrap();
    slot.allow_text_drop(SessionView::of(&view).block("target"));
    slot
}

async fn settled(input: &TerminalInput) {
    time::timeout(SOON, async {
        while input.has_pending_input() {
            time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn one_text_drop_holds_the_lane_through_close_and_never_sends_its_own_brackets() {
    for bracketed in [false, true] {
        let (mut rex, input, mut notices) = fixture(accept).await;
        input.write("session", "target", b"before");
        let mut slot = reserve(&input, bracketed);
        let mut done = slot.completion();
        input.key_to_block("session", "target", RexKey::named("enter").to_json());
        let mut text = "é".repeat(TEXT_DROP_LIMIT / 2);
        if !bracketed {
            text.replace_range(..4, "\r\n\n\t");
        }
        assert!(slot.fill(&text));
        let expected = if bracketed { text } else { text.replace("\r\n", "\r").replace('\n', "\r") };
        let (_, mut ws) = rex.opened().await;
        let archive = receive(&mut ws).await.unwrap();
        assert_eq!(
            rex.asked(DROP),
            [json!({"session_id":"session", "block_id":"target", "args":{
                "items":[{"kind":"data", "mime":"text/plain", "size":expected.len()}]
            }})]
        );
        let connect = &rex.asked("data.connect")[0];
        assert_eq!(connect["session_id"], "session");
        assert_eq!(connect["block_id"], "target");
        assert_eq!(connect["data_ref_id"], "ref-0");
        assert_eq!(&archive[tar::BLOCK..tar::BLOCK + expected.len()], expected.as_bytes());
        assert!(archive[tar::BLOCK + expected.len()..].iter().all(|&b| b == 0));
        assert!(matches!(done.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
        assert!(rex.asked("client.key").is_empty());
        close(&mut ws, 1000, "").await;
        assert_eq!(time::timeout(SOON, done).await.unwrap().unwrap(), PasteWrite::Acknowledged);
        settled(&input).await;
        let calls = rex.calls.lock().unwrap();
        assert_eq!(
            calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
            ["block.method", DROP, "data.connect", "client.key"]
        );
        assert_eq!(calls[0].1["args"]["data"], "before");
        assert_eq!(calls[3].1["block_id"], "target");
        assert!(notices.try_recv().is_err());
    }
}

#[tokio::test]
async fn failed_paste_never_replays_as_writes_or_releases_a_waiting_enter() {
    for (answer, stream) in [
        (accept as Answer, true),
        ((|_| Some(json!({"payload":{"send":[]}}))) as Answer, false),
        ((|_| Some(json!({"error":{"code":"refused", "message":"no paste"}}))) as Answer, false),
    ] {
        let (mut rex, input, mut notices) = fixture(answer).await;
        if stream {
            assert!(input.reserve_paste_on_connection(0, "session", "target", false).is_none());
            assert!(notices.try_recv().is_ok());
        }
        let mut slot = reserve(&input, true);
        let done = slot.completion();
        input.key_to_block("session", "target", RexKey::named("enter").to_json());
        assert!(slot.fill(&"x".repeat(1 << 20)));
        if stream {
            let (_, mut ws) = rex.opened().await;
            receive(&mut ws).await.unwrap();
            drop(ws);
        }
        assert_eq!(time::timeout(SOON, done).await.unwrap().unwrap(), PasteWrite::Failed);
        settled(&input).await;
        let notice = notices.try_recv().unwrap();
        if stream {
            assert_eq!(notice, crate::input::PASTE_UNCONFIRMED);
        }
        assert_eq!(rex.asked(DROP).len(), 1);
        assert_eq!(rex.asked("data.connect").len(), usize::from(stream));
        assert!(rex.asked("block.method").is_empty() && rex.asked("client.key").is_empty());
    }
}

#[tokio::test]
async fn a_cancelled_drop_cannot_discard_fresh_input_on_the_same_lane() {
    use crate::control::tests::{answer, next_request, serve_one};
    for switch in [false, true] {
        let (seen, first) = tokio::sync::oneshot::channel();
        let (endpoint, server) = serve_one(|mut ws| async move {
            let drop = next_request(&mut ws).await;
            assert_eq!(drop["method"], DROP);
            seen.send(()).unwrap();
            let fresh = next_request(&mut ws).await;
            assert_eq!(fresh["payload"]["args"]["data"], "fresh");
            answer(&mut ws, &drop, json!({"send":[{"item":0,"ref":"retired"}]})).await;
            answer(&mut ws, &fresh, json!({})).await;
            let next = next_request(&mut ws).await;
            assert_eq!(next["payload"]["args"]["data"], "after");
            answer(&mut ws, &next, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let ctl = Control::connect(&endpoint).await.unwrap().0;
        let input = TerminalInput::new(ctl.clone(), tokio::runtime::Handle::current(), |msg| panic!("{msg}"));
        let mut slot = reserve(&input, true);
        let done = slot.completion();
        assert!(slot.fill(&"x".repeat(1 << 20)));
        input.write("session", "target", b"discard");
        time::timeout(SOON, first).await.unwrap().unwrap();
        if switch {
            input.cancel_text_drops();
        } else {
            input.set_unavailable(ctl.connection(), ["target".into()].into(), None);
            input.set_unavailable(ctl.connection(), Default::default(), None);
        }
        assert_eq!(done.await.unwrap(), PasteWrite::Failed);
        input.write("session", "target", b"fresh");
        input.write("session", "target", b"after");
        settled(&input).await;
        ctl.close();
        time::timeout(SOON, server).await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn a_late_drop_reply_cannot_start_a_stream_or_resubmit_the_text() {
    use crate::control::tests::{answer, next_request, serve_one};
    let (release, wait) = tokio::sync::oneshot::channel();
    let (endpoint, server) = serve_one(|mut ws| async move {
        let first = next_request(&mut ws).await;
        assert_eq!(first["method"], DROP);
        wait.await.unwrap();
        answer(&mut ws, &first, json!({"send":[{"item":0,"ref":"late"}]})).await;
        let fresh = next_request(&mut ws).await;
        assert_eq!(fresh["method"], "block.method");
        assert_eq!(fresh["payload"]["args"]["data"], "fresh");
        answer(&mut ws, &fresh, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let ctl = Control::connect(&endpoint).await.unwrap().0.with_short_reply_deadline();
    let input = TerminalInput::new(ctl.clone(), tokio::runtime::Handle::current(), |_| {});
    let mut slot = reserve(&input, false);
    let done = slot.completion();
    input.write("session", "target", b"discard");
    assert!(slot.fill(&"x".repeat(1 << 20)));
    assert_eq!(time::timeout(SOON, done).await.unwrap().unwrap(), PasteWrite::Failed);
    release.send(()).unwrap();
    input.write("session", "target", b"fresh");
    settled(&input).await;
    ctl.close();
    time::timeout(SOON, server).await.unwrap().unwrap();
}

#[tokio::test]
async fn small_oversized_and_mode_sensitive_text_use_the_existing_writes() {
    let (rex, input, _notices) = fixture(accept).await;
    for (text, bracketed) in [
        ("small".into(), true),
        ("x".repeat(TEXT_DROP_LIMIT + 1), false),
        ("x".repeat(1 << 20) + "\n", true),
        ("x".repeat(1 << 20) + "\x1b[201~", true),
        ("x".repeat(1 << 20) + "\0", false),
    ] {
        let mut slot = reserve(&input, bracketed);
        let done = slot.completion();
        assert!(slot.fill(&text));
        assert_eq!(time::timeout(SOON, done).await.unwrap().unwrap(), PasteWrite::Acknowledged);
        let got =
            rex.asked("block.method").iter().map(|call| call["args"]["data"].as_str().unwrap()).collect::<String>();
        assert_eq!(got, crate::paste::pieces(&text, bracketed, usize::MAX).concat());
        assert!(rex.asked(DROP).is_empty());
        rex.calls.lock().unwrap().clear();
    }
}
