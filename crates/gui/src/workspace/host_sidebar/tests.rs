//! Host sidebar and picker regression tests. Workspace transfer tests also use the shared fold fixture here.

use super::{
    Arc, HostSidebar, HostSnapshot, HostState, HostStatus, NARROW_WIDTH, RemoteHost, SessionEntry, SessionTabsState,
    control, listed_sidebar_hosts, narrow_sidebar_step, observed_host_note, observed_picker_state, observed_tab_name,
    observed_tab_status,
};
use crate::{
    activity::TabStatusMark as Mark,
    attention::{Store, TabFlags},
    settings::Settings,
};
use serde_json::json;

fn remote(id: &str, address: &str) -> RemoteHost {
    RemoteHost {
        id: id.into(),
        name: id.into(),
        address: address.into(),
        icon: crate::settings::HostIcon::Globe,
        paused: false,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    }
}

pub(in crate::workspace) fn seed_fold_workspace(ws: &mut super::Workspace, builder: &str) {
    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
    crate::workspace::tests::show_test_session(ws, "same");
    let session = |id: &str, name: &str| SessionEntry { id: id.into(), label: name.into() };
    ws.sessions.entries = vec![session("same", "bench"), session("spare", "spare")];
    ws.settings.remote_hosts = vec![remote("builder", builder), remote("unknown", "unix:///unknown.sock")];
    ws.host_sidebar.listed = super::ordered_hosts(&ws.local_server, ws.endpoint(), &ws.settings.remote_hosts);
    let (_, active_window_id, tabs) = crate::sidebar::parse_view_tabs(&json!({
        "windows": [{"window_id": "w", "label": "terminal"}]
    }));
    ws.host_sidebar.cache.seed(
        &rex_core::server::canonical_address(builder),
        HostSnapshot {
            status: HostStatus::Offline(control::ProbeError::TimedOut),
            sessions: vec![session("same", "compile"), session("logs", "logs")],
            tabs: ["same", "logs"]
                .into_iter()
                .map(|id| {
                    (
                        id.into(),
                        SessionTabsState::Loaded {
                            revision: 1,
                            active_window_id: active_window_id.clone(),
                            tabs: tabs.clone(),
                        },
                    )
                })
                .collect(),
            ..HostSnapshot::default()
        },
    );
}

pub(in crate::workspace) fn seed_test_observed_view(
    ws: &mut super::Workspace,
    canonical: &str,
    session: &str,
    view: &serde_json::Value,
) {
    let (revision, active_window_id, tabs) = crate::sidebar::parse_view_tabs(view);
    ws.host_sidebar.cache.seed(
        canonical,
        HostSnapshot {
            sessions: vec![SessionEntry { id: session.into(), label: "Preview".into() }],
            tabs: [(session.to_owned(), SessionTabsState::Loaded { revision, active_window_id, tabs })].into(),
            ..Default::default()
        },
    );
}

pub(crate) fn seed_reconnecting_host(ws: &mut super::Workspace, id: &str, address: &str) {
    ws.settings.remote_hosts = vec![remote(id, address)];
    ws.host_sidebar.listed = super::ordered_hosts(&ws.local_server, ws.endpoint(), &ws.settings.remote_hosts);
    ws.host_sidebar.cache.seed(
        &rex_core::server::canonical_address(address),
        HostSnapshot { status: HostStatus::Reconnecting(control::ProbeError::TimedOut), ..HostSnapshot::default() },
    );
    let shown = ws.sidebar_watched_canonicals();
    ws.host_sidebar.configuration = Some((ws.sidebar_observers_eligible(), ws.settings.remote_hosts.clone(), shown));
}

fn with_fold_workspace(
    name: &str,
    test: impl FnOnce(&mut super::Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<super::Workspace>) + 'static,
) {
    super::super::tests::with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                seed_fold_workspace(ws, "unix:///builder.sock");
                test(ws, window, cx);
            })
            .unwrap();
    });
}

#[test]
fn host_filter_keeps_individual_choices_open_and_tracks_the_selected_host() {
    use crate::contextmenu::Entry;
    use gpui_kit::{KeyDownEvent, Keystroke};

    with_fold_workspace("host_filter_keeps_individual_choices_open_and_tracks_the_selected_host", |ws, window, cx| {
        let key = |name| KeyDownEvent {
            keystroke: Keystroke::parse(name).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        ws.sidebar_window_visible = false;
        ws.open_sidebar_host_filter_menu(Default::default(), window, cx);
        ws.sidebar_state.set_filter_query("compile".into());
        ws.sidebar_filter_key(&key("end"), window, cx);
        let selected = |ws: &super::Workspace| {
            let menu = ws.surface.menu.as_ref().unwrap();
            let Entry::Item(item) = &menu.entries[menu.selected.unwrap()] else { panic!() };
            (item.label.clone(), item.checked)
        };
        let (label, checked) = selected(ws);
        assert!(checked);
        ws.settings.remote_hosts.reverse();
        ws.reconcile_sidebar_hosts();
        ws.sidebar_filter_key(&key("space"), window, cx);
        assert!(ws.host_filter_menu);
        assert_eq!(selected(ws), (label.clone(), false));
        assert_eq!(ws.surface.menu.as_ref().unwrap().entries, ws.sidebar_host_filter_rows());
        ws.sidebar_filter_key(&key("enter"), window, cx);
        assert!(ws.host_filter_menu);
        assert_eq!(selected(ws), (label, true));
        assert!(ws.sidebar_state.host_filter().is_all());
        assert_eq!(ws.sidebar_state.filter_query(), "compile");
        ws.sidebar_filter_key(&key("escape"), window, cx);
        assert!(!ws.host_filter_menu);
        assert_eq!(ws.sidebar_state.filter_query(), "compile");
    });
}

#[test]
fn shortcut_heading_accepts_only_the_sidebar_number_after_the_safe_name() {
    with_fold_workspace("shortcut_heading_accepts_only_the_sidebar_number_after_the_safe_name", |ws, _, _| {
        let safe = ws.startup_host_name();
        let index = ws.host_sidebar.listed.iter().position(|h| h.is_current).unwrap();
        ws.host_sidebar.listed[index].name = format!("{safe} (2)");
        assert_eq!(ws.numbered_host_name(), format!("{safe} (2)"));
        ws.host_sidebar.listed[index].name = format!("{safe} (unix:///lab/server.sock)");
        assert_eq!(ws.numbered_host_name(), safe);
    });
}

#[test]
fn cycle_wraps_once_by_host_and_session_even_when_names_and_ids_repeat() {
    with_fold_workspace("cycle_wraps_once_by_host_and_session_even_when_names_and_ids_repeat", |ws, _, _| {
        use super::cycle_target;

        ws.sessions.entries[0].label = "compile".into();
        let mut rows: Vec<_> = ws.visible_sidebar_sessions().collect();
        let ids: Vec<_> = rows.iter().map(|(h, id)| (h.is_local, id.as_str())).collect();
        assert_eq!(ids, [(true, "same"), (true, "spare"), (false, "same"), (false, "logs")]);
        assert!(cycle_target(&[], "same", true).is_none());
        assert!(cycle_target(&rows[..1], "same", false).is_none());
        for (i, forward) in [(0, true), (3, false)] {
            let (host, id) = cycle_target(&rows, "hidden", forward).unwrap();
            assert_eq!((&host.canonical, &id), (&rows[i].0.canonical, &rows[i].1));
        }
        for forward in [true, false] {
            let mut shown = "same".to_owned();
            let mut visited = Vec::new();
            for _ in 0..rows.len() {
                let (host, id) = cycle_target(&rows, &shown, forward).unwrap();
                visited.push((host.is_local, id.clone()));
                for (row_host, _) in &mut rows {
                    row_host.is_current = row_host.canonical == host.canonical;
                }
                shown = id;
            }
            let expected = if forward {
                [(true, "spare"), (false, "same"), (false, "logs"), (true, "same")]
            } else {
                [(false, "logs"), (false, "same"), (true, "spare"), (true, "same")]
            };
            assert_eq!(visited, expected.map(|(local, id)| (local, id.to_owned())));
        }
    });
}

#[test]
fn cycle_skips_cached_offline_paused_hidden_and_leaving_rows_without_dialing() {
    with_fold_workspace("cycle_skips_cached_offline_paused_hidden_and_leaving_rows_without_dialing", |ws, _, _| {
        ws.sidebar_open = true;
        ws.sidebar_window_visible = true;
        assert!(!ws.cycles_visible_sessions());
        ws.settings.cycle_visible_sessions = true;
        assert!(ws.cycles_visible_sessions());
        let host = ws.host_sidebar.listed[1].canonical.clone();
        let local = ws.host_sidebar.listed[0].canonical.clone();
        ws.leaving.push((0, SessionEntry { id: "closing".into(), label: "closing".into() }));
        assert_eq!(ws.visible_sidebar_sessions().count(), 4);
        let fresh = |ws: &mut super::Workspace| {
            assert!(ws.sessions.load(ws.sessions.entries.clone(), 1, ws.sessions.epoch()));
        };
        fresh(ws);
        assert_eq!(ws.cycle_rows().len(), 2);
        ws.sessions.reset();
        assert_eq!(ws.visible_sidebar_sessions().count(), 4, "cached rows remain on screen");
        assert!(ws.cycle_rows().is_empty(), "do not select stale sessions during recovery");
        fresh(ws);
        ws.sidebar_state.collapse("spare");
        assert_eq!(ws.cycle_rows().len(), 2, "the session label remains visible");
        ws.sidebar_state.toggle_host_collapsed(&host);
        assert_eq!(ws.visible_sidebar_sessions().count(), 2);
        ws.sidebar_state.toggle_host_collapsed(&host);
        ws.sidebar_state.set_host_filter(crate::sidebar::HostFilter::Only(Default::default()));
        assert_eq!(ws.visible_sidebar_sessions().count(), 2);
        ws.sidebar_state.set_host_filter(crate::sidebar::HostFilter::All);
        ws.settings.remote_hosts[0].paused = true;
        ws.sidebar_state.toggle_host_collapsed(&local);
        assert!(ws.cycle_rows().is_empty());
        assert!(!ws.sidebar_host_watched(&host));
        assert!(ws.switches.host.is_none());
        ws.sidebar_open = false;
        assert!(!ws.cycles_visible_sessions());
    });
}

#[test]
fn observer_receipt_records_only_the_selected_subscription_and_revokes_it_when_hidden() {
    use crate::{
        sidebar::HostFilter,
        sidebar_hosts::{RetryDelay, SidebarHostUpdate},
        workspace::{AttemptKey, ReceiptTransition},
    };

    with_fold_workspace(
        "observer_receipt_records_only_the_selected_subscription_and_revokes_it_when_hidden",
        |ws, window, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            ws.rt = rt.handle().clone();
            ws.sidebar_open = true;
            ws.sidebar_window_visible = true;
            ws.reconcile_sidebar_hosts();
            let (builder, _, _) = ws.receipt_observers().find(|(_, name, _)| *name == "builder").unwrap();
            let (other, _, _) = ws.receipt_observers().find(|(_, name, _)| *name == "unknown").unwrap();
            let update = |host, id, status, delay| SidebarHostUpdate::fixture(host, id, status, delay);

            let destination = ws.receipt_destination(window.window_handle().window_id(), cx.entity_id());
            ws.start_receipt(destination, cx).unwrap();
            ws.apply_sidebar_host_update(update("/builder.sock", builder, HostStatus::Connected, None), cx);
            assert_eq!(ws.copy_receipt().unwrap(), "receipt v1\nW1 H1\n0 connecting\n");

            ws.start_observer_receipt(destination, builder, cx).unwrap();
            ws.connection_receipt.observe(ReceiptTransition::Disconnected, cx);
            ws.connection_receipt.start_attempt(AttemptKey::Startup(1));
            let offline = HostStatus::Offline(control::ProbeError::TimedOut);
            ws.apply_sidebar_host_update(update("/unknown.sock", other, offline, Some(RetryDelay::Seconds240)), cx);
            ws.apply_sidebar_host_update(update("/builder.sock", builder, offline, Some(RetryDelay::Seconds60)), cx);
            ws.apply_sidebar_host_update(update("/builder.sock", builder, offline, Some(RetryDelay::Seconds60)), cx);
            ws.apply_sidebar_host_update(update("/builder.sock", builder, HostStatus::Connected, None), cx);
            let text = ws.copy_receipt().unwrap();
            assert_eq!(
                text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect::<Vec<_>>(),
                ["observer connected", "observer offline/backoff, retry scheduled 60 s", "observer connected"]
            );

            ws.set_sidebar_host_filter(HostFilter::Only(Default::default()), cx);
            assert!(ws.copy_receipt().is_none());
            ws.set_sidebar_host_filter(HostFilter::All, cx);
            let (replacement, _, _) = ws.receipt_observers().find(|(_, name, _)| *name == "builder").unwrap();
            assert_ne!(builder, replacement);
            assert!(ws.start_observer_receipt(destination, builder, cx).is_err());
            assert!(ws.copy_receipt().is_none());
            ws.start_observer_receipt(destination, replacement, cx).unwrap();
            assert!(!ws.apply_sidebar_host_update(update("/builder.sock", builder, offline, None), cx));
            assert_eq!(ws.copy_receipt().unwrap(), "receipt v1\nW1 H1\n0 observer not connected\n");
            ws.settings.remote_hosts.retain(|host| host.name != "builder");
            ws.reconcile_sidebar_hosts();
            assert!(ws.copy_receipt().is_none());
        },
    );
}

#[test]
fn quick_role_retires_sidebar_observers_and_their_receipt() {
    with_fold_workspace("quick_role_retires_sidebar_observers_and_their_receipt", |ws, window, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        ws.rt = rt.handle().clone();
        ws.sidebar_open = true;
        ws.sidebar_window_visible = true;
        ws.reconcile_sidebar_hosts();
        let (observer, _, _) = ws.receipt_observers().find(|(_, name, _)| *name == "builder").unwrap();
        let canonical = rex_core::server::canonical_address("unix:///builder.sock");
        assert!(ws.sidebar_host_watched(&canonical));
        let destination = ws.receipt_destination(window.window_handle().window_id(), cx.entity_id());
        ws.start_observer_receipt(destination, observer, cx).unwrap();
        assert!(ws.copy_receipt().is_some());

        ws.role = super::super::WorkspaceRole::Quick;
        assert!(ws.receipt_observers().next().is_none());
        ws.reconcile_sidebar_hosts();
        assert!(!ws.sidebar_host_watched(&canonical));
        assert!(ws.copy_receipt().is_none());
        for visible in [false, true] {
            ws.sidebar_window_visible = visible;
            ws.reconcile_sidebar_hosts();
            assert!(!ws.sidebar_host_watched(&canonical));
            assert!(ws.receipt_observers().next().is_none());
        }
        assert!(ws.sidebar_open);
        assert!(ws.settings.toolbar_layout.has_sidebar());
    });
}

#[test]
fn quick_receives_saved_sidebar_settings_without_starting_observers() {
    use crate::{
        settings::ToolbarLayout,
        workspace::tests::{open_test_workspace, with_test_clipboard_workspace},
    };

    with_test_clipboard_workspace(
        module_path!(),
        "quick_receives_saved_sidebar_settings_without_starting_observers",
        |ordinary, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let quick = app.update(|cx| {
                let quick = open_test_workspace(rt.handle(), cx);
                quick
                    .update(cx, |ws, _, _| {
                        ws.role = super::super::WorkspaceRole::Quick;
                        ws.sidebar_open = true;
                        ws.sidebar_window_visible = true;
                    })
                    .unwrap();
                quick
            });
            for layout in [ToolbarLayout::Left, ToolbarLayout::Above, ToolbarLayout::Right] {
                app.update(|cx| {
                    ordinary
                        .update(cx, |ws, window, cx| {
                            ws.rt = rt.handle().clone();
                            ws.sidebar_open = true;
                            ws.sidebar_window_visible = true;
                            ws.settings.toolbar_layout = layout;
                            ws.settings.remote_hosts = vec![remote("builder", "unix:///builder.sock")];
                            if layout == ToolbarLayout::Right {
                                ws.settings.remote_hosts.push(remote("logs", "unix:///logs.sock"));
                            }
                            ws.reconcile_sidebar_hosts();
                            ws.save_settings(window, cx);
                        })
                        .unwrap();
                });
                app.run_until_parked();
                app.update(|cx| {
                    let expected = ordinary.read(cx).unwrap().settings.clone();
                    let canonical = rex_core::server::canonical_address("unix:///builder.sock");
                    assert_eq!(ordinary.read(cx).unwrap().sidebar_host_watched(&canonical), layout.has_sidebar());
                    quick
                        .update(cx, |ws, _, _| {
                            assert!(ws.is_quick_terminal());
                            assert_eq!(ws.settings, expected);
                            assert_eq!(ws.settings_base, expected);
                            assert!(ws.sidebar_open);
                            for visible in [false, true] {
                                ws.sidebar_window_visible = visible;
                                ws.reconcile_sidebar_hosts();
                                assert!(ws.receipt_observers().next().is_none());
                                assert!(
                                    ws.sidebar_hosts().iter().all(|host| !ws.sidebar_host_watched(&host.canonical))
                                );
                            }
                        })
                        .unwrap();
                });
            }
        },
    );
}

#[test]
fn fresh_selection_waits_for_an_earlier_hosts_first_list_on_reconnect() {
    check_first_inventory_reveal("fresh_selection_waits_for_an_earlier_hosts_first_list_on_reconnect", true);
}

#[test]
fn earlier_host_recovery_does_not_restart_a_settled_reveal() {
    check_first_inventory_reveal("earlier_host_recovery_does_not_restart_a_settled_reveal", false);
}

fn check_first_inventory_reveal(name: &str, fresh_selection: bool) {
    use super::super::tests::{install_test_switch, test_workspace_root_at};
    use crate::{motion::Style, sidebar_hosts::SidebarHostUpdate};
    use gpui_kit::{App, AppContext, WindowOptions, px, size};

    super::super::tests::with_test_workspace_using(module_path!(), name, true, move |original, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let local = original.read(cx).unwrap().endpoint().to_owned();
        let workspace = cx
            .open_window_sync(WindowOptions::default(), |window, cx| {
                cx.new(|cx| {
                    let mut ws = test_workspace_root_at(rt.handle(), "unix:///later-reveal-fixture.sock", window, cx);
                    ws.local_server = local;
                    // This fixture paints an attached sidebar without starting RPCs for the shown host.
                    crate::workspace::tests::mark_test_attached(&mut ws);
                    ws
                })
            })
            .unwrap();
        let draw = |cx: &mut App| {
            cx.update_window(workspace.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
        };
        cx.update_window(workspace.into(), |_, window, cx| {
            window.resize(size(px(1280.), px(800.)));
            window.bounds_changed(cx);
        })
        .unwrap();
        let (earlier, observer, scroll) = workspace
            .update(cx, |ws, _, cx| {
                ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                ws.settings.remote_hosts = vec![remote("later", ws.endpoint())];
                ws.motion = Style::Off;
                ws.sidebar_open = true;
                ws.sidebar_window_visible = true;
                assert!(install_test_switch(ws, "shown", serde_json::Value::Null, cx));
                ws.sessions.load(
                    vec![SessionEntry { id: "shown".into(), label: "Shown".into() }],
                    0,
                    ws.sessions.epoch(),
                );
                ws.reconcile_sidebar_hosts();
                let earlier = ws.sidebar_hosts().into_iter().next().unwrap();
                assert!(earlier.is_local && !earlier.is_current);
                let (observer, _, _) = ws.receipt_observers().next().unwrap();
                (earlier.canonical, observer, ws.sidebar_scroll.clone())
            })
            .unwrap();
        let show = |cx: &mut App, active, revision| {
            let windows: Vec<_> = (0..32).map(|n| json!({"window_id": format!("shown-{n}")})).collect();
            workspace
                .update(cx, |ws, _, _| {
                    ws.on_view(json!({"session_id": "shown", "active_window_id": format!("shown-{active}"),
                        "windows": windows, "revision": revision}));
                })
                .unwrap();
            draw(cx);
        };
        let deliver =
            |cx: &mut App, snapshot| {
                workspace
                    .update(cx, |ws, _, cx| {
                        assert!(ws.apply_sidebar_host_update(
                            SidebarHostUpdate::with_snapshot(&earlier, observer, snapshot),
                            cx
                        ));
                    })
                    .unwrap();
            };
        let failure = HostStatus::Reconnecting(control::ProbeError::Unavailable);
        deliver(cx, HostSnapshot { status: failure, ..Default::default() });
        show(cx, if fresh_selection { 0 } else { 31 }, 1);
        draw(cx);
        draw(cx);
        assert!(!workspace.read(cx).unwrap().sidebar_reveal_pending);

        // The handshake succeeded but the first inventory has not answered yet.
        deliver(cx, HostSnapshot { status: failure, awaiting_first_list: true, ..Default::default() });
        if fresh_selection {
            show(cx, 31, 2);
        }
        // The highlight, two host headers, host gap and shown session header precede the tabs.
        let last_slot = 5 + 31;
        let visible = |slot| {
            let row = scroll.bounds_for_item(slot).expect("selected row laid out");
            let viewport = scroll.bounds();
            let offset = scroll.offset().y;
            viewport.top() <= row.top() + offset && row.bottom() + offset <= viewport.bottom()
        };
        draw(cx);
        let before = scroll.offset();
        assert!(visible(last_slot));
        draw(cx);
        assert_eq!(scroll.offset(), before);
        assert!(visible(last_slot));

        let upper_windows: Vec<_> = (0..40).map(|n| json!({"window_id": format!("upper-{n}")})).collect();
        let (revision, active_window_id, tabs) = crate::sidebar::parse_view_tabs(&json!({"windows": upper_windows}));
        deliver(
            cx,
            HostSnapshot {
                status: HostStatus::Connected,
                has_list: true,
                sessions: vec![SessionEntry { id: "upper".into(), label: "Upper".into() }],
                tabs: [("upper".into(), SessionTabsState::Loaded { revision, active_window_id, tabs })].into(),
                ..Default::default()
            },
        );
        draw(cx);
        draw(cx);
        assert_eq!(visible(last_slot + 41), fresh_selection, "only a fresh selection owns the reveal");
        assert_eq!(scroll.offset() != before, fresh_selection);
    });
}

#[test]
fn tab_numbers_only_announce_the_current_sessions_unfiltered_positions() {
    use crate::workspace::tests::{show_test_snapshot, with_test_native_input_workspace};
    use gpui_kit::{px, size};

    with_test_native_input_workspace(
        module_path!(),
        "tab_numbers_only_announce_the_current_sessions_unfiltered_positions",
        |workspace, cx| {
            cx.simulate_resize(size(px(920.), px(740.)));
            cx.simulate_accessibility_activation();
            workspace
                .update(cx, |ws, _, cx| {
                    seed_fold_workspace(ws, "unix:///builder.sock");
                    ws.motion = crate::motion::Style::Off;
                    ws.sidebar_open = true;
                    ws.settings.show_tab_numbers = true;
                    show_test_snapshot(
                        ws,
                        json!({"session_id":"same", "active_window_id":"w", "windows":[
                            {"window_id":"first","label":"skip"}, {"window_id":"w","label":"terminal"}
                        ]}),
                    );
                    ws.sidebar_state.apply_view_result(
                        ws.sidebar_state.epoch(),
                        "spare",
                        false,
                        Ok(&json!({
                            "revision":1,"windows":[{"window_id":"w","label":"terminal"}]
                        })),
                    );
                    ws.sidebar_state.set_filter_query("terminal".into());
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                let names = tree["nodes"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|node| &node["aria"])
                    .filter(|node| node["label"] == "terminal")
                    .collect::<Vec<_>>();
                assert_eq!(names.len(), 4, "{names:?}");
                let numbered = names.iter().filter(|node| !node["position_in_set"].is_null()).collect::<Vec<_>>();
                assert_eq!(numbered.len(), 1, "{names:?}");
                assert_eq!(numbered[0]["position_in_set"], 2);
                assert_eq!(numbered[0]["size_of_set"], 2);
            });
        },
    );
}

#[test]
fn anything_finds_a_tab_already_observed_by_the_sidebar() {
    with_fold_workspace("anything_finds_a_tab_already_observed_by_the_sidebar", |ws, _, _| {
        let items = crate::anything::items(ws, false);
        let matches = crate::anything::rank("builder compile terminal", items.iter().map(|i| i.place.as_deref()));
        assert_eq!(matches.len(), 1, "the sidebar already knows the builder's compile tab");
        let tab = &items[matches[0].0];
        assert_eq!(tab.title, "terminal");
        assert_eq!(tab.sub.as_deref(), Some("builder · Last seen · Tab 1 · compile"));
        assert!(
            items
                .iter()
                .any(|i| i.title == "compile" && i.sub.as_deref() == Some("builder · Last seen · Session · 1 tab"))
        );
        assert!(!items.iter().any(|i| i.sub.as_deref().is_some_and(|s| s.contains("unknown"))));
        assert!(!ws.sidebar_host_watched("/builder.sock"), "search does not wake a hidden observer");
    });
}

#[test]
fn anything_keeps_the_exact_host_after_reorder_and_refuses_a_removed_result() {
    use crate::palette::{Action, Mode, PendingAction};

    with_fold_workspace(
        "anything_keeps_the_exact_host_after_reorder_and_refuses_a_removed_result",
        |ws, window, cx| {
            let second = &mut ws.settings.remote_hosts[1];
            second.name = "builder".into();
            let snapshot = ws.host_sidebar.cache.get("/builder.sock").unwrap().clone();
            ws.host_sidebar.cache.seed("/unknown.sock", HostSnapshot { status: HostStatus::Connected, ..snapshot });
            ws.host_sidebar.listed = super::ordered_hosts(&ws.local_server, ws.endpoint(), &ws.settings.remote_hosts);
            // The live host can have those same IDs too, but must not see either action.
            ws.on_view(json!({"windows": [{"window_id": "w", "label": "terminal"}]}));

            let exact =
                Action::GoObserved { host: "/unknown.sock".into(), session: "same".into(), tab: Some("w".into()) };
            let items = crate::anything::items(ws, false);
            let matches =
                crate::anything::rank("builder (2) compile terminal", items.iter().map(|i| i.place.as_deref()));
            assert_eq!(matches.len(), 1);
            assert_eq!(items[matches[0].0].action, exact);
            assert_eq!(items[matches[0].0].sub.as_deref(), Some("builder (2) · Last seen · Tab 1 · compile"));

            ws.open_palette(Mode::Anything, window, cx);
            let p = ws.palette.as_mut().unwrap();
            p.input.update(cx, |i, cx| i.set_value("builder compile terminal", window, cx));
            p.refilter(cx);
            p.move_selection(1);
            assert_eq!(p.chosen(), Some(exact.clone()));
            ws.host_sidebar.listed.swap(1, 2);
            ws.palette.as_mut().unwrap().stale = true;
            ws.palette_accept(window, cx);
            assert!(matches!(ws.pending_action.take(), Some(PendingAction::Run(action)) if action == exact));
            assert_eq!(ws.observed_place_host("/unknown.sock", "same", Some("w")).unwrap().name, "builder (2)");
            assert!(ws.observed_place_host("/unknown.sock", "same", Some("missing")).is_none());

            ws.settings.remote_hosts[1].paused = true;
            assert!(ws.observed_place_host("/unknown.sock", "same", Some("w")).is_none());
            ws.palette.as_mut().unwrap().stale = true;
            ws.palette_accept(window, cx);
            assert!(ws.pending_action.is_none(), "Enter must not choose the other builder");
            let p = ws.palette.as_mut().unwrap();
            assert!(p.chosen().is_none());
            p.move_selection(1);
            assert_eq!(
                p.chosen(),
                Some(Action::GoObserved {
                    host: "/builder.sock".into(),
                    session: "same".into(),
                    tab: Some("w".into())
                })
            );

            p.input.update(cx, |i, cx| i.set_value("terminal", window, cx));
            p.refilter(cx);
            let local = Action::Go("same".into(), crate::anything::Aim::Tab("w".into()));
            assert_eq!(p.chosen(), Some(local.clone()));
            p.move_selection(1);
            assert!(matches!(p.chosen(), Some(Action::GoObserved { host, .. }) if host == "/builder.sock"));
            ws.settings.remote_hosts.remove(0);
            assert!(ws.observed_place_host("/builder.sock", "same", Some("w")).is_none());
            ws.palette.as_mut().unwrap().stale = true;
            ws.palette_accept(window, cx);
            assert!(ws.pending_action.is_none(), "Enter must not choose the local tab with the same ID");
            let p = ws.palette.as_mut().unwrap();
            p.move_selection(1);
            assert_eq!(p.chosen(), Some(local));
        },
    );
}

#[test]
fn anything_selects_the_first_match_when_the_query_had_none() {
    use crate::palette::{Action, Mode, PendingAction};

    with_fold_workspace("anything_selects_the_first_match_when_the_query_had_none", |ws, window, cx| {
        let snapshot = ws.host_sidebar.cache.take("/builder.sock").unwrap();
        ws.open_palette(Mode::Anything, window, cx);
        let p = ws.palette.as_mut().unwrap();
        p.input.update(cx, |i, cx| i.set_value("builder compile terminal", window, cx));
        p.refilter(cx);
        assert!(p.chosen().is_none());
        ws.host_sidebar.cache.seed("/builder.sock", snapshot);
        ws.palette.as_mut().unwrap().stale = true;
        ws.palette_accept(window, cx);
        assert!(matches!(ws.pending_action.take(), Some(PendingAction::Run(Action::GoObserved { host, session, tab }))
            if host == "/builder.sock" && session == "same" && tab.as_deref() == Some("w")));
    });
}

#[test]
fn anything_search_is_passive_and_only_selection_preflights_a_stale_tab() {
    use super::super::{
        Msg,
        tests::{
            accept_test_peer,
            drag_resize::{reply, request, request_method},
            with_test_clipboard_workspace,
        },
    };
    use crate::palette::{Action, Mode};
    use futures::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio::{net::TcpListener, sync::mpsc, time::timeout};
    use tokio_tungstenite::tungstenite::Message;

    with_test_clipboard_workspace(
        module_path!(),
        "anything_search_is_passive_and_only_selection_preflights_a_stale_tab",
        |workspace, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
            let address = format!("http://{}", listener.local_addr().unwrap());
            let mut connections = 0;
            let (messages, mut rx) = mpsc::unbounded_channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        seed_fold_workspace(ws, &address);
                        ws.rt = rt.handle().clone();
                        ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                        let mut snapshot = ws.host_sidebar.cache.take(&address).unwrap();
                        snapshot.status = HostStatus::Reconnecting(control::ProbeError::TimedOut);
                        let Some(SessionTabsState::Loaded { tabs, .. }) = snapshot.tabs.get_mut("same") else {
                            unreachable!()
                        };
                        let (_, _, mut other) =
                            crate::sidebar::parse_view_tabs(&json!({"windows":[{"window_id":"keep", "label":"Desk"}]}));
                        tabs.append(&mut other);
                        ws.host_sidebar.cache.seed(&address, snapshot);
                        ws.open_palette(Mode::Anything, window, cx);
                    })
                    .unwrap()
            });
            app.run_until_parked();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        let p = ws.palette.as_mut().unwrap();
                        p.stale = true;
                        p.input.update(cx, |i, cx| i.replace_all("builder compile terminal", window, cx));
                        cx.notify();
                    })
                    .unwrap()
            });
            app.run_until_parked();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        let p = ws.palette.as_mut().unwrap();
                        p.stale = true;
                        cx.notify();
                    })
                    .unwrap()
            });
            app.run_until_parked();
            if rt.block_on(async { timeout(Duration::from_millis(100), listener.accept()).await }).is_ok() {
                connections += 1;
            }
            assert_eq!(connections, 0, "opening, typing and painting must not dial the hidden host");

            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        let p = ws.palette.as_ref().unwrap();
                        assert!(!p.stale, "the palette was repainted");
                        assert!(matches!(p.chosen(), Some(Action::GoObserved { host, session, tab })
                if host == address && session == "same" && tab.as_deref() == Some("w")));
                        assert_eq!(ws.anything_hosts().next().unwrap().2, Some("Last seen"));
                        ws.msg_tx = messages;
                        ws.palette_accept(window, cx);
                        ws.run_pending(window, cx);
                        assert!(ws.switches.host.is_some());
                    })
                    .unwrap()
            });

            let failure = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            connections += 1;
            let bootstrap = request_method(&mut peer, "session.bootstrap").await;
            reply(&mut peer, bootstrap["id"].clone(), json!({"attach_all":{"sessions":[{"session_id":"same", "label":"compile"}]}})).await;
            let exact = json!({"session_id":"same"});
            let id = request(&mut peer, "session.attach", exact.clone()).await;
            let view = json!({"session_id":"same", "revision":2, "windows":[{"window_id":"keep"}], "active_window_id":"keep"});
            reply(&mut peer, id, json!({"view":view})).await;
            let id = request(&mut peer, "session.focus_window", json!({"session_id":"same", "window_id":"w"})).await;
            peer.send(Message::text(json!({"type":"response", "id":id, "seq":3, "error":{"code":"not_found", "message":"gone"}}).to_string())).await.unwrap();
            let id = request(&mut peer, "session.view", exact).await;
            reply(&mut peer, id, view).await;
            assert!(matches!(timeout(Duration::from_secs(2), peer.next()).await.unwrap(), Some(Ok(Message::Close(_)))));
            timeout(Duration::from_secs(2), async {
                loop {
                    let msg = rx.recv().await.unwrap();
                    if matches!(msg, Msg::HostSwitchFailed { .. } | Msg::HostSwitchReady { .. }) {
                        break msg;
                    }
                }
            }).await.unwrap()
        });
            assert!(matches!(
                failure,
                Msg::HostSwitchFailed { error: rex_core::session::HostSwitchError::TabGone { revision: 2 }, .. }
            ));
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.on_msg(failure, cx);
                        assert_eq!(ws.endpoint(), ws.local_server);
                        assert_eq!(ws.shown_id(), "same");
                        let toast = ws.toast.as_ref().unwrap();
                        assert_eq!(toast.text.as_ref(), "That tab on builder has closed or moved.");
                        assert!(ws.observed_place_host(&address, "same", Some("w")).is_none());
                        assert!(ws.observed_place_host(&address, "same", Some("keep")).is_some());
                        assert!(ws.observed_place_host(&address, "logs", Some("w")).is_some());
                        ws.open_palette(Mode::Anything, window, cx);
                        let p = ws.palette.as_mut().unwrap();
                        p.input.update(cx, |i, cx| i.replace_all("builder compile terminal", window, cx));
                    })
                    .unwrap()
            });
            app.run_until_parked();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        assert!(ws.palette.as_ref().unwrap().chosen().is_none());
                    })
                    .unwrap()
            });
            if rt.block_on(async { timeout(Duration::from_millis(100), listener.accept()).await }).is_ok() {
                connections += 1;
            }
            assert_eq!(connections, 1, "only the explicit selection may connect");
        },
    );
}

#[test]
fn collapse_other_sessions_folds_known_sessions_across_hosts() {
    with_fold_workspace("collapse_other_sessions_folds_known_sessions_across_hosts", |ws, _, cx| {
        use crate::{
            motion::{SIDEBAR_SHOW, Spring, Style},
            workspace::Command,
        };

        let hosts = ws.sidebar_hosts();
        let [current, builder, unknown] = hosts.as_slice() else { panic!("expected three hosts") };
        assert!(current.is_current);
        assert_ne!(current.canonical, builder.canonical);
        assert_ne!(builder.address, builder.canonical);
        ws.motion = Style::Natural;
        ws.sidebar = Spring::new(200.0, SIDEBAR_SHOW);
        ws.sidebar_state.collapse("same");
        ws.sidebar_state.toggle_host_collapsed(&builder.canonical);
        ws.sidebar_state.set_filter_query("compile".into());
        let inputs = ws.host_sidebar_session_inputs(builder);
        let matching =
            |ws: &super::Workspace| ws.sidebar_state.build_tree_for(&inputs, ws.host_sidebar_state(builder)).navigable;
        assert_eq!(matching(ws), [("same".to_owned(), "w".to_owned())]);

        ws.command(Command::CollapseOtherSessions, cx);
        assert!(!ws.sidebar_state.is_collapsed("same"));
        assert!(ws.sidebar_state.is_collapsed("spare"));
        let state = ws.host_sidebar_state(builder).expect("cached host should have fold state");
        assert!(state.is_collapsed("same"));
        assert!(state.is_collapsed("logs"));
        assert!(ws.host_sidebar_state(unknown).is_none());
        let key = super::session_fold_key(Some(&builder.canonical), "same");
        assert_eq!(ws.session_folds[&key].1.target(), 0.0);
        assert_eq!(ws.sidebar_state.filter_query(), "compile");
        assert!(ws.sidebar_state.is_host_collapsed(&builder.canonical));
        assert_eq!(matching(ws), [("same".to_owned(), "w".to_owned())]);

        ws.session_folds.clear();
        ws.command(Command::CollapseOtherSessions, cx);
        assert!(ws.session_folds.is_empty(), "a repeated collapse must not animate folded rows");
        assert!(ws.host_sidebar_state(unknown).is_none());
        ws.sidebar_state.clear_filter();
        let tree = ws.sidebar_state.build_tree_for(&inputs, ws.host_sidebar_state(builder));
        assert_eq!(tree.sessions.len(), 2);
        assert!(tree.sessions.iter().all(|session| session.collapsed));
        assert!(tree.navigable.is_empty());
    });
}

#[test]
fn named_collapse_other_sessions_stays_local_and_requires_a_sidebar() {
    with_fold_workspace("named_collapse_other_sessions_stays_local_and_requires_a_sidebar", |ws, _, cx| {
        use crate::{actions::ClientActions, settings::ToolbarLayout, workspace::Command};

        let explicit =
            ClientActions::new().command("session.collapse_others", Some(&json!({"session_id": "spare"}))).unwrap();
        ws.sidebar_state.collapse("spare");
        for layout in [ToolbarLayout::Above, ToolbarLayout::Below] {
            ws.settings.toolbar_layout = layout;
            for cmd in [Command::CollapseOtherSessions, explicit.clone()] {
                ws.command(cmd, cx);
                assert!(ws.sidebar_state.is_collapsed("spare"));
                assert!(!ws.sidebar_state.is_collapsed("same"));
                assert!(ws.host_sidebar.states.is_empty());
            }
        }
        ws.settings.toolbar_layout = ToolbarLayout::Left;
        ws.command(explicit, cx);
        assert!(!ws.sidebar_state.is_collapsed("spare"));
        assert!(ws.sidebar_state.is_collapsed("same"));
        assert!(ws.host_sidebar.states.is_empty());
    });
}

#[test]
fn observed_inputs_are_reused_until_the_settings_or_snapshot_changes() {
    let mut sidebar = HostSidebar::default();
    sidebar.cache.seed("/remote", HostSnapshot::default());
    let empty = sidebar.observed_inputs("/remote", 1, true);
    assert!(Arc::ptr_eq(&empty, &sidebar.observed_inputs("/remote", 1, true)));
    let changed_limit = sidebar.observed_inputs("/remote", 2, true);
    assert!(!Arc::ptr_eq(&empty, &changed_limit));
    let changed_titles = sidebar.observed_inputs("/remote", 2, false);
    assert!(!Arc::ptr_eq(&changed_limit, &changed_titles));
    sidebar.note_sessions("/remote", &[SessionEntry { id: "s".into(), label: "Tests".into() }]);
    let changed_snapshot = sidebar.observed_inputs("/remote", 2, false);
    assert!(!Arc::ptr_eq(&changed_titles, &changed_snapshot));
    assert_eq!(changed_snapshot[0].name, "Tests");
}

#[test]
fn observed_tabs_keep_the_same_names_and_control_pairs_at_handoff() {
    let view = json!({"windows": [
        {"window_id": "w1", "focused_block_id": "b", "layers": [{"blocks": [{"block_id": "b"}]}]},
        {"window_id": "w2", "label": "Editor", "focused_block_id": "c", "layers": [{"blocks": [{"block_id": "c", "label": "pane"}]}]},
        {"window_id": "w3", "focused_block_id": "d", "layers": [{"blocks": [{"block_id": "d", "label": "Build"}]}]},
        {"window_id": "w4", "focused_block_id": "e", "layers": [{"blocks": [{"block_id": "e", "flavor": "example.widget", "label": "Widget"}]}]}
    ]});
    let (_, _, tabs) = crate::sidebar::parse_view_tabs(&view);
    let mut activity = crate::activity::Activity::default();
    assert_eq!(tabs[0].name_after_handoff(0, &activity, true), "Tab 1");
    activity.load_front(
        "s",
        "b",
        &json!({"foreground": {"pid": 7, "name": "bash", "cwd": "/home/lab"}, "home": "/home/lab"}),
        10,
    );
    activity.sample_title("s", "b", &json!({"title": "Shell title", "owner": {"pid": 7, "name": "bash"}}), 11, false);
    activity.sample_title("s", "c", &json!({"title": "Other"}), 11, false);
    activity.sample_title("s", "d", &json!({"title": "Old"}), 11, false);
    activity.carry_mirror_title("s", "b", Some("Delayed mirror".into()));
    for (index, tab) in tabs.iter().enumerate() {
        for (prefer, first) in [(true, "bash ~"), (false, "Shell title")] {
            let expected = [first, "Editor", "Build", "Widget"][index];
            assert_eq!(observed_tab_name(tab, index, &activity, prefer), expected);
            assert_eq!(tab.name_after_handoff(index, &activity, prefer), expected);
        }
    }
    activity.stale();
    assert_eq!(tabs[0].name_after_handoff(0, &activity, false), "Shell title");
    activity.sample_title("s", "b", &json!({"title": ""}), 1, true);
    assert_eq!(tabs[0].name_after_handoff(0, &activity, false), "bash ~");
}

#[test]
fn paused_removed_host_keeps_its_own_list_when_no_other_remote_is_active() {
    let mut remote = RemoteHost {
        id: "other".into(),
        name: "Other".into(),
        address: "/other".into(),
        icon: crate::settings::HostIcon::Globe,
        paused: true,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    };
    let hosts = listed_sidebar_hosts("/local", "/removed", std::slice::from_ref(&remote), true);
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].canonical, "/removed");
    assert!(hosts[0].is_current);

    remote.paused = false;
    let hosts = listed_sidebar_hosts("/local", "/removed", &[remote], true);
    assert_eq!(hosts.iter().map(|h| h.canonical.as_str()).collect::<Vec<_>>(), ["/local", "/other"]);
    assert!(hosts.iter().all(|h| !h.is_current));
}

#[test]
fn offline_headers_do_not_hide_cached_picker_sessions_or_mask_ssh_without_a_forward() {
    let error = control::ProbeError::TimedOut;
    let mut snapshot = HostSnapshot::default();
    for (status, note) in [
        (HostStatus::NotConnected, "Not connected"),
        (HostStatus::Reconnecting(error), "Reconnecting…"),
        (HostStatus::Offline(error), "Offline"),
    ] {
        snapshot.status = status;
        assert_eq!(observed_host_note(&snapshot), Some(note));
        assert_eq!(observed_picker_state(&snapshot, true, false), None);
        assert_eq!(observed_picker_state(&snapshot, true, true), status.probe_error().map(HostState::Failed));
    }
    snapshot.has_list = true;
    assert_eq!(observed_picker_state(&snapshot, true, false), None, "an empty list must not hide SSH Retry");
    snapshot.sessions.push(SessionEntry { id: "s".into(), label: "Tests".into() });
    assert_eq!(
        observed_picker_state(&snapshot, false, false),
        Some(HostState::Loaded { sessions: &snapshot.sessions, refreshing: false })
    );
}

#[test]
fn observed_status_uses_the_listed_hosts_flags_and_seen_times_without_hiding_muted_marks() {
    let flags = TabFlags { unread: true, muted: true };
    let mut local = Store::at(None, "/local");
    local.set_tab("s", "w", flags);
    let view = json!({"windows":[{"window_id":"w", "layers":[{"blocks":[{"block_id":"b"}]}]}]});
    let (_, active_window_id, tabs) = crate::sidebar::parse_view_tabs(&view);
    let mut snapshot = HostSnapshot::default();
    snapshot.tabs.insert("s".into(), SessionTabsState::Loaded { revision: 1, active_window_id, tabs });
    snapshot.activity.load(
        "s",
        "b",
        &json!({"records":[
            {"id":"work", "state":"working", "progress":43},
            {"id":"error", "state":"error", "updated_at":"2026-01-01T00:00:00Z"},
            {"id":"done", "state":"done", "updated_at":"2026-01-01T00:00:00Z"}
        ]}),
    );
    let settings = Settings::default();
    let mut masked = settings.clone();
    masked.error_rule.enabled = false;
    assert_eq!(
        observed_tab_status(&snapshot, "/remote", "s", ("w", 0), &local, &masked).mark,
        Some(Mark::Progress(43))
    );
    masked.working_rule.enabled = false;
    assert_eq!(observed_tab_status(&snapshot, "/remote", "s", ("w", 0), &local, &masked).mark, Some(Mark::Done));
    masked.done_rule.enabled = false;
    assert_eq!(observed_tab_status(&snapshot, "/remote", "s", ("w", 0), &local, &masked).mark, None);
    let status = |snapshot: &HostSnapshot, tab| observed_tab_status(snapshot, "/remote", "s", tab, &local, &settings);
    let local_fallback = status(&snapshot, ("w", 0));
    assert_eq!(local_fallback.mark, Some(Mark::Error));
    assert!(!local_fallback.muted, "matching IDs on another server do not match its flags");
    for tab in [("different-window", 0), ("w", 1)] {
        assert_eq!(status(&snapshot, tab).mark, None);
    }

    let mut remote = Store::at(None, "/remote");
    remote.set_tab("s", "w", flags);
    snapshot.attention = Some(Arc::new(remote));
    let muted_status = status(&snapshot, ("w", 0));
    assert!(muted_status.muted);
    assert_eq!(muted_status.mark, Some(Mark::Error));

    let remote = Arc::make_mut(snapshot.attention.as_mut().unwrap());
    remote.see("s", "b", crate::activity::parse_rfc3339("2026-01-01T00:00:00Z").unwrap());
    let seen_status = status(&snapshot, ("w", 0));
    assert!(seen_status.muted);
    assert_eq!(seen_status.mark, Some(Mark::Progress(43)));

    snapshot.activity.load("s", "b", &json!({"records": []}));
    assert_eq!(status(&snapshot, ("w", 0)).mark, Some(Mark::Done), "the manual unread mark remains");
}

#[::core::prelude::v1::test]
fn narrow_sidebar_collapses_below_threshold_and_restores_when_widened() {
    let mut was_narrow = false;
    let mut open = true;
    let mut before = true;

    assert_eq!(narrow_sidebar_step(800.0, &mut was_narrow, &mut open, &mut before), None);
    assert!(open);

    assert_eq!(narrow_sidebar_step(NARROW_WIDTH - 10.0, &mut was_narrow, &mut open, &mut before), Some(false));
    assert!(was_narrow);
    assert!(!open);
    assert!(before);

    assert_eq!(narrow_sidebar_step(NARROW_WIDTH, &mut was_narrow, &mut open, &mut before), Some(true));
    assert!(!was_narrow);
    assert!(open);
}

#[::core::prelude::v1::test]
fn narrow_sidebar_respects_manually_closed_sidebar() {
    let mut was_narrow = false;
    let mut open = false;
    let mut before = true;

    assert_eq!(narrow_sidebar_step(480.0, &mut was_narrow, &mut open, &mut before), None);
    assert!(!before);
    assert_eq!(narrow_sidebar_step(900.0, &mut was_narrow, &mut open, &mut before), None);
    assert!(!open);
}

#[test]
fn cached_rows_keep_focus_marks_and_icons_after_reordering() {
    use crate::{activity::TabMark, chrome::tab_drag::Move, sidebar::SidebarSessionTabs};
    use rex_core::block_view::View;
    with_fold_workspace("cached_rows_keep_focus_marks_and_icons_after_reordering", |ws, _, _| {
        ws.settings.show_tab_icons = 2;
        ws.sidebar_state.snapshot_view("spare", &json!({"revision": 1, "windows": [
            {"window_id": "empty", "label": "Empty"},
            {"window_id": "build", "label": "Build", "focused_block_id": "intro",
             "layers": [{"blocks": [{"block_id":"shell"}, {"block_id":"intro", "flavor":"com.superlogical.onboarding.onboarding"}]}]}
        ]}), true);
        ws.attention.set_tab("spare", "build", TabFlags { muted: true, ..Default::default() });
        ws.tab_reorder.submit("spare".into(), Move { tab: "build".into(), before: Some("empty".into()) });
        let hosts = ws.sidebar_hosts();
        let current = hosts.iter().find(|h| h.is_current).unwrap();
        let spare = ws.sidebar_session_inputs().into_iter().find(|s| s.id == "spare").unwrap();
        let SidebarSessionTabs::Loaded(tabs) = spare.status else { panic!("expected loaded session") };
        let mut build = tabs[0].clone();
        assert_eq!(build.index, 1);
        assert_eq!(build.icons, [Some(TabMark::Block(View::Onboarding)), None]);
        let (status, focused) = ws.sidebar_cached_tab_state(current, "spare", &build, true);
        assert!(focused && status.muted);
        assert!(!ws.sidebar_cached_tab_state(current, "spare", &tabs[1], true).1);
        build.index = 0;
        assert_eq!(ws.sidebar_cached_tab_state(current, "spare", &build, true), (status, true));
    });
}

#[test]
fn cached_tab_icons_resolve_a_focused_pane_that_moved() {
    use crate::activity::TabMark;
    use rex_core::block_view::View;
    with_fold_workspace("cached_tab_icons_resolve_a_focused_pane_that_moved", |ws, _, _| {
        ws.sidebar_state.snapshot_view(
            "spare",
            &json!({"windows": [
                {"window_id":"source", "focused_block_id":"gone", "layers":[{"blocks":[{"block_id":"shell"}]}]},
                {"window_id":"dest", "layers":[{"blocks":[{"block_id":"gone","flavor":"example.invalid"}]}]}
            ]}),
            true,
        );
        let tab = ws.sidebar_state.cached_tab("spare", "source").unwrap();
        assert!(ws.cached_tab_icons(tab, 0).is_empty());
        assert_eq!(ws.cached_tab_icons(tab, 1), [Some(TabMark::Block(View::Unsupported))]);
        assert_eq!(ws.cached_tab_icons(tab, 2), [Some(TabMark::Block(View::Unsupported)), None]);
    });
}

#[test]
fn favorite_options_distinguish_hosts_and_announce_only_the_selected_pin_state() {
    use crate::{palette::Mode, workspace::tests::with_test_native_input_workspace};
    use gpui_kit::VisualTestContext;
    with_test_native_input_workspace(
        module_path!(),
        "favorite_options_distinguish_hosts_and_announce_only_the_selected_pin_state",
        |workspace, cx| {
            cx.simulate_accessibility_activation();
            workspace
                .update(cx, |ws, window, cx| {
                    seed_fold_workspace(ws, "unix:///builder.sock");
                    let mut snapshot = ws.host_sidebar.cache.get("/builder.sock").unwrap().clone();
                    snapshot.tabs.remove("logs");
                    ws.host_sidebar.cache.seed("/builder.sock", snapshot);
                    ws.motion = crate::motion::Style::Off;
                    ws.on_view(json!({"windows":[{"window_id":"w","label":"terminal"}]}));
                    ws.open_palette(Mode::Anything, window, cx);
                    let p = ws.palette.as_mut().unwrap();
                    p.input.update(cx, |i, cx| i.set_value("terminal", window, cx));
                    p.refilter(cx);
                })
                .unwrap();
            let labels = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let tree: serde_json::Value =
                        serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                    tree["nodes"]
                        .as_object()
                        .unwrap()
                        .values()
                        .filter_map(|node| node["aria"]["label"].as_str().map(str::to_owned))
                        .collect::<Vec<_>>()
                })
            };
            let first = labels(cx);
            assert!(first.iter().any(|s| s.starts_with("terminal · Tab 1 · ")), "{first:?}");
            assert!(
                first.iter().any(|s| s.starts_with("terminal · builder · ") && s.ends_with(" · Tab 1 · compile")),
                "{first:?}"
            );
            assert!(first.iter().any(|s| s == "Result 1 of 2. Tab not pinned. Press Ctrl+Enter to pin."), "{first:?}");
            for state in ["Pinned tab. Press Ctrl+Enter to unpin.", "Tab not pinned. Press Ctrl+Enter to pin."] {
                workspace.update(cx, |ws, _, cx| ws.toggle_favorite(cx)).unwrap();
                let after = labels(cx);
                assert!(after.contains(&format!("Result 1 of 2. {state}")), "{after:?}");
            }
        },
    );
}
