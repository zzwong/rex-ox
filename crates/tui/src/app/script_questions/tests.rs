use ghostty_vt::{
    Terminal,
    fmt::{Format, Formatter, FormatterOptions},
    terminal::Options,
};
use rex_core::control;
use serde_json::json;
use tokio::sync::mpsc;
use unicode_width::UnicodeWidthChar;

use super::*;
use crate::{
    app::{
        test_peer::Peer,
        tests::{
            host_bytes, host_reader, key, no_request, prefix, received_key, recovery_fixture, recovery_fixture_at,
        },
    },
    frame::Frame,
    input::InputTarget,
};

const TIMEOUT: Duration = Duration::from_secs(5);
const SECRET: &str = "private-fixture";
const INPUT: &str = "input";
const ICONS: [&str; 16] = [
    "document", "folder", "branch", "terminal", "code", "server", "database", "package", "globe", "link", "person",
    "tag", "clock", "star", "gear", "plus",
];

fn question(prompt: Value) -> Question {
    let payload = json!({"call_id": "q", "prompt": prompt, "timeout_ms": 40000});
    Question::decode(&payload, 1, Instant::now() + TIMEOUT).unwrap()
}

fn grid(question: &Question, (cols, rows): (u16, u16)) -> Vec<String> {
    let mut frame = Frame::new(cols, rows);
    question.draw(&mut frame, "This Computer", None);
    (0..rows).map(|y| (0..cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect()).collect()
}

fn approve(app: &mut App) {
    app.script_questions.permission = Permission::for_server(
        app.attachment.endpoint(),
        "/local.sock",
        &json!({
            "allowed_hosts": [app.attachment.endpoint()]
        }),
    );
}

async fn event(
    app: &mut App,
    peer: &mut Peer,
    events: &mut mpsc::UnboundedReceiver<control::Event>,
    ty: &str,
    payload: Value,
) {
    peer.send(json!({"type": "event", "payload": {"type": ty, "payload": payload}})).await;
    let event = events.recv().await.unwrap();
    assert!(app.on_control(event).is_none());
}

async fn request(
    app: &mut App,
    peer: &mut Peer,
    events: &mut mpsc::UnboundedReceiver<control::Event>,
    id: &str,
    prompt: Value,
) {
    event(app, peer, events, "client_prompt_requested", json!({"call_id": id, "prompt": prompt, "timeout_ms": 40000}))
        .await;
}

fn open(app: &mut App) -> String {
    assert!(app.script_questions.waiting());
    prefix(app);
    key(app, KeyCode::Char('i'), KeyModifiers::NONE);
    let mut output = Vec::new();
    app.render_to(&mut output).unwrap();
    assert!(matches!(app.display.target(), InputTarget::ScriptQuestion(_)));
    String::from_utf8(output).unwrap()
}

async fn expect_reply(peer: &mut Peer, expected: Value) -> Value {
    let reply = peer.next().await;
    assert_eq!(reply["method"], "client.reply");
    assert_eq!(reply["payload"], expected);
    reply
}

#[test]
fn permission_is_local_and_matches_the_exact_endpoint() {
    let local = "/local.sock";
    let settings = json!({
        "allowed_hosts": ["HTTPS://invalid.test", "build.example.test", "https://staging.example.test:8443", "/other.sock"]
    });
    let label = |address, settings: &Value| Permission::for_server(address, local, settings).label;
    assert_eq!(label("unix:///local.sock", &settings).as_deref(), Some("This Computer"));
    assert_eq!(label("wss://BUILD.example.test:443/", &settings).as_deref(), Some("https://build.example.test"));
    assert!(label("unix:///other.sock", &settings).is_some());
    for address in
        ["http://build.example.test", "ssh://build.example.test", "./local.sock", "https://staging.example.test"]
    {
        assert_eq!(label(address, &settings), None);
    }
    assert_eq!(label(local, &json!({"local_allow_script_questions": false})), None);
    assert_eq!(label(local, &json!({"local_allow_script_questions": "true"})), None);
}

#[tokio::test]
async fn waiting_notice_is_visible_under_command_help_and_blocks_clicks_on_hidden_tabs() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        app.on_resize(32, 24);
        app.on_view(1, json!({"revision":5, "label":"long-session-name", "windows":[]}));
        prefix(&mut app);
        key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
        request(&mut app, &mut peer, &mut events, "waiting", json!({"kind": INPUT})).await;
        let version = peer.next().await;
        assert_eq!(version["method"], "server.version");
        peer.answer(&version, json!({"rex_version": "1.0.1"})).await;

        let mut frame = Vec::new();
        app.render_to(&mut frame).unwrap();
        assert!(String::from_utf8(frame).unwrap().contains("Script question · ^] i"));
        app.click_status(0);
        app.end_script_question(1, &json!({"call_id":"waiting"}));
        app.click_status(0);
        no_request(&mut peer).await;

        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        app.render_to(&mut Vec::new()).unwrap();
        app.click_status(0);
        assert_eq!(peer.next().await["method"], "session.list");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn host_colors_refresh_while_a_question_is_open() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(&mut app, &mut peer, &mut events, "question", json!({"kind": INPUT})).await;
        open(&mut app);
        let (mut reader, mut host) = host_reader(&mut app);

        // The terminal can gain focus while the question still owns the keyboard.
        app.theme_checked = Instant::now() - Duration::from_secs(2);
        host_bytes(&mut app, &mut reader, &mut host, b"\x1b[I", 1).await;
        assert!(app.theme_replies.is_some());
        host_bytes(&mut app, &mut reader, &mut host, b"\x1b]11;rgb:3333/4444/5555\x1b\\\x1b[?62;22c", 2).await;
        assert_eq!(app.theme.as_ref().map(|theme| &theme["background"]), Some(&json!("334455")));

        // A live scheme report does not need a focus change and its replies
        // must not enter the question's input field either.
        host_bytes(&mut app, &mut reader, &mut host, b"\x1b[?997;2n", 1).await;
        assert!(app.theme_replies.is_some());
        host_bytes(&mut app, &mut reader, &mut host, b"\x1b]11;rgb:1122/3344/5566\x07\x1b[?62;22c", 2).await;
        assert_eq!(app.theme.as_ref().map(|theme| &theme["background"]), Some(&json!("113355")));
        assert!(app.script_questions.open_stamp().is_some());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn waiting_question_shares_space_with_status_notice() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(&mut app, &mut peer, &mut events, "waiting", json!({"kind": INPUT})).await;
        app.on_view(
            1,
            json!({"revision":5, "label":"long-session-name", "active_window_id":"a",
                "windows":[{"window_id":"a", "label":"build"}]
            }),
        );
        app.status = Some("Notice 作業".into());
        for (width, show_question, show_tab) in
            [(120, true, true), (54, true, true), (40, true, false), (32, false, true)]
        {
            app.on_resize(width, 24);
            let mut frame = crate::frame::Frame::new(width, 1);
            let tabs = app.draw_status(&mut frame, 0);
            let line: String = (0..width).map(|x| frame.get(x, 0).unwrap().text.as_str()).collect();
            assert!(line.contains("Notice 作業"), "{line}");
            assert_eq!(line.contains("Script question · ^] i"), show_question, "{line}");
            let wide = (0..width).find(|&x| frame.get(x, 0).unwrap().text == "作").unwrap();
            assert_eq!(frame.get(wide + 1, 0).unwrap().text, "");
            assert_eq!(frame.get(wide + 2, 0).unwrap().text, "業");
            assert_eq!(!tabs.windows.is_empty(), show_tab, "{line}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn detach_waits_for_the_pending_question_cancellation() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(&mut app, &mut peer, &mut events, "waiting", json!({"kind": INPUT})).await;

        let cancel = app.cancel_script_question_before_close();
        tokio::pin!(cancel);
        let sent = tokio::select! {
            biased;
            () = &mut cancel => panic!("shutdown returned before the peer received the cancellation"),
            sent = expect_reply(&mut peer, prompt::reply("waiting", &Answer::Cancelled)) => sent,
        };
        peer.answer(&sent, json!({})).await;
        cancel.await;
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn input_stays_masked_and_has_one_reply_even_if_duplicated() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, mut msgs, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        let input = json!({"kind": INPUT, "title":"Sample\u{1b}]52;\u{7}", "value":"pre-"});
        request(&mut app, &mut peer, &mut events, "1", input.clone()).await;
        let (mut reader, mut writer) = host_reader(&mut app);
        host_bytes(&mut app, &mut reader, &mut writer, b"\x1di\r", 3).await;
        no_request(&mut peer).await;
        let mut frame = Vec::new();
        app.render_to(&mut frame).unwrap();
        assert!(matches!(app.display.target(), InputTarget::ScriptQuestion(_)));
        let frame = String::from_utf8(frame).unwrap();
        assert!(frame.contains("Sample ]52;"));
        assert!(frame.contains(&format!("From {}", app.attachment.endpoint())));
        assert!(!frame.contains("pre-"));
        let (cols, rows) = app.size;
        let mut host = Terminal::new(Options { cols, rows, max_scrollback: 0 }).unwrap();
        host.vt_write(frame.as_bytes());
        let paste = format!("\x1b[200~{SECRET}\n\x07\x1b[201~");
        host_bytes(&mut app, &mut reader, &mut writer, paste.as_bytes(), 1).await;
        let mut frame = Vec::new();
        app.render_to(&mut frame).unwrap();
        assert!(!std::str::from_utf8(&frame).unwrap().contains(SECRET));
        host.vt_write(&frame);
        let mut display = Vec::new();
        Formatter::new(&host, FormatterOptions::new().with_format(Format::Plain))
            .unwrap()
            .format_to(&mut display)
            .unwrap();
        assert!(std::str::from_utf8(&display).unwrap().contains(&"•".repeat(4 + SECRET.len())));
        let late_enter = received_key(&app, KeyCode::Enter, KeyModifiers::NONE);
        host_bytes(&mut app, &mut reader, &mut writer, b"\r", 1).await;
        let sent = expect_reply(&mut peer, prompt::reply("1", &Answer::Text(format!("pre-{SECRET}")))).await;
        peer.send(json!({
            "type": "response", "id":sent["id"],
            "error":{"code":"refused", "message":format!("invalid {SECRET}")}
        }))
        .await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.status.as_deref(), Some("Script answer was not confirmed"));
        app.on_input(late_enter);
        request(&mut app, &mut peer, &mut events, "1", input).await;
        assert!(app.script_questions.current.is_none());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn pick_supports_ids_multiple_order_and_a_masked_other_answer() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        let items = json!([{"id":"first/id", "title":"First", "selected":true}, "Second", "Third"]);
        for (id, options, keys, answer) in [
            ("1", json!({"kind":"pick", "items":items}), vec![KeyCode::Down], Answer::Ids(vec!["Second".into()])),
            (
                "2",
                json!({"kind":"pick", "items":items, "multiple":true}),
                vec![KeyCode::Down, KeyCode::Down, KeyCode::Char(' ')],
                Answer::Ids(vec!["first/id".into(), "Third".into()]),
            ),
            (
                "3",
                json!({"kind":"pick", "items": [], "allow_other":true}),
                vec![KeyCode::Char('o')],
                Answer::Text("o".into()),
            ),
        ] {
            request(&mut app, &mut peer, &mut events, id, options).await;
            open(&mut app);
            for code in keys {
                key(&mut app, code, KeyModifiers::NONE);
            }
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let sent = expect_reply(&mut peer, prompt::reply(id, &answer)).await;
            peer.answer(&sent, json!({})).await;
            app.render_to(&mut Vec::new()).unwrap();
        }
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn refused_malformed_and_concurrent_requests_get_one_decline_each() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        let input = json!({"kind": INPUT});
        request(&mut app, &mut peer, &mut events, "refused", input.clone()).await;
        let sent = expect_reply(&mut peer, prompt::decline("refused", REFUSED)).await;
        peer.answer(&sent, json!({})).await;
        assert!(!app.script_questions.waiting());
        approve(&mut app);
        for (index, malformed) in [
            json!({"kind":"pick", "items":[{"title":"missing ID"}]}),
            json!({"kind":"future"}),
            json!({"kind":"pick", "items":vec!["option"; MAX_CHOICES + 1]}),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("malformed-{index}");
            request(&mut app, &mut peer, &mut events, &id, malformed).await;
            let sent = expect_reply(&mut peer, prompt::decline(&id, "unsupported or invalid script question")).await;
            peer.answer(&sent, json!({})).await;
        }
        request(&mut app, &mut peer, &mut events, "first", input.clone()).await;
        open(&mut app);
        request(&mut app, &mut peer, &mut events, "concurrent", input).await;
        let sent = expect_reply(&mut peer, prompt::decline("concurrent", "another script question is pending")).await;
        peer.answer(&sent, json!({})).await;

        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        let sent = expect_reply(&mut peer, prompt::reply("first", &Answer::Cancelled)).await;
        peer.answer(&sent, json!({})).await;
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn only_r74_shows_the_asking_pane_with_the_question() {
    for revision in [73, 74] {
        let view = json!({"session_id":"s", "revision":4, "windows":[{"window_id":"w", "label":"Lab Alpha",
            "layers":[{"blocks":[{"block_id":"b", "label":"Files"}]}]}]});
        let (mut app, _, mut peer, _, mut events) = recovery_fixture_at(revision, view).await;
        approve(&mut app);
        let payload = json!({"call_id":"one", "session_id":"s", "block_id":"b", "timeout_ms":40000,
            "prompt":{"kind":INPUT, "title":"Rename"}});
        event(&mut app, &mut peer, &mut events, "client_prompt_requested", payload).await;
        let screen = open(&mut app);
        assert!(screen.contains("Rename"));
        assert_eq!(screen.contains("Tab 1 · “Lab Alpha” · “Files”"), revision == 74);
        let mut next = app.attachment.raw_view().clone();
        next["revision"] = json!(5);
        next["windows"][0]["label"] = json!("Documents");
        app.on_view(1, next);
        app.on_resize(90, 25);
        let mut out = Vec::new();
        app.render_to(&mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap().contains("Tab 1 · “Documents” · “Files”"), revision == 74);
        let mut next = app.attachment.raw_view().clone();
        next["revision"] = json!(6);
        next["windows"][0]["label"] = json!("Quarterly documents ready for internal review");
        app.on_view(1, next);
        app.on_resize(28, 12);
        let mut out = Vec::new();
        app.render_to(&mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap().contains("Tab 1 · “Quarterly"), revision == 74);
    }
}

#[tokio::test]
async fn a_narrow_question_only_accepts_a_visible_choice() {
    for (host, rows, icon) in [
        ("unix:///lab/extra-long-address.sock", 11, None),
        ("This Computer", 12, Some("sparkle")),
        ("unix:///lab/extra-long-address.sock", 11, Some("sparkle")),
    ] {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture_at(74, json!({"session_id":"s"})).await;
        app.script_questions.permission.label = Some(host.into());
        app.on_resize(28, rows);
        let payload = json!({"call_id":"one", "session_id":"s", "block_id":"b", "timeout_ms":40000,
            "prompt":{"kind":"pick", "title":"Choose one of the following items for the next stage in this job",
                "items":[{"id":"a", "title":"Amber", "icon":icon}]}});
        event(&mut app, &mut peer, &mut events, "client_prompt_requested", payload).await;
        let screen = open(&mut app);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        if screen.contains("Amber") {
            expect_reply(&mut peer, prompt::reply("one", &Answer::Ids(vec!["a".into()]))).await;
        } else {
            assert!(app.script_questions.current.is_some(), "accepted an invisible choice");
            assert!(screen.contains("Enlarge"));
            key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
            expect_reply(&mut peer, prompt::reply("one", &Answer::Cancelled)).await;
        }
    }
}

#[test]
fn a_pane_pick_never_paints_outside_a_small_frame() {
    let mut q = question(json!({"kind":"pick", "title":"Choose a project for the next step in this job",
        "items":[{"id":"a", "title":"Amber", "icon":"sparkle"}]}));
    q.prompt.pane = prompt::AskingPane::from_event(&json!({"session_id":"s", "block_id":"b"}), 74);
    for cols in 0..=32 {
        for rows in 0..=16 {
            let mut frame = Frame::new(cols, rows);
            q.painted = q.draw(&mut frame, "unix:///lab/extra-long-address.sock", None);
            let visible = (0..rows).any(|y| {
                (0..cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>().contains("Amber")
            });
            assert_eq!(q.can_answer((cols, rows), false), visible, "{cols}×{rows}");
        }
    }
}

#[tokio::test]
async fn an_undersized_field_waits_for_a_larger_paint_and_allows_escape() {
    let (mut app, _, mut peer, _, mut events) = recovery_fixture_at(74, json!({"session_id":"s"})).await;
    approve(&mut app);
    for id in ["resize", "cancel"] {
        app.on_resize(24, 8);
        app.render_to(&mut Vec::new()).unwrap();
        request(&mut app, &mut peer, &mut events, id, json!({"kind": INPUT})).await;
        assert!(open(&mut app).contains("Enlarge"));
        app.script_question_paste("hidden");
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.script_questions.current.as_ref().unwrap().text.is_empty());
        let answer = if id == "resize" {
            app.on_resize(80, 24);
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            assert!(app.script_questions.current.is_some());
            app.render_to(&mut Vec::new()).unwrap();
            app.script_question_paste("ok");
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            Answer::Text("ok".into())
        } else {
            key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
            Answer::Cancelled
        };
        let reply = expect_reply(&mut peer, prompt::reply(id, &answer)).await;
        peer.answer(&reply, json!({})).await;
    }
}

#[tokio::test]
async fn a_second_question_is_reported_as_busy_only_from_r73() {
    tokio::time::timeout(TIMEOUT, async {
        for (revision, code) in [(72, "not_supported"), (73, "conflict")] {
            let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
            let (mut app, _, mut peer, _, mut events) = recovery_fixture_at(revision, view).await;
            approve(&mut app);
            request(&mut app, &mut peer, &mut events, "first", json!({"kind": INPUT})).await;
            for (id, kind, code) in [("future", "future", "not_supported"), ("second", INPUT, code)] {
                request(&mut app, &mut peer, &mut events, id, json!({"kind": kind})).await;
                let sent = peer.next().await;
                assert_eq!(sent["method"], "client.reply");
                let payload = &sent["payload"];
                assert_eq!((&payload["call_id"], &payload["error"]["code"]), (&json!(id), &json!(code)), "r{revision}");
                peer.answer(&sent, json!({})).await;
            }
            assert_eq!(app.script_questions.current.as_ref().unwrap().prompt.call_id, "first");
            no_request(&mut peer).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_question_is_refused_until_esc_closes_the_last_one() {
    tokio::time::timeout(TIMEOUT, async {
        let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
        let (mut app, _, mut peer, _, mut events) = recovery_fixture_at(73, view).await;
        approve(&mut app);
        let input = json!({"kind": INPUT});
        request(&mut app, &mut peer, &mut events, "ended", input.clone()).await;
        open(&mut app);
        event(&mut app, &mut peer, &mut events, "client_prompt_ended", json!({"call_id":"ended"})).await;
        let mut output = Vec::new();
        app.render_to(&mut output).unwrap();
        assert!(String::from_utf8(output).unwrap().contains("Esc close · Script question ended"));

        request(&mut app, &mut peer, &mut events, "early", input.clone()).await;
        assert!(!app.script_questions.waiting(), "taken while the user still has a question to close");
        let busy = prompt::decline_busy("early", 73, "another script question is pending");
        let sent = expect_reply(&mut peer, busy).await;
        peer.answer(&sent, json!({})).await;

        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        request(&mut app, &mut peer, &mut events, "next", input).await;
        assert!(app.script_questions.waiting());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn expiry_and_server_withdrawal_consume_late_input_without_replying() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(&mut app, &mut peer, &mut events, "expired", json!({"kind": INPUT})).await;
        open(&mut app);
        app.script_questions.current.as_mut().unwrap().deadline = Instant::now();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.script_questions.current.is_none());
        assert!(app.script_questions.open_stamp().is_some());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        app.render_to(&mut Vec::new()).unwrap();

        request(&mut app, &mut peer, &mut events, "ended", json!({"kind": INPUT})).await;
        open(&mut app);
        event(&mut app, &mut peer, &mut events, "client_prompt_ended", json!({"call_id":"ended"})).await;
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.script_questions.current.is_none());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_replacement_connection_cannot_receive_the_old_answer() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, mut msgs, mut peer, listener, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(&mut app, &mut peer, &mut events, "same", json!({"kind": INPUT})).await;
        open(&mut app);
        let old_enter = received_key(&app, KeyCode::Enter, KeyModifiers::NONE);

        drop(peer);
        let mut peer = Peer::accept(&listener, 27, true).await;
        let lost = events.recv().await.unwrap();
        let back = events.recv().await.unwrap();
        assert!(matches!(back, control::Event::Back { connection: 2, .. }));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.script_questions.current.is_none());
        no_request(&mut peer).await;

        app.on_control(lost);
        app.on_control(back);
        let view = peer.next().await;
        assert_eq!(view["method"], "session.view");
        peer.answer(&view, app.attachment.raw_view().clone()).await;
        app.on_msg(msgs.recv().await.unwrap());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        app.render_to(&mut Vec::new()).unwrap();
        request(&mut app, &mut peer, &mut events, "same", json!({"kind": INPUT})).await;
        open(&mut app);
        app.on_input(old_enter);
        assert!(app.script_questions.open_stamp().is_some());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        let sent = expect_reply(&mut peer, prompt::reply("same", &Answer::Cancelled)).await;
        peer.answer(&sent, json!({})).await;
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[test]
fn default_and_pasted_answers_fit_the_same_utf8_limit() {
    let oversized = format!("{}bad", "é".repeat(MAX_ANSWER_BYTES / 2));
    let payload = json!({"call_id":"test", "prompt":{"kind":INPUT, "value":oversized}});
    let mut question = Question::decode(&payload, 1, Instant::now() + TIMEOUT).unwrap();
    assert_eq!(question.text.len(), MAX_ANSWER_BYTES);
    assert!(!question.text.contains("bad"));
    question.append_text("overflow");
    assert_eq!(question.text.len(), MAX_ANSWER_BYTES);
    question.text.clear();
    question.append_text("a\u{202e}\u{1b}\n猫");
    assert_eq!(question.text, "a猫");
}

#[tokio::test]
async fn switching_sessions_cancels_the_question_before_detaching() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(&mut app, &mut peer, &mut events, "switch", json!({"kind": INPUT})).await;
        open(&mut app);

        let seq = app.attach_attempts.begin(Some("other"));
        app.on_msg(AppMsg::SessionOpened {
            connection: 1,
            seq,
            session_id: "other".into(),
            created: false,
            view: Ok(json!({"session_id":"other", "revision":1, "windows":[]})),
        });

        assert!(app.script_questions.current.is_none());
        assert!(app.script_questions.open_stamp().is_some());
        let sent = expect_reply(&mut peer, prompt::reply("switch", &Answer::Cancelled)).await;
        peer.answer(&sent, json!({})).await;
        let detach = peer.next().await;
        assert_eq!(detach["method"], "session.detach");
        assert_eq!(detach["payload"]["session_id"], "s");
        peer.answer(&detach, json!({})).await;
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.script_questions.open_stamp().is_some());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.script_questions.open_stamp().is_none());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_empty_pick_opens_names_itself_and_cancels() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(
            &mut app,
            &mut peer,
            &mut events,
            "empty",
            json!({"kind":"pick", "title":"Nothing to choose", "items":[]}),
        )
        .await;

        let frame = open(&mut app);
        assert!(frame.contains("Nothing to choose"), "{frame:?}");
        assert!(!frame.contains("Other answer"), "{frame:?}");
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char(' '), KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        no_request(&mut peer).await;

        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        let sent = expect_reply(&mut peer, prompt::reply("empty", &Answer::Cancelled)).await;
        peer.answer(&sent, json!({})).await;
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_empty_multiple_pick_says_no_items_and_answers_an_empty_list() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(
            &mut app,
            &mut peer,
            &mut events,
            "empty-multiple",
            json!({"kind":"pick", "title":"Nothing to choose", "multiple":true, "items":[]}),
        )
        .await;

        let frame = open(&mut app);
        assert!(frame.contains("Nothing to choose"), "{frame:?}");
        assert!(frame.contains("No items"), "{frame:?}");
        assert!(frame.contains("Esc Cancel · Enter Submit"), "{frame:?}");
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let sent = expect_reply(&mut peer, prompt::reply("empty-multiple", &Answer::Ids(Vec::new()))).await;
        peer.answer(&sent, json!({})).await;
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_empty_pick_with_allow_other_answers_from_the_field() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        request(
            &mut app,
            &mut peer,
            &mut events,
            "typed",
            json!({"kind":"pick", "title":"Nothing to choose", "items":[], "allow_other":true}),
        )
        .await;

        let frame = open(&mut app);
        assert!(frame.contains("Other answer"), "{frame:?}");
        for ch in "Mango".chars() {
            key(&mut app, KeyCode::Char(ch), KeyModifiers::NONE);
        }
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let sent = expect_reply(&mut peer, prompt::reply("typed", &Answer::Text("Mango".into()))).await;
        peer.answer(&sent, json!({})).await;
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_two_thousand_item_pick_scrolls_to_the_last_row() {
    tokio::time::timeout(TIMEOUT, async {
        let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
        approve(&mut app);
        let items: Vec<Value> =
            (1..=MAX_CHOICES).map(|i| json!({"id": format!("item-{i}"), "title": format!("Item {i:04}")})).collect();
        request(
            &mut app,
            &mut peer,
            &mut events,
            "long",
            json!({"kind":"pick", "title":"Two thousand", "items":items}),
        )
        .await;

        let frame = open(&mut app);
        assert!(frame.contains("Two thousand"), "{frame:?}");
        for _ in 1..MAX_CHOICES {
            key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        }
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.script_questions.current.is_some(), "the last row has not been painted yet");
        let mut ticked = Vec::new();
        app.render_to(&mut ticked).unwrap();
        assert!(String::from_utf8(ticked).unwrap().contains("Item 2000"));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let answer = Answer::Ids(vec![format!("item-{MAX_CHOICES}")]);
        let sent = expect_reply(&mut peer, prompt::reply("long", &answer)).await;
        peer.answer(&sent, json!({})).await;
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[test]
fn the_sixteen_icon_names_draw_distinct_single_cell_glyphs() {
    let mut seen = std::collections::HashSet::new();
    for name in ICONS {
        let glyph = icon(Some(name)).unwrap_or_else(|| panic!("{name} has no icon"));
        assert_eq!(glyph.to_string().width(), 1, "{name} is {glyph:?}");
        assert_eq!(glyph.width_cjk(), Some(1), "{name} has an ambiguous width: {glyph:?}");
        assert!(seen.insert(glyph), "{name} repeats {glyph:?}");
    }
    assert_eq!(icon(Some("sparkle")), None);
    assert_eq!(icon(None), None);
    assert_eq!(icon_column(Some("sparkle")), EMPTY_ICON);
}

#[test]
fn icons_share_one_column_and_a_missing_one_leaves_the_title_in_line() {
    let question = question(json!({"kind":"pick", "items":[
        {"id":"a", "title":"Alpha", "icon":"folder"},
        {"id":"b", "title":"Beta", "icon":"sparkle"},
        {"id":"c", "title":"Gamma"},
        {"id":"d", "title":"Delta", "icon":"code"},
    ]}));
    let lines = grid(&question, (60, 20));
    let row = |text: &str| lines.iter().find(|line| line.contains(text)).unwrap();
    let column = |line: &str, text: &str| line[..line.find(text).unwrap()].chars().count();
    let title_column = column(row("Alpha"), "Alpha");
    let icon = |line: &str| line.chars().skip(title_column - 4).take(2).collect::<String>();
    for (title, drawn) in [("Beta", EMPTY_ICON), ("Gamma", EMPTY_ICON), ("Delta", "{ ")] {
        assert_eq!(column(row(title), title), title_column, "{title} moved: {:?}", row(title));
        assert_eq!(icon(row(title)), drawn, "{title} icon column");
    }
    assert_eq!(icon(row("Alpha")), "▸ ");
}

#[test]
fn unsupported_icons_leave_one_static_marker_on_the_same_question() {
    let mut held = question(json!({"kind":"pick", "items":[
        {"id":"synthetic-first", "title":"First", "icon":"folder"},
        {"id":"hidden-id", "title":"Second", "icon":"unsupported-icon"},
    ]}));
    let marker = "Question · Icons omitted";
    let notice = "Item \u{201c}hidden-id\u{201d} names an unknown icon \u{201c}unsupported-icon\u{201d}";
    let before = grid(&held, (100, 20)).join("\n");
    assert_eq!(before.matches(marker).count(), 1);
    assert_eq!(before.matches(notice).count(), 1, "{before}");
    assert!(held.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), None, true).is_none());
    assert_eq!(held.selected, 1);
    let after = grid(&held, (100, 20)).join("\n");
    assert_eq!(after.matches(marker).count(), 1);
    assert_eq!(after.matches(notice).count(), 1, "{after}");
    assert_eq!(grid(&held, (100, 20)).join("\n"), after);
    // The warning wraps inside the smallest question the client draws.
    let small = grid(&held, (28, 11));
    let frame = small.join("\n");
    assert!(frame.contains("Icons omitted"), "{frame}");
    let footer = small.iter().position(|line| line.contains("Esc Cancel")).expect("missing footer");
    assert!(small[footer].starts_with('│') && small[footer].ends_with('│'), "footer outside box:\n{frame}");
    assert_eq!(small.get(footer + 1), Some(&format!("╰{}╯", "─".repeat(26))), "missing bottom border:\n{frame}");

    for item in [json!({"id":"known", "title":"Known", "icon":"folder"}), json!({"id":"absent", "title":"No icon"})] {
        let normal = question(json!({"kind":"pick", "items":[item]}));
        let rendered = grid(&normal, (28, 11)).join("\n");
        assert!(rendered.contains("Script question"));
        assert!(!rendered.contains(marker));
    }
}

fn footer(question: &Question) -> String {
    let lines = grid(question, (60, 20));
    let line = lines.iter().find(|line| line.contains("Esc Cancel")).unwrap();
    line.trim_matches(['│', ' ']).to_owned()
}

#[test]
fn the_confirm_label_counts_the_ticked_rows() {
    let mut question = question(json!({"kind":"pick", "title":"Stage files", "multiple":true, "confirm":"Stage",
        "items":[{"id":"a"}, {"id":"b"}, {"id":"c"}]}));
    assert_eq!(footer(&question), "Esc Cancel · Enter Stage");

    for (ticked, expected) in
        [(1, "Esc Cancel · Enter Stage 1"), (2, "Esc Cancel · Enter Stage 2"), (3, "Esc Cancel · Enter Stage 3")]
    {
        for (i, choice) in question.prompt.choices.iter_mut().enumerate() {
            choice.selected = i < ticked;
        }
        assert_eq!(footer(&question), expected);
    }

    question.prompt.confirm = None;
    assert_eq!(footer(&question), "Esc Cancel · Enter Submit 3");
    question.prompt.multiple = false;
    assert_eq!(footer(&question), "Esc Cancel · Enter Submit");
}

#[test]
fn a_long_confirm_label_keeps_the_ticked_count() {
    let mut question = question(json!({"kind":"pick", "title":"Stage files", "multiple":true,
        "confirm":"Stage everything that changed and close the push",
        "items":[{"id":"a"}, {"id":"b"}, {"id":"c"}]}));
    for choice in &mut question.prompt.choices {
        choice.selected = true;
    }
    assert_eq!(footer(&question), "Esc Cancel · Enter Stage everything that changed and … 3");
}

#[test]
fn a_row_fits_the_narrowest_overlay_with_an_icon_and_a_subtitle() {
    let question = question(json!({"kind":"pick", "title":"Open project", "items":[
        {"id":"/work/rex", "title":"rex", "subtitle":"~/work/rex/source", "icon":"folder", "detail":"clean"},
    ]}));
    assert!(fits((28, 11)));
    let lines = grid(&question, (28, 11));
    let row = lines.iter().find(|line| line.contains("rex")).unwrap();
    assert_eq!(row.chars().count(), 28, "{row:?}");
    assert!(row.trim_matches(['│', ' ']).ends_with("~/work/rex/sou"), "{row:?}");
}

#[test]
fn a_pick_the_server_sends_without_items_is_an_empty_list() {
    let question = question(json!({"kind":"pick", "title":"Nothing to choose", "allow_other":true}));
    assert!(question.prompt.choices.is_empty());
    assert!(question.prompt.allow_other);

    let no_id = json!({"call_id":"q", "prompt":{"kind":"pick", "items":[{"title":"missing ID"}]}});
    assert!(
        Question::decode(&no_id, 1, Instant::now() + TIMEOUT).is_none(),
        "a choice without an id is still declined"
    );
    let not_a_list = json!({"call_id":"q", "prompt":{"kind":"pick", "items":{}}});
    assert!(Question::decode(&not_a_list, 1, Instant::now() + TIMEOUT).is_none());
}

#[test]
fn unsupported_icons_name_the_item_and_the_name_once_per_question() {
    let mut held = question(json!({"kind":"pick", "items":[
        {"id":"synthetic-known", "title":"Known", "icon":"folder"},
        {"id":"first", "title":"First", "icon":"unsupported-icon"},
    ]}));
    let notice = "Item \u{201c}first\u{201d} names an unknown icon \u{201c}unsupported-icon\u{201d}";
    let before = grid(&held, (100, 20)).join("\n");
    assert!(before.contains(notice), "the warning does not name the item: {before}");
    assert_eq!(before.matches("unsupported-icon").count(), 1, "{before}");

    assert!(held.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), None, true).is_none());
    let after = grid(&held, (100, 20)).join("\n");
    assert_eq!(after.matches("unsupported-icon").count(), 1, "moving the selection repeated it: {after}");
    assert_eq!(grid(&held, (100, 20)).join("\n"), after, "a redraw repeated or changed it");
}

#[test]
fn a_second_unsupported_icon_is_counted_in_the_same_warning() {
    let held = question(json!({"kind":"pick", "items":[
        {"id":"first", "title":"First", "icon":"unsupported-icon"},
        {"id":"second", "title":"Second", "icon":"other-unsupported"},
    ]}));
    assert_eq!(
        held.icon_notice.as_deref(),
        Some(
            "Item \u{201c}first\u{201d} names an unknown icon \u{201c}unsupported-icon\u{201d}, and one more item does"
        ),
    );
    let rendered = grid(&held, (100, 20)).join("\n");
    assert!(rendered.contains("Item \u{201c}first\u{201d}"), "{rendered}");
    assert!(rendered.contains("one more"), "the count did not reach the screen: {rendered}");
}
