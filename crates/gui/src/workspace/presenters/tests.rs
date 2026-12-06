use serde_json::json;

use super::*;
use crate::{sidebar::SidebarState, workspace::displayed::Displayed};

fn view() -> Value {
    json!({
        "session_id": "shown",
        "revision": 7,
        "active_window_id": "alpha",
        "windows": [
            {"window_id": "alpha", "focused_block_id": "float", "layers": [
                {"layer_id": "tiles", "kind": "tiled", "layout": {"split": {
                    "before": {"block_id": "one"}, "after": {"block_id": "two"}
                }}},
                {"layer_id": "card", "kind": "floating", "layout": {"block_id": "float"}},
                {"layer_id": "shelved", "kind": "floating", "state": "minimized", "layout": {"block_id": "hidden"}}
            ]},
            {"window_id": "beta", "layers": [
                {"layer_id": "other-tiles", "kind": "tiled", "layout": {"block_id": "other"}}
            ]}
        ]
    })
}

fn identity() -> Identity {
    Identity::new(1, "/fixture.sock", "shown")
}

fn tab() -> Scope {
    Scope::Tab("alpha".into())
}

fn layer() -> Scope {
    Scope::Layer { tab: "alpha".into(), layer: "card".into() }
}

fn displayed() -> Displayed {
    let mut display = Displayed::default();
    let bootstrap = display.begin_bootstrap("shown".into(), 1);
    display.finish_bootstrap(bootstrap, || {});
    let admitted = display.admit(view(), &SidebarState::default()).unwrap();
    display.install(admitted, |_| {});
    display
}

fn admit(display: &mut Displayed, presenters: &mut Presenters, identity: &Identity, read: Value) -> Option<Vec<Token>> {
    let admitted = display.admit(read, &SidebarState::default())?;
    display.install(admitted, |_| {});
    Some(presenters.on_view_admitted(identity, display, |_| {}))
}

#[test]
fn an_admitted_view_retires_exactly_the_invalid_scopes() {
    let identity = identity();
    for case in [
        "unchanged",
        "docked",
        "minimized",
        "split",
        "ambiguous leaf and split",
        "swapped",
        "moved to another float",
        "moved to another tab",
        "peer changed focus and bounds",
        "zoomed",
        "another pane zoomed",
        "tiled zoom",
        "layer closed",
        "pane closed",
        "tab closed",
        "tab moved to another session",
    ] {
        let mut display = displayed();
        let mut presenters = Presenters::default();
        let tab_token = presenters.assign(tab(), identity.clone(), display.snapshot()).unwrap();
        let layer_token = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
        let mut next = view();
        next["revision"] = json!(8);
        let tab_view = &mut next["windows"][0];
        let float = &mut tab_view["layers"][1];
        match case {
            "unchanged" => {}
            "docked" => float["kind"] = json!("tiled"),
            "minimized" => float["state"] = json!("minimized"),
            "split" => {
                float["layout"] = json!({"split": {
                    "before": {"block_id": "float"}, "after": {"block_id": "new"}
                }})
            }
            "ambiguous leaf and split" => {
                float["layout"]["split"] = json!({
                    "before": {"block_id": "float"}, "after": {"block_id": "new"}
                });
            }
            "swapped" => {
                float["layout"] = json!({"block_id": "one"});
                tab_view["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("float");
            }
            "moved to another float" => float["layer_id"] = json!("other-card"),
            "moved to another tab" => {
                let moved = tab_view["layers"].as_array_mut().unwrap().remove(1);
                next["windows"][1]["layers"].as_array_mut().unwrap().push(moved);
            }
            "peer changed focus and bounds" => {
                float["bounds"] = json!([0.2, 0.3, 0.3, 0.4]);
                tab_view["focused_block_id"] = json!("two");
                next["active_window_id"] = json!("beta");
            }
            "zoomed" => tab_view["zoomed_block_id"] = json!("float"),
            "another pane zoomed" => tab_view["zoomed_block_id"] = json!("one"),
            "tiled zoom" => {
                tab_view["zoomed_block_id"] = json!("one");
                tab_view["tiled_zoomed_block_id"] = json!("one");
            }
            "layer closed" => {
                tab_view["layers"].as_array_mut().unwrap().remove(1);
            }
            "pane closed" => float["layout"] = Value::Null,
            "tab closed" => {
                next["windows"].as_array_mut().unwrap().remove(0);
            }
            "tab moved to another session" => {
                let moved = next["windows"].as_array_mut().unwrap().remove(0);
                let destination = json!({"session_id": "destination", "revision": 8, "windows": [moved]});
                assert_eq!(admit(&mut display, &mut presenters, &identity, destination), None);
            }
            _ => unreachable!(),
        }
        let expected = match case {
            "unchanged"
            | "split"
            | "swapped"
            | "another pane zoomed"
            | "tiled zoom"
            | "peer changed focus and bounds" => vec![],
            "tab closed" | "tab moved to another session" => vec![tab_token, layer_token],
            _ => vec![layer_token],
        };
        assert_eq!(admit(&mut display, &mut presenters, &identity, next), Some(expected), "{case}");
    }
}

#[test]
fn a_peer_split_stays_in_the_same_pane_window() {
    let identity = identity();
    let mut display = displayed();
    let mut presenters = Presenters::default();
    let token = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
    let mut next = view();
    next["revision"] = json!(8);
    next["windows"][0]["layers"][1]["layout"] = json!({"split": {
        "before": {"block_id": "float"}, "after": {"block_id": "new"}
    }});
    assert_eq!(admit(&mut display, &mut presenters, &identity, next), Some(vec![]));
    let presented = presenters.presented_blocks(&identity, display.snapshot(), Some("alpha"));
    assert_eq!(presented.get("float"), Some(&Presenter::Window(token)));
    assert_eq!(presented.get("new"), Some(&Presenter::Window(token)));
}

#[test]
fn assigned_layers_follow_swaps_and_retire_independently() {
    let identity = identity();
    let mut display = displayed();
    let mut presenters = Presenters::default();
    let a = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
    let mut next = view();
    next["revision"] = json!(8);
    next["windows"][1]["layers"].as_array_mut().unwrap().push(json!({
        "layer_id": "second", "kind": "floating", "layout": {"block_id": "second-pane"},
    }));
    next["windows"][0]["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("float");
    next["windows"][0]["layers"][1]["layout"]["block_id"] = json!("one");
    assert_eq!(admit(&mut display, &mut presenters, &identity, next.clone()), Some(vec![]));
    let scope = presenters.pane_loan(&identity, display.snapshot(), "beta", "second-pane").unwrap();
    let b = presenters.assign(scope, identity.clone(), display.snapshot()).unwrap();
    assert_eq!(
        presenters.presented_blocks(&identity, display.snapshot(), Some("alpha")),
        HashMap::from([
            ("one", Presenter::Window(a)),
            ("second-pane", Presenter::Window(b)),
            ("float", Presenter::Main),
            ("two", Presenter::Main),
        ])
    );
    next["revision"] = json!(9);
    next["windows"][0]["layers"][1]["layout"] = Value::Null;
    assert_eq!(admit(&mut display, &mut presenters, &identity, next), Some(vec![a]));
    assert!(presenters.presents(&identity, display.snapshot(), None, Presenter::Window(b), "second-pane"));
}

#[test]
fn displayed_rejects_stale_reads_before_they_reach_presenters() {
    let identity = identity();
    let mut display = displayed();
    let mut presenters = Presenters::default();
    let token = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
    let stale = json!({"session_id": "shown", "revision": 6, "windows": []});
    assert_eq!(admit(&mut display, &mut presenters, &identity, stale), None);
    assert_eq!(presenters.lent_layers(&identity, display.snapshot(), "alpha"), HashSet::from(["card"]));
    assert!(presenters.presents(&identity, display.snapshot(), None, Presenter::Window(token), "float"));
}

#[test]
fn assignment_requires_a_valid_scope() {
    let identity = identity();
    let raw = view();
    let view = SessionView::of(&raw);
    let mut presenters = Presenters::default();
    for invalid in [
        Scope::Tab("missing".into()),
        Scope::Layer { tab: "alpha".into(), layer: "shelved".into() },
        Scope::Layer { tab: "alpha".into(), layer: "tiles".into() },
    ] {
        assert_eq!(presenters.assign(invalid.clone(), identity.clone(), view), None, "{invalid:?}");
    }
}

#[test]
fn assignments_can_be_found_by_token_or_by_identity_and_scope() {
    let identity = identity();
    let raw = view();
    let view = SessionView::of(&raw);
    let mut presenters = Presenters::default();
    let scope = layer();
    let token = presenters.assign(scope.clone(), identity.clone(), view).unwrap();
    assert_eq!(presenters.scope(token), Some(&scope));
    assert_eq!(presenters.assigned(&identity, &scope), Some(token));
    assert_eq!(presenters.assigned(&identity, &tab()), None);
    assert_eq!(presenters.assigned(&Identity::new(2, "/fixture.sock", "shown"), &scope), None);

    assert_eq!(presenters.on_connection_lost(), []);
    assert_eq!(presenters.scope(token), Some(&scope));
    assert_eq!(presenters.assigned(&identity, &scope), Some(token));
    assert_eq!(presenters.on_window_closed_or_restored(token), [token]);
    assert_eq!(presenters.scope(token), None);
    assert_eq!(presenters.assigned(&identity, &scope), None);
}

#[test]
fn lent_and_presented_sets_are_independent_of_the_servers_active_tab() {
    let identity = identity();
    let raw = view();
    let view = SessionView::of(&raw);
    let cases = [
        (None, "alpha", false, &["one", "two", "float"][..], &[][..]),
        (Some(tab()), "alpha", false, &[], &["one", "two", "float"]),
        (Some(tab()), "beta", false, &["other"], &["one", "two", "float"]),
        (Some(layer()), "alpha", true, &["one", "two"], &["float"]),
        (Some(layer()), "beta", true, &["other"], &["float"]),
    ];
    for (scope, main_tab, lent, main_blocks, child_blocks) in cases {
        let mut presenters = Presenters::default();
        let mut expected = HashMap::from_iter(main_blocks.iter().map(|&block| (block, Presenter::Main)));
        let token = scope.map(|scope| presenters.assign(scope, identity.clone(), view).unwrap());
        if let Some(token) = token {
            expected.extend(child_blocks.iter().map(|&block| (block, Presenter::Window(token))));
        }
        let lent_layers = if lent { HashSet::from(["card"]) } else { HashSet::new() };
        assert_eq!(presenters.lent_layers(&identity, view, "alpha"), lent_layers);
        assert!(presenters.lent_layers(&identity, view, "beta").is_empty());
        assert_eq!(presenters.presented_blocks(&identity, view, Some(main_tab)), expected);
        for block in ["one", "two", "float", "other", "hidden"] {
            for window in [Some(Presenter::Main), token.map(Presenter::Window)].into_iter().flatten() {
                assert_eq!(
                    presenters.presents(&identity, view, Some(main_tab), window, block),
                    expected.get(block) == Some(&window)
                );
            }
        }
    }
}

#[test]
fn a_lent_layer_has_priority_over_a_whole_tab_assignment() {
    let identity = identity();
    let raw = view();
    let view = SessionView::of(&raw);
    let mut presenters = Presenters::default();
    let whole_tab = presenters.assign(tab(), identity.clone(), view).unwrap();
    let float = presenters.assign(layer(), identity.clone(), view).unwrap();
    assert_eq!(presenters.assign(layer(), identity.clone(), view), None);
    assert_eq!(
        presenters.presented_blocks(&identity, view, Some("alpha")),
        HashMap::from([
            ("one", Presenter::Window(whole_tab)),
            ("two", Presenter::Window(whole_tab)),
            ("float", Presenter::Window(float)),
        ])
    );
}

#[test]
fn only_drawn_panes_of_a_tab_are_presented() {
    let identity = identity();
    let presenters = Presenters::default();
    let mut raw = view();
    raw["windows"][0]["tiled_zoomed_block_id"] = json!("two");
    assert_eq!(
        presenters.presented_blocks(&identity, SessionView::of(&raw), Some("alpha")),
        HashMap::from([("two", Presenter::Main), ("float", Presenter::Main)])
    );
    raw["windows"][0]["zoomed_block_id"] = json!("float");
    assert_eq!(
        presenters.presented_blocks(&identity, SessionView::of(&raw), Some("alpha")),
        HashMap::from([("float", Presenter::Main)])
    );
}

#[test]
fn a_hidden_pane_restored_into_a_presenters_tab_keeps_its_owner() {
    let identity = identity();
    let mut presenters = Presenters::default();
    let mut raw = view();
    let mut sizing = rex_core::session::PaneSizing::default();
    let view = SessionView::of(&raw);
    let token = presenters.assign(tab(), identity.clone(), view).unwrap();
    sizing.observe_presented(Some("local"), view, &presenters.sizing_scope(&identity, view, Some("beta")));

    raw["windows"][0]["layers"][1]["blocks"] = json!([{"block_id":"float", "owner":"peer"}]);
    raw["windows"][0]["layers"][1]["state"] = json!("minimized");
    let hidden = SessionView::of(&raw);
    let scope = presenters.sizing_scope(&identity, hidden, Some("beta"));
    assert!(scope.contains("float"));
    assert!(!presenters.presents(&identity, hidden, Some("beta"), Presenter::Window(token), "float"));
    sizing.observe_presented(Some("local"), hidden, &scope);

    raw["windows"][0]["layers"][1]["state"] = json!("normal");
    let shown = SessionView::of(&raw);
    let scope = presenters.sizing_scope(&identity, shown, Some("beta"));
    sizing.observe_presented(Some("local"), shown, &scope);
    assert!(presenters.presents(&identity, shown, Some("beta"), Presenter::Window(token), "float"));
    assert!(scope.contains("float"));
    assert!(!sizing.needs_claim_presented(Some("local"), shown, shown.block("float"), "float"));
}

#[test]
fn continuous_resume_waits_for_a_complete_admitted_view() {
    let identity = identity();
    for still_floating in [true, false] {
        let mut display = displayed();
        let mut presenters = Presenters::default();
        let whole_tab = presenters.assign(tab(), identity.clone(), display.snapshot()).unwrap();
        let float = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
        let child = Presenter::Window(float);
        assert_eq!(presenters.on_connection_lost(), []);
        assert_eq!(presenters.scope(float), Some(&layer()));
        assert!(!presenters.presents(&identity, display.snapshot(), Some("alpha"), child, "float"));
        assert_eq!(presenters.lent_layers(&identity, display.snapshot(), "alpha"), HashSet::from(["card"]));
        assert!(presenters.presented_blocks(&identity, display.snapshot(), Some("alpha")).is_empty());
        let mut late = view();
        late["revision"] = json!(8);
        late["windows"][0]["layers"][1]["state"] = json!("minimized");
        let late = display.admit(late, &SidebarState::default()).unwrap();
        // Evaluate the loan against the last usable snapshot, not the late view that hides the layer.
        assert!(!presenters.presents(&identity, display.snapshot(), Some("alpha"), child, "float"));
        assert_eq!(presenters.lent_layers(&identity, display.snapshot(), "alpha"), HashSet::from(["card"]));
        display.install(late, |_| {});
        assert_eq!(presenters.on_view_admitted(&identity, &display, |_| {}), []);
        assert_eq!(presenters.on_same_client_resumed(), []);
        assert_eq!(presenters.scope(float), Some(&layer()));
        assert!(!presenters.presents(&identity, SessionView::of(&view()), Some("alpha"), child, "float"));
        let stale = json!({"session_id": "shown", "revision": 7, "windows": []});
        assert_eq!(admit(&mut display, &mut presenters, &identity, stale), None);
        assert!(!presenters.presents(&identity, display.snapshot(), None, child, "float"));
        let incomplete = json!({"session_id": "shown", "revision": 9});
        assert_eq!(admit(&mut display, &mut presenters, &identity, incomplete), Some(vec![]));
        assert_eq!(presenters.assign(Scope::Tab("beta".into()), identity.clone(), SessionView::of(&view())), None);

        let mut complete = view();
        complete["revision"] = json!(9);
        if !still_floating {
            complete["windows"][0]["layers"][1]["state"] = json!("minimized");
        }
        let expected = if still_floating { vec![] } else { vec![float] };
        assert_eq!(admit(&mut display, &mut presenters, &identity, complete), Some(expected));
        assert_eq!(presenters.scope(float).cloned(), still_floating.then(layer));
        assert!(presenters.presents(&identity, display.snapshot(), None, Presenter::Window(whole_tab), "one"));
        assert_eq!(presenters.presents(&identity, display.snapshot(), None, child, "float"), still_floating);
    }
}

#[test]
fn explicit_null_windows_is_a_complete_view_with_no_tabs() {
    let identity = identity();
    let mut display = displayed();
    let mut presenters = Presenters::default();
    let token = presenters.assign(tab(), identity.clone(), display.snapshot()).unwrap();
    assert_eq!(presenters.on_connection_lost(), []);
    assert_eq!(presenters.on_same_client_resumed(), []);
    let empty = json!({"session_id": "shown", "revision": 8, "windows": null});
    assert_eq!(admit(&mut display, &mut presenters, &identity, empty), Some(vec![token]));
    assert_eq!(presenters.scope(token), None);
}

#[test]
fn fresh_client_and_committed_switch_retire_every_assignment() {
    let identity = identity();
    for fresh in [true, false] {
        let mut display = displayed();
        let mut presenters = Presenters::default();
        let whole_tab = presenters.assign(tab(), identity.clone(), display.snapshot()).unwrap();
        let float = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
        let retired = if fresh {
            assert_eq!(presenters.on_connection_lost(), []);
            presenters.on_fresh_client_accepted()
        } else {
            let landing = display.begin_switch("destination".into(), 1).unwrap();
            assert!(presenters.presents(&identity, display.snapshot(), None, Presenter::Window(float), "float"));
            let switch = display.show_switch(landing);
            assert_eq!(display.shown_id(), "destination");
            let confirmed = display.confirm_switch(switch, 1);
            display.finish_switch(confirmed);
            presenters.on_shown_session_changed()
        };
        assert_eq!(retired, [whole_tab, float]);
        assert_eq!(presenters.on_window_closed_or_restored(float), []);
        assert!(!presenters.presents(&identity, display.snapshot(), Some("alpha"), Presenter::Window(float), "float"));
        if fresh {
            let replacement = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
            assert_ne!(replacement, float);
        }
    }
}

#[test]
fn close_and_restore_remove_only_the_named_token_once() {
    let identity = identity();
    let display = displayed();
    let mut presenters = Presenters::default();
    let old = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
    assert_eq!(presenters.on_window_closed_or_restored(old), [old]);
    assert_eq!(presenters.on_window_closed_or_restored(old), []);
    assert!(presenters.presents(&identity, display.snapshot(), Some("alpha"), Presenter::Main, "float"));
    let current = presenters.assign(layer(), identity.clone(), display.snapshot()).unwrap();
    assert_ne!(current, old);
    assert_eq!(presenters.on_window_closed_or_restored(old), []);
    assert!(presenters.presents(&identity, display.snapshot(), None, Presenter::Window(current), "float"));
}

#[test]
fn identity_fences_id_reuse_but_accepts_equivalent_endpoints() {
    let mut display = displayed();
    let mut presenters = Presenters::default();
    let identity = identity();
    let token = presenters.assign(layer(), identity, display.snapshot()).unwrap();
    let child = Presenter::Window(token);
    let alias = Identity::new(1, "unix:///fixture.sock", "shown");
    assert!(presenters.presents(&alias, display.snapshot(), None, child, "float"));
    for different in [
        Identity::new(2, "/fixture.sock", "shown"),
        Identity::new(1, "/replacement.sock", "shown"),
        Identity::new(1, "/fixture.sock", "destination"),
    ] {
        assert!(!presenters.presents(&different, display.snapshot(), None, child, "float"));
    }
    let replacement = Identity::new(2, "/fixture.sock", "shown");
    assert_eq!(admit(&mut display, &mut presenters, &replacement, view()), Some(vec![token]));
}
