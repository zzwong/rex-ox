use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{accept_hdr_async, tungstenite::Message};

use super::*;
use crate::control::{
    Control, Event,
    tests::{select_protocol, welcome},
};

const SESSION: &str = "session:00000000-0000-7000-8000-000000000001";
const BACKGROUND: &str = "session:00000000-0000-7000-8000-000000000002";
const BLOCK: &str = "block:00000000-0000-7000-8000-000000000001";

fn captured() -> Vec<Value> {
    serde_json::from_str(include_str!("../../tests/fixtures/program_resume/preview.25.json")).unwrap()
}

fn event_payload(frame: &mut Value) -> &mut Value {
    &mut frame["payload"]["payload"]["event"]["payload"]["payload"]
}

fn observe(model: &Model, generation: u64, frame: &Value) -> bool {
    model.observe(generation, frame["seq"].as_u64(), &frame["payload"])
}

fn closed(seq: u64) -> Value {
    json!({"type":"event", "seq":seq, "payload": {
        "type":"session_event", "payload": {"session_id":SESSION,
            "event":{"type":"block_closed", "payload":{"block_id":BLOCK}}}
    }})
}

fn names(model: &Model, session: &str) -> Vec<Option<String>> {
    let State::Present { records, .. } = model.state(session, BLOCK) else { panic!("expected records") };
    records.into_iter().map(|r| r.program).collect()
}

#[test]
fn a_dropped_resume_event_revokes_the_snapshot_and_pending_inspection() {
    let model = Model::default();
    model.connect(1, 24);
    let frames = captured();
    assert!(observe(&model, 1, &frames[1]));
    let inspection = model.inspect(SESSION, BLOCK);
    assert!(inspection.is_current());
    let dropped = json!({"type":"event", "seq":9, "payload":{"type":"event_dropped", "payload":{
        "event_type":"block_event", "session_id":SESSION, "block_id":BLOCK,
        "creator_name":"com.superlogical.terminal", "block_event_name":"program_resume_changed", "size":70000
    }}});
    assert!(!observe(&model, 1, &dropped));
    assert!(!inspection.is_current());
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
}

#[test]
fn replacement_is_atomic_and_unfamiliar_reasons_do_not_retain_text() {
    let model = Model::default();
    model.connect(1, 24);
    let frames = captured();
    assert!(observe(&model, 1, &frames[1]));
    assert_eq!(names(&model, SESSION), vec![Some("fixture-second".into()), Some("fixture-first".into())]);

    let mut future = frames[3].clone();
    let payload = event_payload(&mut future);
    payload["reason"] = json!("future-reason-fixture");
    payload["future"] = json!({"shape": [1, 2]});
    let record = payload["records"][0].as_object_mut().unwrap();
    record.remove("untrusted_reason");
    record.insert("trusted".into(), json!(true));
    record.insert("rule".into(), json!("fixture-rule"));
    payload["records"][0]["unrecognized"] = json!("ignored");
    assert!(observe(&model, 1, &future));
    let held = State::Present {
        seq: 7,
        reason: Reason::Other,
        records: vec![Record {
            program: Some("fixture-updated".into()),
            chosen: true,
            trusted: true,
            reported_at: Some("2000-01-01T00:00:00Z".into()),
            ..Record::default()
        }],
    };
    assert_eq!(model.state(SESSION, BLOCK), held);
    assert!(!format!("{held:?}").contains("future-reason-fixture"));

    for (i, records) in [
        json!(null),
        json!({}),
        json!([{}, {"chosen":"true"}]),
        json!([{}, null]),
        json!([{"program":42}]),
        json!(vec![json!({}); MAX_RECORDS + 1]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut good = future.clone();
        good["seq"] = json!(20 + i * 2);
        assert!(observe(&model, 1, &good));
        assert!(matches!(model.state(SESSION, BLOCK), State::Present { records, .. } if records[0].trusted));
        let mut bad = frames[4].clone();
        bad["seq"] = json!(21 + i * 2);
        event_payload(&mut bad)["records"] = records;
        assert!(observe(&model, 1, &bad));
        assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
        assert!(observe(&model, 1, &good));
        assert_eq!(model.state(SESSION, BLOCK), State::Unknown, "an older snapshot cannot restore stale trust");
    }
    let mut bad = frames[4].clone();
    bad["seq"] = json!(98);
    event_payload(&mut bad).as_object_mut().unwrap().remove("records");
    assert!(observe(&model, 1, &bad));
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
    let mut clear = frames[4].clone();
    clear["seq"] = json!(99);
    assert!(observe(&model, 1, &clear));
    assert_eq!(model.state(SESSION, BLOCK), State::Empty { seq: 99, reason: Reason::Clear });
}

#[test]
fn a_terminal_event_invalidates_its_block_whether_or_not_its_snapshot_decodes() {
    let model = Model::default();
    model.connect(1, 24);
    let mut updates = model.updates();
    let stamp = || model.observation(SESSION, BLOCK).1;
    assert_eq!(stamp(), None);
    let frames = captured();
    assert!(observe(&model, 1, &frames[0]));
    updates.borrow_and_update();
    let reported = stamp();
    let inspection = model.inspect(SESSION, BLOCK);
    assert_eq!(inspection.update, reported);
    assert!(reported.is_some());

    let mut elsewhere = frames[1].clone();
    elsewhere["payload"]["payload"]["session_id"] = json!(BACKGROUND);
    assert!(observe(&model, 1, &elsewhere));
    assert_eq!(stamp(), reported);
    assert!(inspection.is_current(), "another block's report leaves this one alone");
    assert!(updates.has_changed().unwrap());
    updates.borrow_and_update();

    // A malformed replacement revokes both the cached snapshot and the
    // reply in flight.
    let mut malformed = frames[2].clone();
    event_payload(&mut malformed)["records"] = json!(false);
    assert!(observe(&model, 1, &malformed));
    assert_eq!(stamp(), None);
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
    assert!(!inspection.is_current());
    assert!(updates.has_changed().unwrap());
    updates.borrow_and_update();

    // An event whose block ID isn't one of this server's UUIDs names no block
    // to invalidate.
    let mut nameless = frames[3].clone();
    event_payload(&mut nameless)["records"] = json!(false);
    nameless["payload"]["payload"]["event"]["payload"]["block_id"] = json!("block:/fixture/unsafe-id");
    let inspection = model.inspect(SESSION, BLOCK);
    assert!(observe(&model, 1, &nameless));
    assert!(inspection.is_current());
    assert!(!updates.has_changed().unwrap());

    assert!(observe(&model, 1, &frames[3]));
    assert!(!inspection.is_current());
    let inspection = model.inspect(SESSION, BLOCK);
    let replaced = stamp();
    assert_ne!(replaced, reported);
    assert!(observe(&model, 1, &frames[4]));
    assert!(!inspection.is_current());
    assert_ne!(stamp(), replaced);
    assert!(matches!(model.state(SESSION, BLOCK), State::Empty { .. }));
    assert!(updates.has_changed().unwrap());
}

#[test]
fn detection_and_report_pairs_share_verdicts_but_do_not_share_provenance() {
    for (revision, fixture) in [
        (24, include_str!("../../tests/fixtures/program_resume/snapshot.2742-r24.json")),
        (25, include_str!("../../tests/fixtures/program_resume/snapshot.2742-r25.json")),
        (27, include_str!("../../tests/fixtures/program_resume/snapshot.2742-r27.json")),
    ] {
        let cases: Vec<Value> = serde_json::from_str(fixture).unwrap();
        for (i, case) in cases.iter().enumerate() {
            let event = Snapshot::decode(&case["event"], revision).unwrap();
            let reply = Details::decode(&case["reply"], revision).unwrap();
            let (event_row, reply_row) = (&event.records[0], &reply.records[0]);
            let detected = i == 0;
            let trusted = if detected { revision != 25 } else { revision != 27 };
            let reported = if revision >= 27 { Source::Reported } else { Source::NotSupplied };
            assert_eq!(event_row.source, if detected { Source::Detected } else { reported });
            assert_eq!(
                reply_row.source,
                if detected && revision >= 27 {
                    Source::Detected
                } else if detected {
                    Source::NotSupplied
                } else {
                    reported
                }
            );
            assert_eq!(event_row.trusted, trusted);
            assert_eq!(reply_row, &Record { source: reply_row.source, ..event_row.clone() });
            assert_eq!(event_row.chosen, !detected || trusted);
            assert_eq!(reply.arguments.len(), if revision == 25 { if detected { 0 } else { 2 } } else { 1 });
            assert_eq!(event.reason == Reason::Detected, detected);
        }
    }
}

#[test]
fn refused_records_never_take_trust_from_a_rule_or_affirmation() {
    for (wire, reason) in [
        (json!("extra_argument"), Refusal::ExtraArgument),
        (json!("word_excepted"), Refusal::WordExcepted),
        (json!("flags_differ"), Refusal::FlagsDiffer),
        (json!("flag_not_listed"), Refusal::FlagNotListed),
        (json!("no_rule"), Refusal::NoRule),
        (json!("wrapped"), Refusal::Wrapped),
        (json!("program_differs"), Refusal::ProgramDiffers),
        (json!("flag_value"), Refusal::FlagValue),
        (json!("dir_not_allowed"), Refusal::DirNotAllowed),
        (json!("launch_unreadable"), Refusal::LaunchUnreadable),
        (json!("config_incomplete"), Refusal::ConfigIncomplete),
        (json!("fixture-private-reason"), Refusal::Other),
        (json!("fixture-private-reason".repeat(1024)), Refusal::Other),
        (json!(null), Refusal::Other),
        (json!(true), Refusal::Other),
    ] {
        let record = json!({"chosen": true, "rule": "fixture-private-rule", "trusted": true,
            "source": "fixture-private-source", "untrusted_reason": wire, "command": ["fixture"]});
        let reply = Details::decode(&json!({"records": [record]}), 24).unwrap();
        let event = Snapshot::decode(&json!({"reason": "detected", "records": [record]}), 24).unwrap();
        assert_eq!(reply.records, event.records);
        assert_eq!(
            event.records,
            [Record { chosen: true, source: Source::Other, refusal: Some(reason), ..Record::default() }]
        );
        assert!(!format!("{event:?} {reply:?}").contains("fixture-private"));
    }
}

#[test]
fn trust_requires_both_a_boolean_affirmation_and_a_rule_name() {
    let record = |wire| Record::decode(&wire, RecordContext::Event(25)).unwrap();
    for wire in [
        json!({"trusted": true}),
        json!({"trusted": true, "rule": false}),
        json!({"trusted": true, "rule": " \t"}),
        json!({"trusted": true, "rule": "bad\nrule"}),
        json!({"trusted": true, "rule": "x".repeat(MAX_NAME_BYTES + 1)}),
        json!({"rule": "fixture-rule"}),
        json!({"rule": "fixture-rule", "trusted": false}),
        json!({"rule": "fixture-rule", "trusted": "true"}),
    ] {
        assert!(!record(wire).trusted);
    }
    let valid = record(json!({"trusted": true, "rule": "fixture-rule"}));
    assert!(valid.trusted);
    assert!(!valid.chosen);
    for field in [json!(null), json!({}), json!("x".repeat(MAX_NAME_BYTES + 1))] {
        assert_eq!(record(json!({"source": field})).source, Source::Other);
    }
}

#[test]
fn record_times_are_bounded_and_validate_date_time_and_zone() {
    let time = |reported_at: Value| {
        Record::decode(&json!({"reported_at": reported_at}), RecordContext::Event(24)).unwrap().reported_at
    };
    for valid in [
        "2000-02-29T23:59:59Z",
        "2026-11-30t10:20:30.123456789+05:30",
        "2026-11-30T10:20:30-00:00",
        "2016-12-31T23:59:60Z",
        "2017-01-01T00:59:60+01:00",
        "2016-12-31T15:59:60-08:00",
    ] {
        assert_eq!(time(json!(valid)).as_deref(), Some(valid));
    }
    for invalid in [
        "2026-02-29T23:59:59Z",
        "2000-04-31T00:00:00Z",
        "2000-01-00T12:00:00Z",
        "2026-13-01T00:00:00Z",
        "2000-01-01T24:00:00Z",
        "2000-01-01T00:60:00Z",
        "2000-01-01T00:00:60Z",
        "2000-01-01T00:00:61Z",
        "2000-01-01T00:00:00",
        "2000-01-01T00:00:00.Z",
        "2000-01-01T00:00:00+24:00",
        "2000-01-01T00:00:00+05:60",
        "2000-01-01T00:00:00Z/fixture",
        "2000-01-01T00:00:00.123456789012345678901Z",
    ] {
        assert_eq!(time(json!(invalid)), None, "accepted {invalid}");
    }
    assert_eq!(time(json!(1234)), None);
}

#[test]
fn inspection_revokes_at_ingress_even_before_the_first_snapshot() {
    let model = Model::default();
    model.connect(1, 24);
    let closed_block = model.inspect(SESSION, BLOCK);
    let unrelated = model.inspect(BACKGROUND, BLOCK);
    assert!(closed_block.is_current());
    assert_eq!(closed_block.update, None);
    assert!(!observe(&model, 1, &closed(1)));
    assert_eq!(model.observation(SESSION, BLOCK), (State::Unknown, None));
    assert!(!closed_block.is_current());
    assert!(unrelated.is_current());

    let closed_session = model.inspect(SESSION, BLOCK);
    assert!(!observe(
        &model,
        1,
        &json!({"seq":2, "payload": {
            "type":"session_destroyed", "payload":{"session_id":SESSION}
        }})
    ));
    assert!(!closed_session.is_current());
    assert!(unrelated.is_current());
    model.disconnect();
    assert!(!unrelated.is_current());
}

#[test]
fn documented_reasons_and_omitted_record_fields_are_accepted() {
    // The live fixture covers report and clear; the remaining cases come from
    // the published terminal-events table, not from the captured sample.
    let model = Model::default();
    model.connect(1, 24);
    let mut frame = captured().remove(0);
    for (seq, (wire, reason)) in [
        ("report", Reason::Report),
        ("clear", Reason::Clear),
        ("rejected", Reason::Rejected),
        ("owner_exited", Reason::OwnerExited),
        ("rules_changed", Reason::RulesChanged),
        ("detected", Reason::Detected),
    ]
    .into_iter()
    .enumerate()
    {
        let seq = seq as u64 + 1;
        frame["seq"] = json!(seq);
        *event_payload(&mut frame) = json!({"records": [{}], "reason": wire});
        assert!(observe(&model, 1, &frame));
        assert_eq!(model.state(SESSION, BLOCK), State::Present { seq, reason, records: vec![Record::default()] });
    }
}

#[test]
fn projection_and_debug_drop_command_data_and_bound_names() {
    let model = Model::default();
    model.connect(1, 24);
    let mut frame = captured().remove(0);
    let payload = event_payload(&mut frame);
    payload["records"] = json!([{
        "program": "/fixture/executable", "exe": "/fixture/extra-executable", "cwd": "/fixture/directory",
        "owner": {"pid": 891011, "name": "/fixture/owner"},
        "argv": ["fixture argv"], "command": ["fixture command"], "reported_command": ["fixture original"],
        "token": "fixture-token-value", "rule": "fixture-rule-content",
    }, {"program": "z".repeat(MAX_NAME_BYTES + 1)}, {}]);
    assert!(observe(&model, 1, &frame));
    let state = model.state(SESSION, BLOCK);
    assert_eq!(state, State::Present { seq: 4, reason: Reason::Report, records: vec![Record::default(); 3] });
    frame["seq"] = json!(5);
    frame["payload"]["payload"]["event"]["payload"]["block_id"] = json!("block:/fixture/unsafe-id");
    assert!(observe(&model, 1, &frame));
    assert_eq!(model.state(SESSION, "block:/fixture/unsafe-id"), State::Unknown);
    frame["payload"]["payload"]["event"]["payload"]["block_id"] = json!(BLOCK);
    frame["payload"]["payload"]["session_id"] = json!("session:fixture-token-value");
    assert!(observe(&model, 1, &frame));
    assert_eq!(model.state("session:fixture-token-value", BLOCK), State::Unknown);
    let debug = format!("{state:?} {model:?}");
    for private in [
        "/fixture",
        "891011",
        "fixture argv",
        "fixture command",
        "fixture original",
        "fixture-token-value",
        "fixture-rule-content",
    ] {
        assert!(!debug.contains(private), "retained field in Debug: {private}");
    }
}

#[test]
fn order_close_and_connection_retirement_cannot_restore_old_records() {
    let model = Model::default();
    let frames = captured();
    model.connect(1, 24);
    let mut invalid = frames[0].clone();
    invalid["seq"] = json!(0);
    assert!(observe(&model, 1, &invalid));
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
    assert!(observe(&model, 1, &frames[2]));
    assert!(observe(&model, 1, &frames[1]));
    assert_eq!(names(&model, SESSION), vec![Some("fixture-updated".into()), Some("fixture-second".into())]);
    assert!(!observe(&model, 1, &closed(7)));
    assert!(observe(&model, 1, &frames[2]));
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
    model.disconnect();
    assert!(observe(&model, 1, &frames[4]));
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);

    model.connect(2, 24);
    assert!(observe(&model, 1, &frames[4]));
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
    assert!(observe(&model, 2, &frames[0])); // Sequence starts over on the new socket.
    assert!(!observe(&model, 1, &closed(99)));
    assert_eq!(names(&model, SESSION), vec![Some("fixture-first".into())]);
    assert!(!observe(
        &model,
        2,
        &json!({"seq":5, "payload":{
            "type":"session_destroyed", "payload":{"session_id":SESSION}
        }})
    ));
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);

    model.retire();
    model.connect(3, 24);
    assert!(observe(&model, 3, &frames[2]));
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
}

enum Client {
    App,
    Observer,
    Tui,
}

struct Fixture {
    ctl: Control,
    events: mpsc::UnboundedReceiver<Event>,
    push: mpsc::UnboundedSender<Vec<Value>>,
    peer: JoinHandle<()>,
}

impl Fixture {
    async fn connect(revision: u64, client: Client) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (push, mut batches) = mpsc::unbounded_channel::<Vec<Value>>();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
            assert!(ws.next().await.unwrap().unwrap().is_text()); // HELLO
            ws.send(Message::text(welcome(revision, 0, revision, "fixture", false).to_string())).await.unwrap();
            loop {
                tokio::select! {
                    biased;
                    msg = ws.next() => {
                        let msg = msg.unwrap().unwrap();
                        assert!(msg.is_close(), "the client sent something other than HELLO and close");
                        break;
                    }
                    Some(batch) = batches.recv() => {
                        for frame in batch {
                            ws.send(Message::text(frame.to_string())).await.unwrap();
                        }
                        let barrier = json!({"type":"event", "seq":999, "payload":{"type":"fixture-barrier"}});
                        ws.send(Message::text(barrier.to_string())).await.unwrap();
                    }
                }
            }
        });
        let (ctl, events) = match client {
            Client::App => Control::connect_as(&endpoint, "fixture").await,
            Client::Observer => Control::connect_observer(&endpoint, "fixture").await,
            Client::Tui => Control::connect(&endpoint).await,
        }
        .unwrap();
        Self { ctl, events, push, peer }
    }

    async fn deliver(&mut self, batch: Vec<Value>) {
        self.push.send(batch).unwrap();
        let event = timeout(Duration::from_secs(2), self.events.recv()).await.unwrap().unwrap();
        assert!(
            matches!(event, Event::Server { event, .. } if event["type"] == "fixture-barrier"),
            "no Program Resume payload (including extra fields) may escape to the generic event receiver"
        );
    }

    async fn close(self) {
        self.ctl.close();
        timeout(Duration::from_secs(2), self.peer).await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn private_event_fields_never_enter_generic_fanout() {
    let wire = stable_r31_fixture();
    let mut with_env = wire["live_event"].clone();
    let row = &mut event_payload(&mut with_env)["records"][0];
    row["env"] = wire["direct_reply"]["records"][0]["env"].clone();
    row["future-field-canary"] = json!(true);
    let mut malformed = with_env.clone();
    malformed["seq"] = json!(2);
    event_payload(&mut malformed)["records"][0]["env"] = json!({"malformed-env-canary": [2, null]});
    let mut invalid_creator = malformed.clone();
    invalid_creator["seq"] = json!(3);
    invalid_creator["payload"]["payload"]["event"]["payload"]["creator_name"] = json!({});

    for revision in [23, 30] {
        let mut fixture = Fixture::connect(revision, Client::App).await;
        let model = fixture.ctl.program_resume().clone();
        fixture.deliver(vec![with_env.clone(), malformed.clone(), invalid_creator.clone()]).await;
        let state = model.state(SESSION, BLOCK);
        if revision == 23 {
            assert_eq!(state, State::Unsupported);
        } else {
            let details = Details::decode(&wire["direct_reply"], 31).unwrap();
            assert_eq!(state, State::Present { seq: 2, reason: Reason::Report, records: details.records });
        }
        let debug = format!("{model:?} {state:?}");
        for canary in [
            "LAB_ALPHA",
            "lab=only",
            "LAB_FAKE_TOKEN",
            "sk-test-SYNTHETIC-0000",
            "malformed-env-canary",
            "future-field-canary",
        ] {
            assert!(!debug.contains(canary));
        }
        fixture.close().await;
    }

    let model = Model::default();
    model.connect(2, 30);
    assert!(observe(&model, 1, &with_env));
    assert_eq!(model.state(SESSION, BLOCK), State::Unknown);
}

#[tokio::test]
async fn selected_r23_and_tui_ignore_resume_and_send_no_request() {
    for (revision, client, expected) in [(23, Client::App, State::Unsupported), (24, Client::Tui, State::Unknown)] {
        let mut fixture = Fixture::connect(revision, client).await;
        assert_eq!(fixture.ctl.connection_info().unwrap().revision, revision);
        assert_eq!(fixture.ctl.program_resume().state(SESSION, BLOCK), expected);
        fixture.deliver(captured()).await;
        assert_eq!(fixture.ctl.program_resume().state(SESSION, BLOCK), expected);
        fixture.close().await;
    }
}

#[tokio::test]
async fn r24_app_and_observer_project_without_requests_and_isolate_hosts_and_sessions() {
    let mut active = Fixture::connect(24, Client::App).await;
    let mut other_host = Fixture::connect(24, Client::Observer).await;
    let frames = captured();
    let mut other_session = frames[2].clone();
    other_session["payload"]["payload"]["session_id"] = json!(BACKGROUND);
    let mut extras = frames[3].clone();
    event_payload(&mut extras)["records"][0]["argv"] = json!(["fixture args not for the event stream"]);
    let mut malformed = frames[4].clone();
    event_payload(&mut malformed)["records"] = json!("not an array");
    active.deliver(vec![frames[0].clone(), other_session, extras]).await;
    other_host.deliver(vec![frames[1].clone()]).await;

    assert_eq!(
        active.ctl.program_resume().state(SESSION, BLOCK),
        State::Present {
            seq: 7,
            reason: Reason::Clear,
            records: vec![Record {
                program: Some("fixture-updated".into()),
                chosen: true,
                refusal: Some(Refusal::NoRule),
                reported_at: Some("2000-01-01T00:00:00Z".into()),
                ..Record::default()
            }]
        }
    );
    assert_eq!(
        names(active.ctl.program_resume(), BACKGROUND),
        vec![Some("fixture-updated".into()), Some("fixture-second".into())]
    );
    assert_eq!(
        names(other_host.ctl.program_resume(), SESSION),
        vec![Some("fixture-second".into()), Some("fixture-first".into())]
    );
    assert_eq!(other_host.ctl.program_resume().state(BACKGROUND, BLOCK), State::Unknown);

    active.deliver(vec![malformed]).await;
    assert_eq!(active.ctl.program_resume().state(SESSION, BLOCK), State::Unknown);
    let cached = active.ctl.program_resume().clone();
    active.close().await;
    assert_eq!(cached.state(SESSION, BLOCK), State::Unknown);
    assert_eq!(names(other_host.ctl.program_resume(), SESSION).len(), 2);
    other_host.close().await;
}

#[tokio::test]
async fn control_loss_retires_observations_before_resuming_with_a_fresh_sequence() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (drop_first, dropped) = oneshot::channel();
    let (send_next, next) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let mut frames = captured().into_iter();
        let mut present = frames.next().unwrap();
        let mut after = frames.next().unwrap();
        let listener = &listener;
        let accept = |resumed| async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
            assert!(ws.next().await.unwrap().unwrap().is_text());
            ws.send(Message::text(welcome(24, 0, 24, "fixture", resumed).to_string())).await.unwrap();
            ws
        };
        let marker = json!({"type":"event", "seq":6, "payload":{"type":"fixture-barrier"}}).to_string();
        let mut first = accept(false).await;
        first.send(Message::text(present.to_string())).await.unwrap();
        // A different block creator is not part of the resume projection.
        present["payload"]["payload"]["event"]["payload"]["creator_name"] = json!("example.fixture");
        first.send(Message::text(present.to_string())).await.unwrap();
        dropped.await.unwrap();
        drop(first);

        let mut second = accept(true).await;
        next.await.unwrap();
        after["seq"] = json!(1);
        second.send(Message::text(after.to_string())).await.unwrap();
        second.send(Message::text(marker)).await.unwrap();
        assert!(second.next().await.unwrap().unwrap().is_close());
    });
    timeout(Duration::from_secs(3), async {
        let (ctl, mut events) = Control::connect_as(&endpoint, "fixture").await.unwrap();
        let state = ctl.program_resume().clone();
        assert!(matches!(events.recv().await, Some(Event::Server { event, .. })
            if event["payload"]["event"]["payload"]["creator_name"] == "example.fixture"));
        assert!(matches!(state.state(SESSION, BLOCK), State::Present { seq: 4, .. }));
        drop_first.send(()).unwrap();
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert_eq!(state.state(SESSION, BLOCK), State::Unknown);
        assert!(matches!(events.recv().await, Some(Event::Back { resumed: true, connection: 2 })));
        assert_eq!(state.state(SESSION, BLOCK), State::Unknown);
        send_next.send(()).unwrap();
        assert!(matches!(events.recv().await, Some(Event::Server { event, .. }) if event["type"] == "fixture-barrier"));
        assert!(matches!(state.state(SESSION, BLOCK), State::Present { seq: 1, .. }));
        ctl.close();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}
