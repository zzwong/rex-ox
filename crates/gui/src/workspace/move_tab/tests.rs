use std::{collections::HashSet, time::Duration};

use anyhow::Result;
use rex_core::control;
use serde_json::{Value, json};

use super::{Destination, attach, collision_label, session_name, transfer};
use rex_core::session::SessionEntry;

#[test]
fn settings_pruning_keeps_a_pending_ssh_destination_until_its_last_move_finishes() {
    let address = "ssh://move-fixture";
    let retained = || crate::sidebar_ssh::retained().iter().any(|s| s == address);
    let first = super::PendingWindow::on(address);
    let second = super::PendingWindow::on(address);
    assert!(retained());
    drop(first);
    assert!(retained());
    drop(second);
    assert!(!retained());
}

fn inventory(names: &[(&str, &str)]) -> Vec<SessionEntry> {
    names.iter().map(|(id, label)| SessionEntry { id: id.to_string(), label: label.to_string() }).collect()
}

#[test]
fn concurrent_creators_have_distinct_fallback_names_and_respect_external_renames() {
    let sessions = inventory(&[("session:a", "Build"), ("session:b", "Build"), ("c", "Build (a)")]);
    assert_eq!(collision_label("session:a", "Build", &sessions).as_deref(), Some("Build (a) (2)"));
    assert_eq!(collision_label("session:b", "Build", &sessions).as_deref(), Some("Build (b)"));
    assert_eq!(collision_label("c", "Build", &sessions), None);
    assert_eq!(collision_label("c", "Build (a)", &sessions), None);
}

async fn run_attach(
    script: impl IntoIterator<Item = (&'static str, Result<Value>)>,
) -> Result<(Value, Option<String>)> {
    let sessions = inventory(&[("new", "Build"), ("concurrent", "Build")]);
    let mut script = script.into_iter();
    let result = attach("new", "w", "Build", &sessions, |method, args| {
        let (expected, reply) = script.next().expect("unexpected request");
        assert_eq!(method, expected);
        assert_eq!(
            args,
            match method {
                "session.attach" | "session.view" => json!({"session_id":"new"}),
                "session.set_label" => json!({"session_id":"new", "label":"Build (new)"}),
                "session.own_block" => json!({"session_id":"new", "block_ids":["left","right"], "mode":"take"}),
                "session.focus_window" => json!({"session_id":"new", "window_id":"w"}),
                _ => panic!("unexpected method {method}"),
            }
        );
        std::future::ready(reply)
    })
    .await;
    assert!(script.next().is_none(), "missing requests: {result:?}");
    result
}

fn tab_view(active: &str, blocks: &[Value]) -> Value {
    json!({"session_id":"new", "label":"Build", "active_window_id":active, "windows":[
        {"window_id":"w", "layers":[{"blocks":blocks}]},
        {"window_id":"other", "layers":[{"blocks":[{"block_id":"not-ours", "owner":"other-client"}]}]}
    ]})
}

fn attached(label: &str) -> Result<Value> {
    let mut view = tab_view("w", &[json!({"block_id":"left"}), json!({"block_id":"right"})]);
    view["label"] = json!(label);
    Ok(json!({"client_id":"dest-client", "view":view}))
}

fn unanswered() -> anyhow::Error {
    control::Unanswered { waited: Duration::ZERO }.into()
}

#[test]
fn native_open_failure_reports_where_the_tab_already_moved() {
    let dest = Destination { id: "new".into(), name: "Build".into(), tab: "w".into() };
    let err = dest
        .open(|opening| {
            assert!(matches!(opening, super::Opening::Transferred { id, tab, .. } if id == "new" && tab == "w"));
            anyhow::bail!("display unavailable")
        })
        .unwrap_err();
    assert_eq!(format!("{err:#}"), "Window didn’t open. Find \"Build\" in the session list.");
}

#[tokio::test]
async fn a_failed_attachment_or_view_stops_opening_without_another_mutation() {
    for timed_out in [false, true] {
        let error = || if timed_out { unanswered() } else { anyhow::anyhow!("refused") };
        for script in [
            vec![("session.attach", Err(error()))],
            vec![
                ("session.attach", attached("Renamed")),
                ("session.own_block", Ok(json!({}))),
                ("session.view", Err(error())),
            ],
            vec![
                ("session.attach", attached("Renamed")),
                ("session.own_block", Ok(json!({}))),
                ("session.view", Ok(tab_view("other", &[]))),
                ("session.focus_window", Ok(json!({}))),
                ("session.view", Err(error())),
            ],
        ] {
            assert_eq!(control::is_unanswered(&run_attach(script).await.unwrap_err()), timed_out);
        }
    }
}

#[tokio::test]
async fn an_unanswered_rename_does_not_repeat_or_discard_the_moved_tab() {
    let (_, warning) = run_attach([
        ("session.attach", attached("Build")),
        ("session.set_label", Err(unanswered())),
        ("session.own_block", Ok(json!({}))),
        ("session.view", Ok(tab_view("w", &[]))),
    ])
    .await
    .unwrap();
    assert!(warning.unwrap().contains("rename not confirmed"));
}

#[tokio::test]
async fn refused_rename_and_ownership_race_do_not_strand_the_attachment() {
    let fresh = tab_view("w", &[json!({"block_id":"left", "owner":"other-client"})]);
    let (view, warning) = run_attach([
        ("session.attach", attached("Build")),
        ("session.set_label", Err(anyhow::anyhow!("label refused"))),
        ("session.own_block", Err(anyhow::anyhow!("right pane disappeared"))),
        ("session.view", Ok(json!({"view":fresh}))),
    ])
    .await
    .unwrap();
    assert_eq!(view, fresh);
    let warning = warning.unwrap();
    assert!(warning.contains("label refused") && warning.contains("right pane disappeared"));
}

#[tokio::test]
async fn unanswered_claim_requires_ownership_or_absence_in_the_fresh_view() {
    for (block, reconciled) in [
        (Some(json!({"block_id":"left", "owner":"dest-client"})), true),
        (None, true),
        (Some(json!({"block_id":"left"})), false),
        (Some(json!({"block_id":"left", "owner":"other-client"})), false),
    ] {
        let fresh = tab_view("w", block.as_slice());
        let result = run_attach([
            ("session.attach", attached("Renamed")),
            ("session.own_block", Err(unanswered())),
            ("session.view", Ok(fresh.clone())),
        ])
        .await;
        if reconciled {
            let (view, warning) = result.unwrap();
            assert_eq!(view, fresh);
            assert!(warning.unwrap().contains("ownership"));
        } else {
            assert!(control::is_unanswered(&result.unwrap_err()));
        }
    }
}

#[tokio::test]
async fn checks_ownership_in_the_view_after_refocusing_even_if_the_pane_changed_tabs() {
    let inactive = tab_view("other", &[json!({"block_id":"left", "owner":"dest-client"})]);
    let mut active = tab_view("w", &[]);
    active["windows"][1]["layers"][0]["blocks"] = json!([{"block_id":"left"}]);
    let result = run_attach([
        ("session.attach", attached("Renamed")),
        ("session.own_block", Err(unanswered())),
        ("session.view", Ok(inactive)),
        ("session.focus_window", Ok(json!({}))),
        ("session.view", Ok(active)),
    ])
    .await;
    assert!(control::is_unanswered(&result.unwrap_err()));
}

#[tokio::test]
async fn refocuses_only_the_moved_tab_once_and_requires_confirmation() {
    let blocks = [json!({"block_id":"left", "owner":"dest-client"})];
    let inactive = tab_view("other", &blocks);
    let active = tab_view("w", &blocks);
    for (focus, final_view, confirmed) in [
        (Ok(json!({})), active.clone(), true),
        (Err(unanswered()), active.clone(), true),
        (Err(unanswered()), inactive.clone(), false),
        (Ok(json!({})), inactive.clone(), false),
    ] {
        let timed_out = focus.is_err();
        let result = run_attach([
            ("session.attach", attached("Renamed")),
            ("session.own_block", Ok(json!({}))),
            ("session.view", Ok(inactive.clone())),
            ("session.focus_window", focus),
            ("session.view", Ok(json!({"view":final_view}))),
        ])
        .await;
        if confirmed {
            let (view, warning) = result.unwrap();
            assert_eq!(view, active);
            assert_eq!(warning.is_some(), timed_out);
        } else {
            let err = result.unwrap_err();
            assert!(err.to_string().contains("active"));
            assert_eq!(control::is_unanswered(&err), timed_out);
        }
    }
}

#[tokio::test]
async fn does_not_act_on_a_view_without_the_exact_destination_and_tab() {
    let wrong_session = json!({"session_id":"wrong", "windows":[{"window_id":"w"}]});
    let missing_tab = json!({"session_id":"new", "windows":[{"window_id":"other"}]});
    for wrong in [wrong_session, missing_tab] {
        let result = run_attach([("session.attach", Ok(json!({"view":wrong})))]).await;
        assert!(result.is_err());
        let result = run_attach([
            ("session.attach", attached("Renamed")),
            ("session.own_block", Ok(json!({}))),
            ("session.view", Ok(wrong)),
        ])
        .await;
        assert!(result.is_err());
    }
}

fn replies() -> Vec<Result<Value>> {
    let view = json!({"session_id":"s","windows":[{"window_id":"w"},{"window_id":"other"}]});
    vec![
        Ok(view.clone()),
        Ok(json!({"sessions":[{"label":"Build"}]})),
        Ok(json!({"session_id":"new"})),
        Ok(view),
        Ok(json!({"revision":5,"to_revision":1})),
    ]
}

async fn run(replies: Vec<Result<Value>>) -> (Vec<(&'static str, Value)>, Result<Destination>) {
    use rex_core::session::create::{Create, CreateSession, MalformedCreateReply};
    let calls = std::cell::RefCell::new(Vec::new());
    let replies = std::cell::RefCell::new(replies.into_iter());
    let rpc = |method, args| {
        calls.borrow_mut().push((method, args));
        replies.borrow_mut().next().expect("unexpected request")
    };
    let result = transfer(
        "s",
        "w",
        "Build",
        |method, args| std::future::ready(rpc(method, args)),
        |input| {
            std::future::ready(rpc(CreateSession::METHOD, input.body()).and_then(|reply| {
                reply["session_id"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| MalformedCreateReply::for_operation::<CreateSession>().into())
            }))
        },
    )
    .await;
    (calls.into_inner(), result)
}

#[tokio::test]
async fn creates_empty_then_transfers_exact_tab_without_close() {
    let (calls, result) = run(replies()).await;
    let dest = result.unwrap();
    assert_eq!((dest.id.as_str(), dest.name.as_str()), ("new", "Build (2)"));
    assert_eq!(
        calls,
        vec![
            ("session.view", json!({"session_id":"s"})),
            ("session.list", json!({})),
            ("session.create", json!({"label":"Build (2)"})),
            ("session.view", json!({"session_id":"s"})),
            ("session.transfer_window", json!({"session_id":"s","window_id":"w","to_session_id":"new","focus":true})),
        ]
    );
}

#[tokio::test]
async fn no_retry_or_unconditional_destroy_after_any_failed_or_unanswered_step() {
    for failed in 0..5 {
        for timeout in [false, true] {
            let mut script = replies();
            script.truncate(failed + 1);
            script[failed] = Err(if timeout {
                control::Unanswered { waited: Duration::from_secs(10) }.into()
            } else {
                anyhow::anyhow!("request refused")
            });
            let (calls, result) = run(script).await;
            let error = result.unwrap_err();
            assert_eq!(calls.len(), failed + 1);
            assert_eq!(control::is_unanswered(&error), timeout);
            if failed >= 2 {
                assert!(error.to_string().contains("Build (2)"));
            }
            if failed >= 3 {
                assert!(error.to_string().contains("left"));
            }
        }
    }
}

#[tokio::test]
async fn rejects_malformed_replies_and_concurrent_source_changes() {
    for (step, invalid) in [
        (0, json!({"session_id":"s","windows":[{"window_id":"other"}]})),
        (1, json!({})),
        (1, json!({"sessions":[{}]})),
        (2, json!({})),
        (2, json!({"session_id":"s"})),
        (3, json!({"session_id":"s","windows":[{"window_id":"w"}]})),
        (3, json!({"session_id":"other-session","windows":[{"window_id":"w"},{"window_id":"other"}]})),
        (4, json!({"revision":1})),
    ] {
        let mut script = replies();
        script.truncate(step + 1);
        script[step] = Ok(invalid);
        let (calls, result) = run(script).await;
        assert!(result.is_err());
        assert_eq!(calls.len(), step + 1);
    }
}

#[test]
fn unique_names_fit_the_character_limit_even_with_a_suffix() {
    let labels = HashSet::from(["Tests", "Tests (2)", "Tests (4)"]);
    assert_eq!(session_name("  Tests ", &labels), "Tests (3)");
    assert_eq!(session_name("   ", &labels), "Tab");
    assert_eq!(session_name("Docs", &labels), "Docs");
    assert_eq!(session_name("Code\nReview", &labels), "Code Review");
    assert_eq!(session_name(&format!("Tests{}tail", " ".repeat(128)), &labels), "Tests (3)");
    let title = "界".repeat(129);
    let first = "界".repeat(128);
    assert_eq!(session_name(&title, &labels), first);
    assert_eq!(session_name(&title, &HashSet::from([first.as_str()])), format!("{} (2)", "界".repeat(124)));
}
