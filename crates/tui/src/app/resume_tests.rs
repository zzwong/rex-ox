use super::{
    test_peer::Peer,
    tests::{key, no_request, prefix},
    *,
};

#[tokio::test]
async fn resume_lookup_is_deliberate_revision_gated_and_pane_scoped() {
    let fixture = rex_core::program_resume::stable_r31_fixture();
    let reply = &fixture["direct_reply"];
    assert_eq!(reply["records"][0]["env"][0], "LAB_ALPHA=lab=only");
    assert_eq!(reply["records"][0]["env"][1], "LAB_FAKE_TOKEN=sk-test-SYNTHETIC-0000");
    for revision in [20, 21, 22, 23, 24, 27, 28, 29, 30, 31] {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) =
            tokio::join!(Control::connect_as(&endpoint, "rex-tui"), Peer::accept(&listener, revision, false));
        let (ctl, mut events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, mut msgs) = mpsc::unbounded_channel();
        let view = json!({"session_id":"session:00000000-0000-7000-8000-000000000001", "revision":1, "active_window_id":"w", "windows":[{"window_id":"w", "focused_block_id":"block:00000000-0000-7000-8000-000000000001"}]});
        let mut app = App::new(
            endpoint,
            ctl.clone(),
            "session:00000000-0000-7000-8000-000000000001".into(),
            (1, view),
            (80, 24),
            data_tx,
            msg_tx,
        );
        assert_eq!(ctl.connection_info().unwrap().revision, revision);
        app.render_to(&mut Vec::new()).unwrap();
        no_request(&mut peer).await;
        app.open_resume(CommandContext { connection: Some(1), layout_epoch: None });
        if revision < 24 {
            assert!(matches!(&app.overlay, Some(Overlay::Resume(r)) if r.lines[0].contains("unavailable")));
            no_request(&mut peer).await;
        } else {
            let request = peer.next().await;
            assert_eq!(request["method"], "com.superlogical.terminal.program_resume_records");
            assert_eq!(request["payload"]["block_id"], "block:00000000-0000-7000-8000-000000000001");
            let request = if revision == 24 {
                peer.send(json!({"type":"response", "id":request["id"], "error":{"code":"not_supported"}})).await;
                app.on_msg(msgs.recv().await.unwrap());
                assert!(
                    matches!(&app.overlay, Some(Overlay::Resume(r)) if r.lines == ["Could not read Program Resume records"])
                );
                app.open_resume(CommandContext { connection: Some(1), layout_epoch: None });
                peer.next().await
            } else {
                request
            };
            peer.answer(&request, reply.clone()).await;
            let msg = msgs.recv().await.unwrap();
            app.on_msg(msg);
            let Some(Overlay::Resume(r)) = &app.overlay else { panic!("missing overlay") };
            let lines = r.lines.join("\n");
            assert!(lines.contains("resume-demo"));
            let source = if revision < 27 { "Source not supplied" } else { "Reported" };
            assert!(lines.contains(&format!("{source} · Chosen · Trusted")));
            assert!(lines.contains("2000-01-01T00:00:00Z"));
            let mut output = Vec::new();
            app.render_to(&mut output).unwrap();
            let output = String::from_utf8(output).unwrap();
            let frame = app.prev.as_ref().unwrap();
            let rendered = (0..frame.rows)
                .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(rendered.contains("resume-demo"));
            assert!(rendered.contains("Chosen · Trusted"));
            for surface in [&lines, &rendered, &output] {
                for private in [
                    "LAB_ALPHA",
                    "lab=only",
                    "LAB_FAKE_TOKEN",
                    "sk-test-SYNTHETIC-0000",
                    "-I",
                    "fixture.py",
                    "--restored",
                ] {
                    assert!(!surface.contains(private), "private detail reached the TUI: {private}");
                }
            }
            no_request(&mut peer).await;
            peer.send(json!({"type":"event", "seq":1, "payload":{"type":"session_event", "payload":{"session_id":"session:00000000-0000-7000-8000-000000000001", "event":{"type":"block_event", "payload":{"block_id":"block:00000000-0000-7000-8000-000000000001", "creator_name":"com.superlogical.terminal", "name":"program_resume_changed", "payload":{"reason":"clear", "records":[]}}}}}})).await;
            peer.send(json!({"type":"event", "seq":2, "payload":{"type":"barrier"}})).await;
            assert!(
                matches!(events.recv().await, Some(control::Event::Server { event, .. }) if event["type"] == "barrier")
            );
            app.check_resume();
            assert!(app.overlay.is_none());
            no_request(&mut peer).await;
            app.open_resume(CommandContext { connection: Some(1), layout_epoch: None });
            let request = peer.next().await;
            app.on_view(
                1,
                json!({"revision":2, "active_window_id":"w", "windows":[{
                    "window_id":"w", "focused_block_id":"other"
                }]}),
            );
            peer.answer(&request, json!({"records":[]})).await;
            let msg = msgs.recv().await.unwrap();
            app.on_msg(msg);
            app.check_resume();
            assert!(app.overlay.is_none());
            app.on_msg(AppMsg::Resume { id: 1, records: Some(vec![Record::default()]) });
            assert!(app.overlay.is_none());
        }
        ctl.close();
    }
}

#[test]
fn resume_rows_show_fixed_metadata_labels() {
    let record = Record {
        program: Some("demo".into()),
        source: Source::Detected,
        refusal: Some(Refusal::ExtraArgument),
        reported_at: Some("2026-01-01T00:00:00Z".into()),
        chosen: true,
        trusted: false,
    };
    let lines = resume_lines(&[record]).join(" ");
    assert!(lines.contains("Detected · Chosen · Not trusted — Extra argument"));
    assert!(lines.contains("2026-01-01T00:00:00Z"));
}

#[test]
fn resume_wraps_long_refusals() {
    let lines = resume_lines(&[Record {
        source: Source::Detected,
        chosen: true,
        refusal: Some(Refusal::LaunchUnreadable),
        ..Record::default()
    }]);
    let wrapped = resume_wrapped_lines(&lines, 18);
    assert!(wrapped.iter().all(|line| line.width() <= 18));
    assert!(wrapped.join("").contains("Launch command unavailable"));
    assert!(wrapped.len() > lines.len());
    assert!(resume_wrapped_lines(&lines, 76).join("").contains("Launch command unavailable"));
}

#[tokio::test]
async fn resume_scroll_stays_in_range_when_widening() {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, _peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
    let (ctl, _events) = connected.unwrap();
    let (data_tx, _data) = stream::bounded_channel();
    let (msg_tx, _msgs) = mpsc::unbounded_channel();
    let mut app = App::new(endpoint, ctl, "s".into(), (1, json!({})), (20, 5), data_tx, msg_tx);
    app.overlay = Some(Overlay::Resume(ResumeView {
        id: 1,
        connection: 1,
        session: "s".into(),
        block: "b".into(),
        inspection: None,
        lines: resume_lines(&[Record {
            source: Source::Detected,
            chosen: true,
            refusal: Some(Refusal::LaunchUnreadable),
            ..Record::default()
        }]),
        scroll: 0,
    }));
    app.render_to(&mut Vec::new()).unwrap();
    for _ in 0..10 {
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    }
    assert!(matches!(&app.overlay, Some(Overlay::Resume(view)) if view.scroll > 2));

    app.on_resize(78, 5);
    app.render_to(&mut Vec::new()).unwrap();
    let row = |app: &App| {
        let frame = app.prev.as_ref().unwrap();
        (0..frame.cols).map(|x| frame.get(x, 1).unwrap().text.as_str()).collect::<String>()
    };
    assert!(row(&app).contains("Launch command unavailable"));
    key(&mut app, KeyCode::Up, KeyModifiers::NONE);
    app.render_to(&mut Vec::new()).unwrap();
    assert!(row(&app).contains("Unnamed program"));
}

#[tokio::test]
async fn resume_reply_waits_for_announced_focus_change() {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, mut peer) =
        tokio::join!(Control::connect_as(&endpoint, "rex-tui"), Peer::accept(&listener, 27, false));
    let (ctl, mut events) = connected.unwrap();
    let (data_tx, _data) = stream::bounded_channel();
    let (msg_tx, mut msgs) = mpsc::unbounded_channel();
    let mut view = json!({
        "session_id":"s", "revision":1, "active_window_id":"w",
        "windows":[{"window_id":"w", "focused_block_id":"old"}]
    });
    let mut app = App::new(endpoint, ctl.clone(), "s".into(), (1, view.clone()), (80, 24), data_tx, msg_tx);
    app.render_to(&mut Vec::new()).unwrap();
    prefix(&mut app);
    key(&mut app, KeyCode::Char('r'), KeyModifiers::NONE);
    let lookup = peer.next().await;
    assert_eq!(lookup["payload"]["block_id"], "old");

    peer.send(json!({"type":"event", "seq":1, "payload":{
        "type":"session_event", "payload":{"session_id":"s", "event":{
            "type":"session_view_changed", "payload":{"revision":2}
        }}
    }}))
    .await;
    peer.answer(
        &lookup,
        json!({"records":[{"program":"old-program", "command":["old-program"], "trusted":true, "rule":"demo"}]}),
    )
    .await;
    assert!(app.deliver_msg(msgs.recv().await.unwrap(), &mut events).is_none());
    let refresh = peer.next().await;
    assert_eq!(refresh["method"], "session.view");
    let mut output = Vec::new();
    app.render_to(&mut output).unwrap();
    assert!(!String::from_utf8(output).unwrap().contains("old-program"));

    view["revision"] = json!(2);
    view["windows"][0]["focused_block_id"] = json!("new");
    peer.answer(&refresh, view).await;
    app.on_msg(msgs.recv().await.unwrap());
    assert!(app.overlay.is_none());
    ctl.close();
}
