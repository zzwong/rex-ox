use super::*;

#[::core::prelude::v1::test]
fn page_scrollbar_keeps_the_padded_viewport_and_fixed_footer() {
    struct Fixture {
        height: Pixels,
    }
    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(320.0))
                .h(px(240.0))
                .p(px(24.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(PageContent {
                    head: div().h(self.height),
                    thumb_colors: scrollbars::ThumbColors::new(&Theme::for_appearance(true)),
                })
                .child(div().flex_none().mt(px(20.0)).w(px(80.0)).h(px(32.0)).bg(color(0x123456)))
        }
    }
    let mut cx = ::gpui::TestAppContext::single();
    cx.update(|cx| {
        gpui_kit::init(cx);
        scrollbars::install(cx);
    });
    let window = cx.add_window(|_, _| Fixture { height: px(400.0) });
    let sample = |cx: &mut ::gpui::TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let scale = window.scale_factor();
            let ink = crate::scrollbar_style::thumb_color(&Theme::for_appearance(true));
            let quads = window.painted_quads();
            let thumb = quads.iter().find(|quad| {
                quad.bounds.size.width == crate::scrollbar_style::WIDTH.scale(scale)
                    && quad.background.as_solid() == Some(ink)
            });
            let footer = quads.iter().find(|quad| quad.background.as_solid() == Some(color(0x123456))).unwrap();
            (thumb.map(|quad| quad.bounds), footer.bounds, scale)
        })
        .unwrap()
    };
    assert!(sample(&mut cx).0.is_none(), "the bar hides at rest");
    ::gpui::VisualTestContext::from_window(window.into(), &cx).simulate_mouse_move(
        point(px(294.0), px(100.0)),
        None,
        Default::default(),
    );
    let (thumb, footer, scale) = sample(&mut cx);
    let thumb = thumb.expect("the pointer at the edge reveals the bar");
    assert_eq!(thumb.top(), px(25.0).scale(scale));
    assert_eq!(thumb.right(), px(295.0).scale(scale));
    assert!(thumb.bottom() <= px(164.0).scale(scale));
    assert_eq!(footer, Bounds::new(point(px(120.0), px(184.0)), size(px(80.0), px(32.0))).scale(scale));

    window
        .update(&mut cx, |fixture, _, cx| {
            fixture.height = px(40.0);
            cx.notify();
        })
        .unwrap();
    let (thumb, footer, scale) = sample(&mut cx);
    assert!(thumb.is_none());
    assert_eq!(footer, Bounds::new(point(px(120.0), px(134.0)), size(px(80.0), px(32.0))).scale(scale));
}

#[::core::prelude::v1::test]
fn welcome_tab_routes_to_the_footer_and_enter_advances() {
    use crate::workspace::{
        bind_keys,
        tests::{focused_pane_view, with_test_workspace},
    };

    let name = "welcome_tab_routes_to_the_footer_and_enter_advances";
    with_test_workspace(module_path!(), name, |workspace, app| {
        bind_keys(app);
        workspace
            .update(app, |ws, window, cx| {
                crate::workspace::tests::show_test_session(ws, "welcome-fixture");
                let mut snapshot = focused_pane_view(FLAVOR);
                let layer = &mut snapshot["windows"][0]["layers"][0];
                layer["kind"] = json!("tiled");
                layer["layout"] = json!({"block_id": "b1"});
                crate::workspace::tests::show_test_snapshot(ws, snapshot);
                crate::workspace::tests::mark_test_attached(ws);
                ws.surface.focus.focus(window, cx);
            })
            .unwrap();
        let (advance, skip, pane) = app
            .update_window(workspace.into(), |root, window, cx| {
                window.draw(cx).clear(cx);
                let ws = root.downcast::<crate::workspace::Workspace>().unwrap().read(cx);
                let focus = ws.current_footer_focus().expect("the tiled Welcome pane and its footer rendered");
                (focus.first.clone(), focus.second.clone(), ws.surface.focus.clone())
            })
            .unwrap();
        let send = |app: &mut App, key: &'static str, down: bool, up: bool| {
            app.update_window(workspace.into(), |_, window, cx| {
                let keystroke = Keystroke::parse(key).unwrap();
                if down {
                    window.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: keystroke.clone(),
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                }
                if up {
                    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                }
            })
            .unwrap();
        };
        let stroke = |app: &mut App, key: &'static str, expected: &FocusHandle| {
            app.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            send(app, key, true, true);
            app.update_window(workspace.into(), |_, window, _| {
                assert!(expected.is_focused(window), "wrong focus after {key}");
            })
            .unwrap();
        };
        workspace
            .update(app, |ws, window, cx| {
                gpui_kit::EntityInputHandler::replace_and_mark_text_in_range(ws, None, "", None, window, cx);
            })
            .unwrap();
        send(app, "multi_key", true, true);
        stroke(app, "tab", &pane);
        workspace
            .update(app, |ws, window, cx| {
                gpui_kit::EntityInputHandler::replace_and_mark_text_in_range(ws, None, "´", None, window, cx);
            })
            .unwrap();
        stroke(app, "shift-tab", &pane);
        workspace.update(app, gpui_kit::EntityInputHandler::unmark_text).unwrap();
        stroke(app, "tab", &advance);
        stroke(app, "tab", &skip);
        stroke(app, "shift-tab", &advance);
        stroke(app, "escape", &advance);
        assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Welcome));
        stroke(app, "enter", &pane);
        assert_eq!(workspace.read(app).unwrap().onboarding_steps.get("b1").map(String::as_str), Some("appearance"));
    });
}

#[::core::prelude::v1::test]
fn appearance_footer_routes_keyboard_and_rejects_a_stale_release() {
    use crate::workspace::{
        bind_keys,
        tests::{focused_pane_view, with_test_workspace},
    };

    let name = "appearance_footer_routes_keyboard_and_rejects_a_stale_release";
    with_test_workspace(module_path!(), name, |workspace, app| {
        bind_keys(app);
        workspace
            .update(app, |ws, window, cx| {
                crate::workspace::tests::show_test_session(ws, "appearance-fixture");
                let mut snapshot = focused_pane_view(FLAVOR);
                let layer = &mut snapshot["windows"][0]["layers"][0];
                layer["kind"] = json!("tiled");
                layer["layout"] = json!({"block_id": "b1"});
                crate::workspace::tests::show_test_snapshot(ws, snapshot);
                crate::workspace::tests::mark_test_attached(ws);
                ws.onboarding_steps.insert("b1".into(), "appearance".into());
                ws.surface.focus.focus(window, cx);
            })
            .unwrap();

        let draw = |app: &mut App| {
            app.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        };
        let handles = |app: &App| {
            let focus = workspace.read(app).unwrap().current_footer_focus().expect("a placed footer");
            assert!(focus.page == FooterPage::Appearance);
            (focus.first.clone(), focus.second.clone())
        };
        let send = |app: &mut App, key: &'static str, down: bool, up: bool| {
            app.update_window(workspace.into(), |_, window, cx| {
                let keystroke = Keystroke::parse(key).unwrap();
                if down {
                    window.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: keystroke.clone(),
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                }
                if up {
                    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                }
            })
            .unwrap();
        };
        let stroke = |app: &mut App, key, expected: &FocusHandle| {
            draw(app);
            send(app, key, true, true);
            app.update_window(workspace.into(), |_, window, _| {
                assert!(expected.is_focused(window), "wrong focus after {key}");
            })
            .unwrap();
        };
        draw(app);
        draw(app);
        let (back, advance) = handles(app);
        let pane = workspace.read(app).unwrap().surface.focus.clone();
        workspace
            .update(app, |ws, window, cx| {
                gpui_kit::EntityInputHandler::replace_and_mark_text_in_range(ws, None, "", None, window, cx);
            })
            .unwrap();
        send(app, "multi_key", true, true);
        stroke(app, "tab", &pane);
        workspace
            .update(app, |ws, window, cx| {
                gpui_kit::EntityInputHandler::replace_and_mark_text_in_range(ws, None, "´", None, window, cx);
            })
            .unwrap();
        stroke(app, "shift-tab", &pane);
        workspace.update(app, gpui_kit::EntityInputHandler::unmark_text).unwrap();
        stroke(app, "tab", &back);
        stroke(app, "tab", &advance);
        stroke(app, "shift-tab", &back);
        draw(app);
        send(app, "space", true, true);
        assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Welcome));
        draw(app);

        workspace
            .update(app, |ws, _, _| {
                ws.onboarding_steps.insert("b1".into(), "appearance".into());
            })
            .unwrap();
        draw(app);
        let (back, advance) = handles(app);
        stroke(app, "tab", &back);
        stroke(app, "tab", &advance);
        draw(app);
        send(app, "enter", true, false);
        workspace
            .update(app, |ws, _, _| {
                // The old frame may still dispatch key-up while another session has taken over.
                crate::workspace::tests::show_test_session(ws, "other-fixture");
            })
            .unwrap();
        assert!(workspace.read(app).unwrap().current_footer_focus().is_none());
        send(app, "enter", false, true);
        assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Appearance));

        workspace
            .update(app, |ws, window, cx| {
                crate::workspace::tests::show_test_session(ws, "appearance-fixture");
                ws.surface.focus.focus(window, cx);
            })
            .unwrap();
        draw(app);
        let (back, advance) = handles(app);
        stroke(app, "tab", &back);
        stroke(app, "tab", &advance);
        draw(app);
        send(app, "enter", true, false);
        workspace
            .update(app, |ws, window, _| {
                // Change only the accepted step while the old frame still owns focus.
                ws.onboarding_steps.insert("b1".into(), String::new());
                assert!(advance.is_focused(window));
                assert!(ws.current_footer_focus().is_none());
            })
            .unwrap();
        send(app, "enter", false, true);
        assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Welcome));

        draw(app);
        let welcome = workspace
            .update(app, |ws, window, cx| {
                let focus = ws.current_footer_focus().expect("the new Welcome footer rendered");
                assert!(focus.page == FooterPage::Welcome);
                assert!(focus.first != advance);
                let first = focus.first.clone();
                ws.surface.focus.focus(window, cx);
                first
            })
            .unwrap();
        stroke(app, "tab", &welcome);
        draw(app);
        send(app, "space", true, true);
        assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Appearance));

        draw(app);
        let (back, advance) = handles(app);
        stroke(app, "tab", &back);
        stroke(app, "tab", &advance);
        draw(app);
        send(app, "enter", true, true);
        // Check the result, then restore Appearance before teardown can render Agents and start its probe.
        assert_eq!(workspace.read(app).unwrap().onboarding_steps.get("b1").map(String::as_str), Some("agents"));
        workspace
            .update(app, |ws, _, _| {
                ws.onboarding_steps.insert("b1".into(), "appearance".into());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn first_name_reads_the_gecos_field() {
    let passwd = "root:x:0:0:root:/root:/bin/bash\n\
                  fixture-pilot:x:1000:1000:Captain Moonwhistle,,,:/home/fixture-pilot:/bin/zsh\n\
                  fixture-quiet:x:1001:1001::/home/fixture-quiet:/bin/sh\n";
    assert_eq!(first_name(passwd, "fixture-pilot"), Some("Captain".to_owned()));
    assert_eq!(first_name(passwd, "fixture-quiet"), None);
    assert_eq!(first_name(passwd, "fixture-absent"), None);
    assert_eq!(
        first_name("fixture-guide:x:1:1:Guide of Starfall:/home/fixture-guide:/bin/sh", "fixture-guide"),
        Some("Guide".to_owned())
    );
}

#[::core::prelude::v1::test]
fn walkthrough_offers_every_toolbar_layout() {
    let mut offered: Vec<_> = TOOLBAR_LAYOUT_SEGMENTS.iter().map(|c| c.2.key()).collect();
    let mut all: Vec<_> = crate::settings::ToolbarLayout::ALL.iter().map(|l| l.key()).collect();
    offered.sort_unstable();
    all.sort_unstable();
    assert_eq!(offered, all);
}

#[::core::prelude::v1::test]
fn agents_card_badges_the_skill_and_each_agent() {
    assert_eq!(skill_badge(None), (RollupTone::Muted, "Checking…", SkillAction::Install));
    assert_eq!(agent_state("pi", None), Some((RollupTone::Muted, "Checking…")));
    let failed: Result<SkillStatus, String> = Err("rex skill status failed".into());
    assert_eq!(skill_badge(Some(&failed)), (RollupTone::Error, "Could not check", SkillAction::Install));
    assert_eq!(agent_state("pi", Some(&failed)), None);
    let fresh = crate::integrations::parse_status_json(
        r#"{"harnesses":[
                {"id":"claude","detected":true,"items":[{"kind":"skill","state":"missing"}]},
                {"id":"codex","detected":false,"items":[{"kind":"skill","state":"missing"}]}
            ]}"#,
    );
    assert_eq!(skill_badge(Some(&fresh)), (RollupTone::Muted, "Recommended", SkillAction::Install));
    assert_eq!(agent_state("claude", Some(&fresh)), Some((RollupTone::Muted, "Not installed")));
    assert_eq!(agent_state("codex", Some(&fresh)), Some((RollupTone::Muted, "Not detected")));
    assert_eq!(agent_state("pi", Some(&fresh)), None);
    let installed = crate::integrations::parse_status_json(
        r#"{"harnesses":[{"id":"claude","detected":true,"items":[{"kind":"skill","state":"current"}]}]}"#,
    );
    assert_eq!(skill_badge(Some(&installed)), (RollupTone::Ok, "Installed", SkillAction::Reinstall));
    let partial = crate::integrations::parse_status_json(
        r#"{"harnesses":[
                {"id":"claude","detected":true,"items":[{"kind":"skill","state":"current"}]},
                {"id":"codex","detected":true,"items":[{"kind":"skill","state":"missing"}]},
                {"id":"opencode","detected":true,"items":[{"kind":"skill","state":"missing"}]},
                {"id":"pi","detected":true,"items":[{"kind":"skill","state":"missing"}]}
            ]}"#,
    );
    assert_eq!(skill_badge(Some(&partial)), (RollupTone::Warn, "Partially installed", SkillAction::InstallRemaining));
    let outdated = crate::integrations::parse_status_json(
        r#"{"harnesses":[{"id":"claude","detected":true,"items":[{"kind":"skill","state":"outdated"}]}]}"#,
    );
    assert_eq!(skill_badge(Some(&outdated)), (RollupTone::Warn, "Update available", SkillAction::Update));
    let foreign = crate::integrations::parse_status_json(
        r#"{"harnesses":[{"id":"claude","detected":true,"items":[{"kind":"skill","state":"foreign"}]}]}"#,
    );
    assert_eq!(skill_badge(Some(&foreign)), (RollupTone::Error, "Needs attention", SkillAction::Install));
}

#[::core::prelude::v1::test]
fn agents_setup_uses_the_default_when_only_hooks_are_installed() {
    let settings = Settings { agents_name_sessions: true, ..Default::default() };
    let status = crate::integrations::parse_status_json(
        r#"{"harnesses":[
                {"id":"claude","session_naming":null,"items":[
                    {"kind":"skill","state":"missing"},{"kind":"hook","state":"current"}
                ]},
                {"id":"pi","items":[{"kind":"skill","state":"missing"}]}
            ]}"#,
    );
    assert_eq!(agents_setup_naming(&status, &settings), Some(true));
    let status = status.unwrap();
    assert!(status.has_installed());
    assert_eq!(status.summary_lines().0, "Installed for 1 of 2 agents");
    assert!(status.harnesses[0].is_installed());
    assert!(!status.harnesses[1].is_installed());
}

#[::core::prelude::v1::test]
fn agents_setup_preserves_unknown_or_existing_naming() {
    let settings = Settings { agents_name_sessions: true, ..Default::default() };
    for raw in [
        r#"{"harnesses":[{"id":"claude","session_naming":"unknown","items":[{"kind":"skill","state":"missing"}]}]}"#,
        r#"{"harnesses":[{"id":"claude","session_naming":false,"items":[{"kind":"skill","state":"missing"}]}]}"#,
        r#"{"harnesses":[{"id":"claude","items":[{"kind":"skill","state":"outdated"}]}]}"#,
    ] {
        let status = crate::integrations::parse_status_json(raw);
        assert!(status.is_ok(), "{raw}");
        assert_eq!(agents_setup_naming(&status, &settings), None, "{raw}");
    }
}

#[::core::prelude::v1::test]
fn agents_setup_omits_the_flag_when_status_is_unusable() {
    let settings = Settings { agents_name_sessions: true, ..Default::default() };
    for raw in ["{}", r#"{"harnesses":[]}"#] {
        let status = crate::integrations::parse_status_json(raw);
        assert_eq!(agents_setup_naming(&status, &settings), None, "{raw}");
    }
}

#[::core::prelude::v1::test]
fn migration_waits_for_an_explicit_available_choice() {
    let local = "/lab/server.sock";
    let checking = MigrationPage::new(local, local, None, None);
    assert_eq!(checking.agent_note("pi"), Some("Checking…"));
    assert!(!checking.can_continue(Some(MigrationChoice::Agent("pi"))));
    assert!(checking.can_continue(Some(MigrationChoice::Skip)));

    let status = crate::integrations::parse_status_json(
        r#"{"harnesses":[{"id":"pi","detected":true,"items":[]},{"id":"codex","detected":false,"items":[]}]}"#,
    );
    let ready = MigrationPage::new(local, local, Some(&status), Some(false));
    assert_eq!(ready.agent_note("codex"), Some("Not found"));
    assert!(!ready.can_continue(None));
    assert!(!ready.can_continue(Some(MigrationChoice::Agent("codex"))));
    assert!(ready.can_continue(Some(MigrationChoice::Agent("pi"))));
    assert!(ready.split("session", "walkthrough", "codex").is_none());
    assert!(ready.caption(Some(MigrationChoice::Skip)).starts_with("Using another agent?"));
}

#[::core::prelude::v1::test]
fn migration_offers_the_skill_agents_and_antigravity() {
    assert_eq!(MIGRATION_AGENTS, ["claude", "codex", "opencode", "pi", "agy"]);
    assert_eq!(MIGRATION_AGENTS.map(agent_name), ["Claude Code", "Codex", "OpenCode", "Pi", "Antigravity"]);
    // The skill step keeps the four `rex skill setup` installs for.
    assert!(!crate::integrations::INTEGRATION_AGENTS.contains(&"agy"));
}

#[::core::prelude::v1::test]
fn migration_finds_antigravity_on_path_not_in_skill_status() {
    let local = "/lab/server.sock";
    let status = crate::integrations::parse_status_json(r#"{"harnesses":[{"id":"pi","detected":true,"items":[]}]}"#);
    let failed: Result<SkillStatus, String> = Err("rex skill status failed".into());
    for (status, agy, note) in [
        (None, None, Some("Checking…")),
        (Some(&status), None, Some("Checking…")),
        (None, Some(false), Some("Not found")),
        (Some(&status), Some(false), Some("Not found")),
        (None, Some(true), None),
        (Some(&failed), Some(true), None),
    ] {
        let page = MigrationPage::new(local, local, status, agy);
        assert_eq!(page.agent_note("agy"), note, "{status:?} {agy:?}");
        assert_eq!(page.can_continue(Some(MigrationChoice::Agent("agy"))), note.is_none());
        assert_eq!(page.split("session", "walkthrough", "agy").is_some(), note.is_none());
    }
    // The lookup speaks only for Antigravity.
    let page = MigrationPage::new(local, local, Some(&failed), Some(true));
    assert_eq!(page.agent_note("pi"), Some("Could not check"));
    let remote = MigrationPage::new("ssh://terminal.example", local, None, Some(true));
    assert_eq!(remote.agent_note("agy"), None);
    assert!(!remote.agent_enabled("agy"));
}

#[::core::prelude::v1::test]
fn migration_split_supersedes_navigation_before_the_peer_answers() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace_at};
    use futures::StreamExt;
    let endpoint = std::env::temp_dir().join("onboarding-fixture.sock");
    with_test_workspace_at(
        module_path!(),
        "migration_split_supersedes_navigation_before_the_peer_answers",
        endpoint.to_str().unwrap(),
        |handle, app| {
            handle
                .update(app, |ws, _, cx| {
                    let (rt, mut peer) = install_test_terminal_peer(ws);
                    ws.onboarding_agents = Some(crate::integrations::parse_status_json(
                        r#"{"harnesses":[{"id":"pi","detected":true,"items":[]}]}"#,
                    ));
                    ws.onboarding_steps.insert("walkthrough".into(), "migrate".into());
                    ws.onboarding_migration.insert(
                        "walkthrough".into(),
                        Migration { choice: Some(MigrationChoice::Agent("pi")), ..Migration::default() },
                    );
                    assert!(ws.migration_page_state().agent_enabled("pi"));
                    let ticket = ws.choose_switch_target();
                    let connection = ws.close_connection().unwrap();
                    ws.continue_migration("walkthrough", cx);
                    let message = rt.block_on(async {
                        tokio::time::timeout(std::time::Duration::from_secs(2), peer.next())
                            .await
                            .unwrap()
                            .unwrap()
                            .unwrap()
                    });
                    let request: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
                    assert_eq!(request["method"], "session.new_split");
                    assert_eq!(request["payload"]["focus"], true);
                    assert!(
                        !ws.current_navigation(ticket, connection),
                        "the split must supersede the pending step at the gesture"
                    );
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn migration_uses_interactive_argv_with_the_prompt_as_one_argument() {
    let status = Ok(SkillStatus {
        scope: String::new(),
        harnesses: crate::integrations::INTEGRATION_AGENTS
            .iter()
            .map(|id| crate::integrations::HarnessStatus {
                id: (*id).to_owned(),
                detected: true,
                session_naming: crate::integrations::SessionNaming::Unreported,
                items: vec![],
            })
            .collect(),
    });
    let page = MigrationPage::new("/lab/server.sock", "/lab/server.sock", Some(&status), Some(true));
    for (id, argv) in [
        ("claude", vec!["claude", MIGRATE_PROMPT]),
        ("codex", vec!["codex", MIGRATE_PROMPT]),
        ("opencode", vec!["opencode", "--prompt", MIGRATE_PROMPT]),
        ("pi", vec!["pi", MIGRATE_PROMPT]),
        ("agy", vec!["agy", "-i", MIGRATE_PROMPT]),
    ] {
        let request = page.split("session", "walkthrough", id).unwrap().body();
        assert_eq!(
            request,
            json!({
                "session_id": "session", "anchor_id": "walkthrough", "direction": "horizontal", "side": "after",
                "focus": true, "layout": {"block": {"flavor": session::SHELL_FLAVOR,
                    "options": {"command": argv, "interactive": true}}},
            })
        );
    }
}

#[tokio::test]
async fn migration_continue_reserves_before_send_and_releases_an_answered_failure() {
    let state_dir = tempfile::tempdir().unwrap();
    let path = migration_path(state_dir.path(), "block:walkthrough").unwrap();
    assert!(migration_path(state_dir.path(), "../other-file").is_err());
    let failed = launch_migration(
        &path,
        "pi",
        async {
            assert_eq!(MigrationNotice::read(&path).unwrap(), MigrationNotice::Unconfirmed);
            Err(anyhow::anyhow!("server refused the split"))
        },
        async { panic!("refused launch should not open the agent view") },
    )
    .await
    .unwrap();
    assert!(
        matches!(failed, MigrationLaunch::Failed { error, notice: None } if error.to_string().contains("Could not create"))
    );
    assert!(!path.exists());
    let created = std::cell::Cell::new(false);
    let retried = launch_migration(
        &path,
        "pi",
        async {
            created.set(true);
            Ok(())
        },
        async {
            assert!(created.get());
            Ok(json!({"session_id": "s"}))
        },
    )
    .await
    .unwrap();
    assert!(matches!(retried, MigrationLaunch::Started(Some(view)) if view["session_id"] == "s"));
}

#[tokio::test]
async fn migration_continue_never_retries_an_unanswered_split() {
    let state_dir = tempfile::tempdir().unwrap();
    let path = migration_path(state_dir.path(), "block:walkthrough").unwrap();
    let failed = launch_migration(
        &path,
        "pi",
        async { Err(control::Unanswered { waited: std::time::Duration::from_secs(1) }.into()) },
        async { panic!("unknown launch should not open the agent view") },
    )
    .await
    .unwrap();
    assert!(matches!(failed, MigrationLaunch::Failed { error, notice: Some(MigrationNotice::Unconfirmed) }
        if error.to_string().contains("outcome unknown")));
    let retried =
        launch_migration(&path, "claude", async { panic!("repeat request") }, async { panic!("unexpected view") })
            .await
            .unwrap();
    assert!(matches!(retried, MigrationLaunch::AlreadyReserved(MigrationNotice::Unconfirmed)));
}

#[tokio::test]
async fn migration_back_and_continue_do_not_relaunch_even_if_view_refresh_failed() {
    let state_dir = tempfile::tempdir().unwrap();
    let path = migration_path(state_dir.path(), "block:walkthrough").unwrap();
    let started =
        launch_migration(&path, "claude", async { Ok(()) }, async { Err(anyhow::anyhow!("view unavailable")) })
            .await
            .unwrap();
    assert!(matches!(started, MigrationLaunch::Started(None)));
    assert_eq!(MigrationNotice::read(&path).unwrap(), MigrationNotice::Started("claude"));
    let retried =
        launch_migration(&path, "pi", async { panic!("repeat request") }, async { panic!("unexpected view") })
            .await
            .unwrap();
    assert!(matches!(retried, MigrationLaunch::AlreadyReserved(MigrationNotice::Started("claude"))));
    let other = migration_path(state_dir.path(), "block:another-walkthrough").unwrap();
    assert!(!other.exists());
}

#[::core::prelude::v1::test]
fn steps_move_forward_and_back() {
    assert_eq!(next(""), "appearance");
    assert_eq!(next("appearance"), "agents");
    assert_eq!(next("agents"), "migrate");
    assert_eq!(next("migrate"), "finish");
    assert_eq!(next("finish"), "finish");
    assert_eq!(prev(""), "");
    assert_eq!(prev("appearance"), "");
    assert_eq!(prev("migrate"), "agents");
    assert_eq!(prev("finish"), "migrate");
    assert_eq!(next("elsewhere"), "");
    assert_eq!(prev("elsewhere"), "");
    assert_eq!(tab_title(Some("Sam")), "Welcome, Sam");
    assert_eq!(tab_title(None), "Welcome");
}

#[::core::prelude::v1::test]
fn links_errors_and_back_read_in_every_step() {
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        workspace::tests::{
            focused_pane_view, mark_test_attached, show_test_session, show_test_snapshot, test_workspace_child,
            test_workspace_root,
        },
    };
    if !test_workspace_child(module_path!(), "links_errors_and_back_read_in_every_step", |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    for dark in [false, true] {
        let theme = faint_tones(dark);
        for ground in [theme.bg, theme.raised] {
            let theme = theme.clone();
            let seen = ToneProbe::new()
                .swatches(ground, move |_, _| vec![link("lab-link", true, "Back", &theme, Box::new(|_, _, _| {}))]);
            assert_eq!(seen, 1 + "Back".len());
        }

        let mut probe = ToneProbe::new();
        let window = probe.open([900.0, 700.0], |window, cx| test_workspace_root(rt.handle(), window, cx));
        window
            .update(&mut probe.app, |ws, _, cx| {
                ws.settings.tint_with_theme = true;
                ws.theme = theme.clone();
                show_test_session(ws, "lab");
                let mut snapshot = focused_pane_view(FLAVOR);
                let layer = &mut snapshot["windows"][0]["layers"][0];
                layer["kind"] = json!("tiled");
                layer["layout"] = json!({"block_id": "b1"});
                show_test_snapshot(ws, snapshot);
                mark_test_attached(ws);
                ws.onboarding_steps.insert("b1".into(), "agents".into());
                ws.onboarding_agents = Some(Err("Lab status failed".into()));
                cx.notify();
            })
            .unwrap();
        probe.check(window, theme.bg);
        assert!(probe.check(window, theme.bg) > "Labstatusfailed".len());
        let footer = Bounds::new(point(px(100.0), px(560.0)), size(px(700.0), px(130.0)));
        probe.sweep(window, footer, px(20.0), theme.bg);
    }
}
