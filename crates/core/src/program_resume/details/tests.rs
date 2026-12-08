use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::{net::TcpListener, sync::oneshot, time::timeout};
use tokio_tungstenite::{accept_hdr_async, tungstenite::Message};

use super::*;
use crate::{
    control::{
        Control,
        tests::{select_protocol, welcome},
    },
    program_resume::{METHOD, Refusal, Source, is_details_method, is_details_request},
};

const SESSION: &str = "session:00000000-0000-7000-8000-000000000001";
const BLOCK: &str = "block:00000000-0000-7000-8000-000000000001";
const PRIVATE: &str = "fixture-sensitive-argument";

fn decode(wire: &Value) -> Option<Details> {
    Details::decode(wire, 24)
}

fn captured() -> Value {
    serde_json::from_str(include_str!("../../../tests/fixtures/program_resume/preview.25-records-reply.json")).unwrap()
}

#[test]
fn every_lookup_name_is_private_to_the_inspector() {
    for name in ["program_resume_records", METHOD] {
        for spelling in [name.to_owned(), format!(" \t{}\n", name.to_ascii_uppercase())] {
            assert!(is_details_method(&spelling));
            assert!(is_details_request(&spelling, &Value::Null));
            assert!(is_details_request(" BLOCK.METHOD ", &json!({"method": spelling})));
            assert!(is_details_request(" CLIENT.ACTION ", &json!({"action": spelling})));
        }
    }
    let escaped = serde_json::from_str(r#"{"action": "program_resume_\u0072ecords"}"#).unwrap();
    assert!(is_details_request("client.action", &escaped));
    for (method, payload) in [
        ("other.program_resume_records", Value::Null),
        ("program_resume_records_extra", Value::Null),
        ("block.method", json!({"method": "program_status", "action": METHOD})),
        ("client.action", json!({"action": "fixture.program_resume_records", "method": METHOD})),
        ("client.action", json!({"action": [METHOD]})),
        ("block.method", json!({"args": {"method": METHOD}})),
        ("server.status", json!({"method": METHOD, "action": METHOD})),
    ] {
        assert!(!is_details_request(method, &payload));
    }
}

#[test]
fn environment_and_unknown_fields_do_not_enter_decoded_details() {
    let wire = crate::program_resume::stable_r31_fixture();
    let mut reply = wire["direct_reply"].clone();
    let env = reply["records"][0].as_object_mut().unwrap().remove("env").unwrap();
    let r30 = Details::decode(&reply, 30).unwrap();
    let r31 = Details::decode(&wire["direct_reply"], 31).unwrap();
    let wrapped = Details::decode(&wire["action_reply"]["result"], 30).unwrap();
    assert_eq!(r30.records, r31.records);
    assert_eq!(r30.records, wrapped.records);
    assert_eq!(r31.arguments[0].lines, ["-I", "fixture.py", "--restored"]);

    reply["records"][0]["future"] = json!({"future-field-canary": "x".repeat(900_000)});
    reply["records"][0]["reported_command"] = json!(["resume-demo", "normal\nargument"]);
    for env in [env, Value::Null, json!([]), json!({"malformed-env-canary": [null, 3]})] {
        reply["records"][0]["env"] = env;
        let decoded = Details::decode(&reply, 31).unwrap();
        assert_eq!(decoded.records, r30.records);
        assert_eq!(decoded.arguments[0].lines, r31.arguments[0].lines);
        assert_eq!(decoded.arguments[1].lines, ["normal\\nargument"]);
        let output = format!("{decoded:?} {:?} {:?}", decoded.arguments[0].lines, decoded.arguments[1].lines);
        for canary in [
            "LAB_ALPHA",
            "lab=only",
            "LAB_FAKE_TOKEN",
            "sk-test-SYNTHETIC-0000",
            "malformed-env-canary",
            "future-field-canary",
        ] {
            assert!(!output.contains(canary));
        }
    }
}

#[test]
fn real_reply_yields_only_arguments_and_debug_stays_redacted() {
    let mut wire = captured();
    let record = &mut wire["payload"]["records"][0];
    record["command"] = json!(["/fictional/executable", PRIVATE, ""]);
    record["reported_command"] = json!(["/fictional/reporter", "fixture-original\nargument"]);
    record["future"] = json!({"ignored": true});
    let details = decode(&wire["payload"]).unwrap();
    assert_eq!(details.arguments[0].record, 0);
    assert_eq!(details.arguments[0].kind, CommandKind::Assembled);
    assert_eq!(details.arguments[0].lines, [PRIVATE, ""]);
    assert_eq!(details.arguments[1].record, 0);
    assert_eq!(details.arguments[1].kind, CommandKind::Reported, "optional fields are read by presence even at r24");
    assert_eq!(details.arguments[1].lines, ["fixture-original\\nargument"]);
    assert_eq!(details.arguments[2].record, 1);
    assert_eq!(details.arguments[2].lines, ["fixture-argument-one"]);
    let debug = format!("{details:#?} {:?}", details.arguments[0]);
    for secret in [PRIVATE, "/fictional", "fixture-name", "fixture-argument-one", "fixture-original"] {
        assert!(!debug.contains(secret));
    }
    for records in [json!([]), json!([{"command": ["fixture"]}])] {
        assert!(decode(&json!({"records": records})).unwrap().arguments.is_empty());
    }
}

#[test]
fn the_reply_keeps_its_command_free_rows_in_order() {
    let details = decode(&captured()["payload"]).unwrap();
    assert_eq!(
        details.records,
        [
            Record {
                program: Some("fixture-second".into()),
                source: Source::NotSupplied,
                refusal: Some(Refusal::Wrapped),
                reported_at: Some("2000-01-01T00:00:00Z".into()),
                ..Record::default()
            },
            Record {
                program: Some("fixture-first".into()),
                source: Source::NotSupplied,
                chosen: true,
                refusal: Some(Refusal::NoRule),
                reported_at: Some("2000-01-01T00:00:00Z".into()),
                ..Record::default()
            },
        ]
    );
    let commands = details.arguments.iter().map(|a| a.record).collect::<Vec<_>>();
    assert_eq!(commands, [0, 1]);
}

#[test]
fn oversized_or_malformed_replies_fail_as_a_whole() {
    for malformed in [
        json!({}),
        json!({"records": null}),
        json!({"records": [null]}),
        json!({"records": [{}]}),
        json!({"records": vec![json!({}); MAX_RECORDS + 1]}),
        json!({"records": [{"program": 3}]}),
        json!({"records": [{"command": ["fixture"], "reported_command": null}]}),
    ] {
        assert!(decode(&malformed).is_none());
    }
    for command in [
        json!("not an array"),
        json!([]),
        json!(["fixture", 3]),
        json!(["", "fixture"]),
        json!(vec!["fixture"; MAX_COMMAND_ITEMS + 1]),
        json!(["x".repeat(MAX_ITEM_BYTES + 1)]),
        json!(vec!["x".repeat(MAX_ITEM_BYTES); MAX_COMMAND_BYTES / MAX_ITEM_BYTES + 1]),
    ] {
        assert!(decode(&json!({"records": [{"command": ["fixture", PRIVATE]}, {"command": command}]})).is_none());
    }
}

#[test]
fn both_commands_share_the_items_and_bytes_budget_including_executables() {
    let item = "x".repeat(MAX_ITEM_BYTES);
    let boundary = json!({"records": [{"command": [item, item], "reported_command": [item, item]}]});
    assert_eq!(decode(&boundary).unwrap().arguments.len(), 2);
    let mut over = boundary;
    over["records"][0]["reported_command"].as_array_mut().unwrap().push(json!("x"));
    assert!(decode(&over).is_none());

    let half = vec!["fixture"; MAX_COMMAND_ITEMS / 2];
    let mut boundary = json!({"records": [{"command": half}, {"command": ["fixture"],
        "reported_command": vec!["fixture"; half.len() - 1]}]});
    assert_eq!(decode(&boundary).unwrap().arguments.len(), 2);
    boundary["records"][1]["reported_command"].as_array_mut().unwrap().push(json!(""));
    assert!(decode(&boundary).is_none());
}

#[test]
fn escapes_each_argument_without_new_lines_or_bidi_controls_even_at_the_limit() {
    let input = "one\ntwo\x1b[31m\u{202e}\\n\u{2067}\u{0085}\u{2028}";
    let long = "z".repeat(MAX_ITEM_BYTES - input.len());
    let wire = json!({"records": [{"command": ["fixture", format!("{input}{long}")]}]});
    let details = decode(&wire).unwrap();
    assert_eq!(
        details.arguments[0].lines,
        [format!("one\\ntwo\\x1b[31m\\u{{202e}}\\\\n\\u{{2067}}\\u{{0085}}\\u{{2028}}{long}")]
    );
}

/// An argument is inert text: every code point that could hide, reorder or
/// stand in for other text is spelled out, whatever its category.
#[test]
fn escapes_format_separators_private_use_unassigned_and_variation_selectors() {
    let cases = [
        // Cf: zero-width spaces and joiners, the bidi controls, the word and
        // invisible operators, the soft hyphen, the Mongolian vowel separator,
        // the interlinear annotations and the tag characters.
        ("\u{200b}", "\\u{200b}"),
        ("\u{200c}", "\\u{200c}"),
        ("\u{200d}", "\\u{200d}"),
        ("\u{061c}", "\\u{061c}"),
        ("\u{2060}", "\\u{2060}"),
        ("\u{2061}", "\\u{2061}"),
        ("\u{2064}", "\\u{2064}"),
        ("\u{feff}", "\\u{feff}"),
        ("\u{00ad}", "\\u{00ad}"),
        ("\u{180e}", "\\u{180e}"),
        ("\u{fff9}", "\\u{fff9}"),
        ("\u{fffb}", "\\u{fffb}"),
        ("\u{e0000}", "\\u{e0000}"),
        ("\u{e0001}", "\\u{e0001}"),
        ("\u{e0041}", "\\u{e0041}"),
        ("\u{e007f}", "\\u{e007f}"),
        // Zl and Zp.
        ("\u{2028}", "\\u{2028}"),
        ("\u{2029}", "\\u{2029}"),
        // Co: a private-use code point may draw any glyph, in either plane.
        ("\u{e000}", "\\u{e000}"),
        ("\u{f8ff}", "\\u{f8ff}"),
        ("\u{f0000}", "\\u{f0000}"),
        ("\u{10fffd}", "\\u{10fffd}"),
        // Cn: unassigned code points.
        ("\u{0378}", "\\u{0378}"),
        ("\u{2065}", "\\u{2065}"),
        // Variation selectors and the separators other than the plain space.
        ("\u{fe00}", "\\u{fe00}"),
        ("\u{fe0f}", "\\u{fe0f}"),
        ("\u{e0100}", "\\u{e0100}"),
        ("\u{180b}", "\\u{180b}"),
        ("\u{00a0}", "\\u{00a0}"),
        // A combining mark would otherwise stack onto the character before it.
        ("\u{0301}", "\\u{0301}"),
    ];
    for (input, escaped) in cases {
        let wire = json!({"records": [{"command": ["fixture", format!("a{input}b")]}]});
        assert_eq!(decode(&wire).unwrap().arguments[0].lines, [format!("a{escaped}b")], "{input:?}");
        let lone = json!({"records": [{"command": ["fixture", input]}]});
        assert_eq!(decode(&lone).unwrap().arguments[0].lines, [escaped], "{input:?}");
    }
}

/// Escaping keeps text that does draw glyphs as it is, in any script.
#[test]
fn visible_text_is_shown_unescaped() {
    let text = "caf\u{e9} \u{4e2d}\u{6587} \u{1f642} a-b_c.d+e \"quoted\" 'single' 100%";
    let wire = json!({"records": [{"command": ["fixture", text]}]});
    assert_eq!(decode(&wire).unwrap().arguments[0].lines, [text]);
}

#[tokio::test]
async fn only_deliberate_open_sends_and_only_on_r24() {
    for revision in [crate::control::API_MIN_REVISION, 23, 24] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (send_report, report) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
            ws.next().await.unwrap().unwrap(); // HELLO
            ws.send(Message::text(welcome(revision, 0, revision, "fixture", false).to_string())).await.unwrap();
            report.await.unwrap();
            let frame = serde_json::from_str::<Vec<Value>>(include_str!(
                "../../../tests/fixtures/program_resume/preview.25.json"
            ))
            .unwrap()
            .remove(0);
            ws.send(Message::text(frame.to_string())).await.unwrap();
            ws.send(Message::text(json!({"type":"event", "seq":999, "payload":{"type":"barrier"}}).to_string()))
                .await
                .unwrap();
            let mut messages = 0;
            loop {
                let msg = ws.next().await.unwrap().unwrap();
                if msg.is_close() {
                    break;
                }
                messages += 1;
                assert_eq!(revision, 24);
                let request: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                assert_eq!(request["method"], METHOD);
                assert_eq!(request["payload"], json!({"session_id":SESSION,"block_id":BLOCK,"args":{}}));
                let mut reply = captured();
                reply["id"] = request["id"].clone();
                ws.send(Message::text(reply.to_string())).await.unwrap();
            }
            assert_eq!(messages, usize::from(revision == 24));
        });
        timeout(Duration::from_secs(2), async {
            let (ctl, mut events) = Control::connect_as(&endpoint, "fixture").await.unwrap();
            send_report.send(()).unwrap();
            assert!(matches!(events.recv().await, Some(crate::control::Event::Server { event, .. }) if event["type"] == "barrier"));
            match ctl.request_program_resume(ctl.connection(), SESSION, BLOCK) {
                Some(reply) => assert_eq!(reply.await.unwrap().arguments.len(), 2),
                None => assert_ne!(revision, 24),
            }
            ctl.close();
            peer.await.unwrap();
        }).await.unwrap();
    }
}

#[tokio::test]
async fn server_error_is_opaque_and_does_not_retry_the_inspection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
        ws.next().await.unwrap().unwrap(); // HELLO
        ws.send(Message::text(welcome(24, 0, 24, "fixture", false).to_string())).await.unwrap();
        let request: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(request["method"], METHOD);
        let error = json!({
            "type": "response", "id": request["id"],
            "error": {"code": "not_found", "message": PRIVATE}
        });
        ws.send(Message::text(error.to_string())).await.unwrap();
        assert!(ws.next().await.unwrap().unwrap().is_close());
    });
    timeout(Duration::from_secs(2), async {
        let (ctl, _events) = Control::connect_as(&endpoint, "fixture").await.unwrap();
        assert!(ctl.request_program_resume(ctl.connection(), SESSION, BLOCK).unwrap().await.is_none());
        ctl.close();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn only_a_missing_method_disables_later_details_lookups() {
    for (code, missing) in [("not_supported", false), ("method_not_found", true), ("unknown_method", true)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
            ws.next().await.unwrap().unwrap(); // HELLO
            ws.send(Message::text(welcome(24, 0, 24, "fixture", false).to_string())).await.unwrap();
            let read = |msg: Message| serde_json::from_str::<Value>(msg.to_text().unwrap()).unwrap();
            let first = read(ws.next().await.unwrap().unwrap());
            assert_eq!(first["method"], METHOD);
            assert_eq!(first["payload"]["block_id"], BLOCK);
            let refusal = json!({"type":"response", "id":first["id"], "error":{"code":code}});
            ws.send(Message::text(refusal.to_string())).await.unwrap();
            if !missing {
                let next = read(ws.next().await.unwrap().unwrap());
                assert_eq!(next["method"], METHOD);
                assert_eq!(next["payload"]["block_id"], "other");
                let response = json!({"type":"response", "id":next["id"], "payload":{"records":[]}});
                ws.send(Message::text(response.to_string())).await.unwrap();
            }
            assert!(ws.next().await.unwrap().unwrap().is_close());
        };
        let client = async {
            let (ctl, _events) = Control::connect_as(&endpoint, "fixture").await.unwrap();
            let connection = ctl.connection();
            assert!(ctl.request_program_resume(connection, SESSION, BLOCK).unwrap().await.is_none());
            assert_eq!(ctl.program_resume_details_refused(connection), missing, "{code}");
            let later = ctl.request_program_resume(connection, SESSION, "other");
            if missing {
                assert!(later.is_none());
            } else {
                assert!(later.unwrap().await.unwrap().records.is_empty());
            }
            ctl.close();
        };
        timeout(Duration::from_secs(2), async { tokio::join!(peer, client) }).await.unwrap();
    }
}

#[tokio::test]
async fn deadline_drops_late_replies_without_retry() {
    for poll_first in [true, false] {
        deadline_drops_reply(poll_first).await;
    }
}

async fn deadline_drops_reply(poll_first: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (send_late, late) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
        ws.next().await.unwrap().unwrap();
        ws.send(Message::text(welcome(24, 0, 24, "fixture", false).to_string())).await.unwrap();
        let request: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(request["method"], METHOD);
        late.await.unwrap();
        let mut reply = captured();
        reply["id"] = request["id"].clone();
        ws.send(Message::text(reply.to_string())).await.unwrap();
        ws.send(Message::text(json!({"type":"event", "seq":999, "payload":{"type":"barrier"}}).to_string()))
            .await
            .unwrap();
        assert!(ws.next().await.unwrap().unwrap().is_close());
    });
    timeout(Duration::from_secs(2), async {
        let (mut ctl, mut events) = Control::connect_as(&endpoint, "fixture").await.unwrap();
        ctl.answer_within = Duration::from_millis(50);
        let mut reply = Some(ctl.request_program_resume(ctl.connection(), SESSION, BLOCK).unwrap());
        if poll_first {
            assert!(reply.take().unwrap().await.is_none());
        } else {
            // The caller may not have been scheduled yet when a late reply arrives.
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
        send_late.send(()).unwrap();
        assert!(matches!(events.recv().await, Some(crate::control::Event::Server { event, .. }) if event["type"] == "barrier"));
        if let Some(reply) = reply {
            assert!(reply.await.is_none());
        }
        ctl.close();
        peer.await.unwrap();
    }).await.unwrap();
}
