use futures_util::SinkExt;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::control::{
    Event,
    tests::{next_request, serve_one},
};

const HOST: &str = "host:00000000-0000-4000-8000-00000000a1fa";
const BETA: &str = "Lab Beta";
const GAMMA: &str = "Lab Gamma";

fn view(remote: bool) -> Value {
    let mut row = json!({"block_id":"block:remote-synthetic", "host_id":"physical-host-id"});
    if remote {
        row["host"] = json!(HOST);
    }
    json!({"session_id":"session:synthetic", "revision":2, "active_window_id":"front", "windows":[
        {"window_id":"front", "layers":[{"kind":"tiled", "blocks":[{"block_id":"block:local-synthetic"}]}]},
        {"window_id":"back", "layers":[{"kind":"floating", "state":"minimized", "blocks":[row]}]}
    ]})
}

fn list(label: &str) -> Value {
    json!({"hosts":[{"id":HOST, "label":label, "endpoints":["unix:///example/rex.sock"],
        "updated_at":"opaque-timestamp"}], "hash":"opaque-synthetic-hash"})
}

fn changed() -> Value {
    json!({"type":"hosts_changed", "payload":{"hash":"opaque-synthetic-hash"}})
}

fn no_hash() -> Value {
    json!({"type":"hosts_changed", "payload":{}})
}

fn dropped() -> Value {
    json!({"type":"event_dropped", "payload":{"event_type":"hosts_changed"}})
}

fn reply(read: PaneHostRead, seq: u64, payload: Value) -> PaneHostReply {
    PaneHostReply { ticket: read.ticket, snapshot: parse_labels(&payload).map(|labels| (labels, seq)) }
}

fn connected() -> PaneHosts {
    let mut cache = PaneHosts::default();
    cache.reset(Some(1));
    cache
}

fn loaded() -> PaneHosts {
    let mut cache = connected();
    let read = cache.observe_view(SessionView::of(&view(true))).unwrap();
    assert!(cache.finish(reply(read, 8, list(BETA))).is_none());
    cache
}

#[test]
fn one_lazy_read_for_all_marked_rows_and_reuse_across_sessions() {
    let mut cache = connected();
    let unmarked = view(false);
    assert!(cache.observe_view(SessionView::of(&unmarked)).is_none());
    assert!(cache.on_event(1, 5, &changed()).is_none());

    let mut marked = view(true);
    marked["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().extend([
        json!({"block_id":"remote-again", "host":HOST}),
        json!({"block_id":"unknown", "host":"id-with-no-record"}),
    ]);
    assert!(cache.observe_view(SessionView::of(&unmarked)).is_none());
    let read = cache.observe_view(SessionView::of(&marked)).unwrap();
    assert_eq!(read.connection, 1);
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    assert!(cache.observe_view(SessionView::of(&marked)).is_none());
    assert!(cache.finish(reply(read, 8, list(BETA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(BETA));
    assert_eq!(cache.label(Some("id-with-no-record")), Some(ANOTHER_HOST));

    assert!(cache.observe_view(SessionView::of(&unmarked)).is_none());
    marked["session_id"] = json!("session:next");
    assert!(cache.observe_view(SessionView::of(&marked)).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(BETA));
}

#[test]
fn a_hidden_float_can_prompt_the_read_on_its_own() {
    let mut cache = connected();
    assert!(cache.observe_view(SessionView::of(&view(true))).is_some());
}

#[test]
fn rename_then_removal_without_a_new_view_and_then_a_cleared_field() {
    let mut cache = loaded();
    let marked = view(true);
    let pane = SessionView::of(&marked).block("block:remote-synthetic").unwrap();
    let name = |cache: &PaneHosts| title("Shell", cache.label(pane.host())).into_owned();
    assert_eq!(name(&cache), "Shell · Lab Beta");

    let renamed = cache.on_event(1, 9, &no_hash()).unwrap();
    assert_eq!(name(&cache), "Shell · Another host");
    assert!(cache.finish(reply(renamed, 9, list(GAMMA))).is_none());
    assert_eq!(name(&cache), "Shell · Lab Gamma");

    let removed = cache.on_event(1, 10, &changed()).unwrap();
    assert!(cache.finish(reply(removed, 10, json!({"hosts": [], "hash":"another-hash"}))).is_none());
    assert_eq!(name(&cache), "Shell · Another host");
    assert!(cache.observe_view(SessionView::of(&marked)).is_none());
    let unmarked = view(false);
    let unmarked = SessionView::of(&unmarked);
    assert!(cache.observe_view(unmarked).is_none());
    assert_eq!(title("Shell", cache.label(unmarked.block("block:remote-synthetic").unwrap().host())), "Shell");
    assert_eq!(title("", cache.label(Some(HOST))), ANOTHER_HOST);
    assert_eq!(title("", Some(BETA)), BETA);
    assert_eq!(title("  Shell  ", None), "  Shell  ");
}

#[test]
fn the_projection_matches_exact_record_ids_only_and_rejects_all_duplicates() {
    let mut cache = connected();
    let read = cache.set_demand(true).unwrap();
    let records = json!({"hosts":[
        {"id":"exact", "host_id":"other", "label":"  Lab Beta  ", "endpoints":["ssh://example.invalid"]},
        {"id":"other", "host_id":"exact", "label":"Lab Gamma"},
        {"id":" exact ", "label":"Lab Delta", "endpoints":null},
        {"id":"duplicate", "label":"First"}, {"id":"duplicate", "label":"Second"},
        {"id":"malformed-last", "label":"First"}, {"id":"malformed-last", "label":["wrong type"]},
        {"id":"malformed-first"}, {"id":"malformed-first", "label":"Second"},
        {"id":"three", "label":"First"}, {"id":"three", "label":"Second"}, {"id":"three", "label":"Third"},
        {"id":"  ", "label":"Blank ID"}, {"id":55, "label":"Numeric ID"}, null,
        {"host_id":"physical-only", "label":"Physical ID"}
    ]});
    assert!(cache.finish(reply(read, 1, records)).is_none());
    assert_eq!(cache.label(Some("exact")), Some(BETA));
    assert_eq!(cache.label(Some("other")), Some(GAMMA));
    assert_eq!(cache.label(Some(" exact ")), Some("Lab Delta"));
    for id in
        ["Exact", "exact ", "duplicate", "malformed-last", "malformed-first", "three", "  ", "55", "physical-only"]
    {
        assert_eq!(cache.label(Some(id)), Some(ANOTHER_HOST), "{id:?}");
    }
}

#[test]
fn unsafe_or_misleading_labels_do_not_display_and_ordinary_unicode_is_preserved() {
    for label in [
        "",
        " \u{2003} ",
        "\u{200d}",
        "\u{1b}[31mRed",
        "Lab\tBeta",
        "Beta\rGamma",
        "Beta\n",
        "\u{0085}Beta",
        " Lab\u{2028}Beta",
        "Beta\u{2029}",
        "Lab\u{202e}Beta",
        "Lab\u{2067}Beta",
        "\u{061c}Lab",
        "This Computer",
        " tHiS   cOMpuTeR ",
        "This\u{00a0}Com\u{200b}puter",
    ] {
        assert!(parse_labels(&list(label)).unwrap().is_empty(), "{label:?}");
    }
    for label in ["東京", "Máquina", "🧑‍💻 Lab Beta", "مختبر بيتا"] {
        assert_eq!(parse_labels(&list(&format!("  {label}  "))).unwrap()[HOST], label);
    }
}

#[test]
fn an_uncovered_burst_yields_one_follow_up_without_showing_the_stale_reply() {
    let mut cache = loaded();
    assert!(cache.on_event(1, 8, &changed()).is_none());
    assert!(cache.on_event(2, 100, &changed()).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(BETA));
    let first = cache.on_event(1, 9, &changed()).unwrap();
    assert!(cache.on_event(1, 10, &no_hash()).is_none());
    assert!(cache.on_event(1, 11, &dropped()).is_none());
    assert!(
        cache.on_event(1, 20, &json!({"type":"event_dropped", "payload":{"event_type":"session_created"}})).is_none()
    );
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    let follow_up = cache.finish(reply(first, 10, list(BETA))).unwrap();
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    assert!(cache.on_event(1, 11, &dropped()).is_none());
    assert!(cache.finish(reply(follow_up, 11, list(GAMMA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(GAMMA));
}

#[test]
fn a_reply_can_cover_the_entire_burst_but_not_an_unsequenced_change() {
    let mut cache = loaded();
    let first = cache.on_event(1, 9, &dropped()).unwrap();
    assert!(cache.on_event(1, 10, &no_hash()).is_none());
    assert!(cache.finish(reply(first, 10, list(GAMMA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(GAMMA));
    let first = cache.on_event(1, 0, &no_hash()).unwrap();
    assert!(cache.on_event(1, 0, &dropped()).is_none());
    let follow_up = cache.finish(reply(first, 10, list(GAMMA))).unwrap();
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    assert!(cache.finish(reply(follow_up, 10, list(BETA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(BETA));
}

#[test]
fn a_notice_without_demand_clears_names_and_defers_work() {
    let mut cache = loaded();
    assert!(cache.set_demand(false).is_none());
    assert!(cache.on_event(1, 9, &changed()).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    let first = cache.set_demand(true).unwrap();
    assert!(cache.set_demand(false).is_none());
    assert!(cache.on_event(1, 10, &dropped()).is_none());
    assert!(cache.finish(reply(first, 9, list(BETA))).is_none());
    let follow_up = cache.set_demand(true).unwrap();
    assert!(cache.finish(reply(follow_up, 10, list(GAMMA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(GAMMA));
}

#[test]
fn a_failed_read_waits_for_new_demand_or_a_newer_notice() {
    let mut cache = loaded();
    let read = cache.on_event(1, 9, &no_hash()).unwrap();
    let ticket = read.ticket;
    assert!(cache.finish(PaneHostReply { ticket, snapshot: None }).is_none());
    assert!(cache.finish(reply(read, 9, list(BETA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    assert!(cache.set_demand(true).is_none());
    assert!(cache.on_event(1, 9, &changed()).is_none());
    assert!(cache.set_demand(false).is_none());
    let again = cache.set_demand(true).unwrap();
    assert!(cache.on_event(1, 10, &dropped()).is_none());
    let follow_up = cache.finish(reply(again, 9, json!({"hosts":"malformed"}))).unwrap();
    assert!(cache.finish(reply(follow_up, 10, json!({"hash":"missing-hosts"}))).is_none());
    assert!(cache.set_demand(true).is_none());
    let read = cache.on_event(1, 11, &no_hash()).unwrap();
    assert!(cache.finish(reply(read, 11, list(GAMMA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(GAMMA));
}

#[test]
fn loss_and_replacement_discard_results_even_when_connection_numbers_and_ids_repeat() {
    let mut cache = loaded();
    cache.reset(None);
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    assert!(cache.set_demand(true).is_none());
    cache.reset(Some(2));
    assert!(cache.on_event(2, 1, &changed()).is_none());
    let old = cache.set_demand(true).unwrap();
    cache.reset(Some(2));
    assert!(cache.on_event(2, 1, &changed()).is_none());
    let new = cache.set_demand(true).unwrap();
    assert_ne!(old.ticket, new.ticket);
    assert!(cache.finish(reply(old, 20, list(BETA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    assert!(cache.finish(reply(new, 1, list(GAMMA))).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(GAMMA));
    assert_eq!(loaded().label(Some(HOST)), Some(BETA));
}

#[tokio::test]
async fn the_wire_read_is_pinned_and_a_refusal_does_not_retry() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let request = next_request(&mut ws).await;
        assert_eq!(request["method"], "hosts.list");
        assert_eq!(request["payload"], json!({}));
        ws.send(Message::text(
            json!({"type":"response", "id":request["id"], "seq":8, "payload":list(BETA)}).to_string(),
        ))
        .await
        .unwrap();
        ws.send(Message::text(json!({"type":"event", "seq":9, "payload":no_hash()}).to_string())).await.unwrap();
        let request = next_request(&mut ws).await;
        assert_eq!(request["method"], "hosts.list");
        ws.send(Message::text(
            json!({"type":"response", "id":request["id"], "error":{"code":"forbidden"}}).to_string(),
        ))
        .await
        .unwrap();
    })
    .await;
    let (control, mut events) = Control::connect(&endpoint).await.unwrap();
    let connection = control.connection();
    let mut cache = PaneHosts::default();
    cache.reset(Some(connection + 1));
    let wrong_socket = cache.set_demand(true).unwrap().run(&control).await;
    assert!(wrong_socket.snapshot.is_none());
    assert!(cache.finish(wrong_socket).is_none());

    cache.reset(Some(connection));
    assert!(cache.on_event(connection, 8, &changed()).is_none());
    let read = cache.set_demand(true).unwrap().run(&control).await;
    assert!(cache.finish(read).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(BETA));
    let Some(Event::Server { connection, seq, event, .. }) = events.recv().await else { panic!("no event") };
    let refused = cache.on_event(connection, seq, &event).unwrap().run(&control).await;
    assert!(refused.snapshot.is_none());
    assert!(cache.finish(refused).is_none());
    assert_eq!(cache.label(Some(HOST)), Some(ANOTHER_HOST));
    assert!(cache.set_demand(true).is_none());
    control.close();
    peer.await.unwrap();
}
