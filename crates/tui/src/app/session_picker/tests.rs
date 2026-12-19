use super::*;

const AREA: Rect = Rect { x: 0, y: 0, w: 80, h: 10 };

fn session(id: &str, label: &str) -> SessionEntry {
    SessionEntry { id: id.into(), label: label.into() }
}

fn view(id: &str, revision: u64) -> Value {
    json!({
        "session_id":id, "revision":revision, "active_window_id":"window-01",
        "windows":[{
            "window_id":"window-01", "label":"Éditeur", "focused_block_id":"pane-100",
            "layers":[{"blocks":[
                {"block_id":"pane-100","label":"作業","flavor":"com.superlogical.terminal.shell"},
                {"block_id":"pane-200","label":"作業","flavor":"com.superlogical.terminal.shell"}
            ]}]
        }]
    })
}

fn draw(picker: &mut Picker) -> Frame {
    let mut frame = Frame::new(AREA.w, AREA.h);
    picker.draw(&mut frame, AREA, SessionView::of(&view("session-01", 8)), "session-01");
    frame
}

fn frame_text(frame: &Frame) -> String {
    (0..frame.rows)
        .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>() + "\n")
        .collect()
}

#[test]
fn attached_window_names_keep_ids_raw_terms_and_other_sessions_separate() {
    let mut picker = Picker::new(1, 1);
    let attached = session("session-01", "Attached");
    let other = session("session-02", "Other");
    picker.set_sessions(vec![attached.clone(), other.clone()], &attached.id);
    picker.start_search();
    let mut local_view = view(&attached.id, 8);
    local_view["windows"].as_array_mut().unwrap().push(json!({"window_id": "window-02", "label": "Second"}));
    let search = picker.search.as_mut().unwrap();
    search.catalogs.insert(attached.id.clone(), Catalog::new(&attached, SessionView::of(&local_view)));
    search.catalogs.insert(other.id.clone(), Catalog::new(&other, SessionView::of(&view(&other.id, 8))));
    let names = HashMap::from([("window-01".into(), "Build".into()), ("window-02".into(), "Build".into())]);
    assert!(picker.decorate_current(&attached.id, Some((8, names.clone())), true));
    assert!(!picker.decorate_current(&attached.id, Some((8, names)), false));

    picker.paste("window build");
    draw(&mut picker);
    let first = picker.chosen().unwrap().target;
    assert_eq!(first.location, Location::Window("window-01".into()));
    picker.move_selection(KeyCode::Down);
    draw(&mut picker);
    let second = picker.chosen().unwrap().target;
    assert_eq!(second.location, Location::Window("window-02".into()));
    assert_eq!(first.session, attached.id);
    assert_eq!(second.session, attached.id);

    picker.stop_search(&attached.id);
    picker.start_search();
    let search = picker.search.as_mut().unwrap();
    search.catalogs.insert(attached.id.clone(), Catalog::new(&attached, SessionView::of(&local_view)));
    let names = HashMap::from([("window-01".into(), "Build".into())]);
    assert!(picker.decorate_current(&attached.id, Some((8, names)), true));
    picker.paste("pane éditeur build pane-100");
    assert!(frame_text(&draw(&mut picker)).contains("Attached / Build"));
    assert_eq!(picker.chosen().unwrap().target.id(), "pane-100");
    assert!(picker.decorate_current(&attached.id, None, false));
    assert!(picker.chosen().is_none());
    assert!(picker.rows().is_empty());
}

#[test]
fn filters_unicode_parents_programs_and_full_ids() {
    let mut picker = Picker::new(1, 1);
    let current = session("session-01", "Atelier");
    picker.set_sessions(vec![current.clone()], &current.id);
    picker.start_search();
    let mut catalog = Catalog::new(&current, SessionView::of(&view(&current.id, 8)));
    let sample =
        Process { name: "python3".into(), script: Some("/fixture/Compilateur.py".into()), ..Process::default() };
    catalog.add_programs(&mut HashMap::from([("pane-200".into(), program_names(&sample))]));
    picker.search.as_mut().unwrap().catalogs.insert(current.id.clone(), catalog);

    picker.paste("ATELIER ÉDITEUR 作業 python3");
    let grid = frame_text(&draw(&mut picker));
    assert!(grid.contains("Pane 作業 · Compilateur.py · Atelier / Éditeur"));
    assert!(!grid.contains("[pane-100]"));
    assert_eq!(picker.chosen().map(|choice| choice.target.id().to_owned()).as_deref(), Some("pane-200"));

    picker.stop_search(&current.id);
    picker.start_search();
    picker.paste("SESSION-01");
    draw(&mut picker);
    assert!(matches!(picker.chosen(), Some(Choice { target: Target { location: Location::Session, .. }, .. })));

    picker.paste(" absent");
    let grid = frame_text(&draw(&mut picker));
    assert!(grid.contains("No matching targets"));
    assert!(picker.chosen().is_none());

    picker.stop_search(&current.id);
    picker.start_search();
    picker.paste("e\u{301}");
    picker.backspace();
    assert_eq!(picker.search.as_ref().unwrap().query, "");
}

#[test]
fn duplicate_labels_keep_the_painted_id_and_stale_views_cannot_replace_it() {
    let a = session("session-01", "Duplicate");
    let b = session("session-02", "Duplicate");
    let mut picker = Picker::new(1, 1);
    picker.set_sessions(vec![a.clone(), b.clone()], &a.id);
    picker.start_search();
    picker.paste("édITEUR 作業");
    let mut announced = Announced::default();
    let search = picker.search.as_mut().unwrap();
    for entry in [&a, &b] {
        assert!(search.apply(
            Update::View(entry.id.clone(), Catalog::new(entry, SessionView::of(&view(&entry.id, 8)))),
            &picker.sessions,
            &announced,
            None,
        ));
    }
    draw(&mut picker);
    picker.move_selection(KeyCode::Down);
    assert!(picker.chosen().is_none(), "a highlight must be painted first");
    draw(&mut picker);
    let Choice { target, revision, .. } = picker.chosen().unwrap();
    assert_eq!((target.session.as_str(), target.id(), revision), ("session-01", "pane-200", 8));

    announced.note(&a.id, 9);
    picker.remove_session(&a.id);
    let search = picker.search.as_mut().unwrap();
    assert!(!search.apply(
        Update::View(a.id.clone(), Catalog::new(&a, SessionView::of(&view(&a.id, 8)))),
        &picker.sessions,
        &announced,
        None,
    ));
    assert!(!search.apply(
        Update::View(b.id.clone(), Catalog::new(&b, SessionView::of(&view(&b.id, 7)))),
        &picker.sessions,
        &announced,
        None,
    ));
    draw(&mut picker);
    assert!(picker.chosen().is_none(), "a matching replacement must never take the old highlight");
    picker.move_selection(KeyCode::Down);
    draw(&mut picker);
    assert_eq!(picker.chosen().unwrap().target.session, b.id);
}

#[test]
fn picker_updates_peer_session_rows_on_the_observer_watermark() {
    let a = session("session-01", "Duplicate");
    let b = session("session-02", "Duplicate");
    let (tx, rx) = mpsc::unbounded_channel();
    let created = |entry: &SessionEntry| json!({"type":"session_created", "payload":{"session":{"session_id":entry.id,"label":entry.label}}});
    let send = |connection, seq, event| {
        tx.send(Event::Server { connection, seq, event, received_at: std::time::Instant::now() }).unwrap();
    };
    send(4, 9, created(&b)); // Queued before the snapshot, already superseded.
    send(3, 20, created(&b)); // Not part of this observer generation.
    let mut inventory = Inventory::new(4, rx, vec![a.clone()], 10);
    let mut picker = Picker::new(1, 1);
    picker.set_sessions(inventory.list.entries.clone(), &a.id);
    assert!(!picker.accept_inventory(inventory.poll(), &a.id));
    picker.start_search();
    picker.paste("duplicate");
    draw(&mut picker);
    assert_eq!(picker.chosen().unwrap().target.session, a.id);

    send(4, 11, created(&b));
    assert!(picker.accept_inventory(inventory.poll(), &a.id));
    assert!(picker.chosen().is_none(), "a changed inventory must be painted first");
    assert!(!inventory.searchable.contains(&b.id), "a live row must not trigger a pane or program scan");
    draw(&mut picker);
    assert_eq!(picker.chosen().unwrap().target.session, a.id);
    picker.move_selection(KeyCode::Down);
    draw(&mut picker);
    assert_eq!(picker.chosen().unwrap().target.session, b.id);

    send(4, 12, json!({"type":"session_destroyed", "payload":{"session_id":b.id}}));
    send(4, 11, created(&b));
    assert!(picker.accept_inventory(inventory.poll(), &a.id));
    assert_eq!(picker.sessions, vec![a.clone()]);
    draw(&mut picker);
    assert!(picker.chosen().is_none(), "a matching row cannot inherit a destroyed row's highlight");
    picker.move_selection(KeyCode::Home);
    draw(&mut picker);
    assert_eq!(picker.chosen().unwrap().target.session, a.id);
}

#[tokio::test]
async fn open_picker_repairs_dropped_inventory_without_rolling_back_live_rows() {
    use crate::app::test_peer::Peer;
    use tokio::time;

    time::timeout(Duration::from_secs(3), async {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) =
            tokio::join!(Control::connect_session_picker_observer(&endpoint), Peer::accept(&listener, 30, false),);
        let (ctl, events) = connected.unwrap();
        let reader = Arc::new(Reader { connection: ctl.connection(), ctl });
        let current = session("session-01", "Lab Current");
        let inventory = Inventory::new(reader.connection, events, vec![current.clone()], 10);
        let mut picker = Picker::new(1, 1);
        picker.set_sessions(vec![current], "session-01");
        picker.observed = Some(Observed { inventory, reader });
        let poll = |picker: &mut Picker| picker.poll("session-01", None, &Announced::default());
        for seq in [11, 12] {
            peer.send(json!({"type":"event", "seq":seq, "payload":{"type":"event_dropped", "payload":{
                "event_type":"session_created"
            }}}))
            .await;
        }
        let read = loop {
            poll(&mut picker);
            if let Ok(read) = time::timeout(Duration::from_millis(20), peer.next()).await {
                break read;
            }
        };
        assert_eq!(read["method"], "session.list");
        peer.send(json!({"type":"event", "seq":13, "payload":{"type":"session_created", "payload":{
            "session":{"session_id":"session-03","label":"Lab Live"}
        }}}))
        .await;
        while !frame_text(&draw(&mut picker)).contains("Lab Live") {
            poll(&mut picker);
            time::sleep(Duration::from_millis(5)).await;
        }
        assert!(time::timeout(Duration::from_millis(30), peer.next()).await.is_err());
        peer.send(json!({"type":"response","id":read["id"],"seq":12,"payload":{"sessions":[
            {"session_id":"session-01","label":"Lab Current"},
            {"session_id":"session-02","label":"Lab Withheld"}
        ]}}))
        .await;
        let followup = loop {
            poll(&mut picker);
            assert!(frame_text(&draw(&mut picker)).contains("Lab Live"));
            if let Ok(read) = time::timeout(Duration::from_millis(20), peer.next()).await {
                break read;
            }
        };
        assert_eq!(followup["method"], "session.list");
        peer.send(json!({"type":"response","id":followup["id"],"seq":13,"payload":{"sessions":[
            {"session_id":"session-01","label":"Lab Current"},
            {"session_id":"session-02","label":"Lab Withheld"},
            {"session_id":"session-03","label":"Lab Live"}
        ]}}))
        .await;
        loop {
            poll(&mut picker);
            let grid = frame_text(&draw(&mut picker));
            assert!(grid.contains("Lab Live"));
            if grid.contains("Lab Withheld") {
                break;
            }
            time::sleep(Duration::from_millis(5)).await;
        }
        assert!(time::timeout(Duration::from_millis(30), peer.next()).await.is_err());
    })
    .await
    .expect("open picker did not repair its inventory");
}

#[tokio::test]
async fn open_target_search_repairs_a_dropped_view_without_showing_a_stale_read() {
    use crate::app::test_peer::Peer;
    use tokio::time;
    time::timeout(Duration::from_secs(3), async {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) =
            tokio::join!(Control::connect_session_picker_observer(&endpoint), Peer::accept(&listener, 30, false),);
        let (ctl, events) = connected.unwrap();
        let reader = Arc::new(Reader { connection: ctl.connection(), ctl });
        let entry = session("session-02", "Lab Peer");
        let inventory = Inventory::new(reader.connection, events, vec![entry.clone()], 10);
        let mut picker = Picker::new(1, 1);
        picker.set_sessions(vec![entry.clone()], "session-01");
        picker.observed = Some(Observed { inventory, reader });
        picker.start_search();
        picker.paste("window");
        let search = picker.search.as_mut().unwrap();
        search.started = true;
        search.catalogs.insert(entry.id.clone(), Catalog::new(&entry, SessionView::of(&view(&entry.id, 8))));
        let poll = |picker: &mut Picker| picker.poll("session-01", None, &Announced::default());
        let dropped_view = |seq| {
            json!({"type":"event","seq":seq,"payload":{
                "type":"event_dropped","payload":{"event_type":"session_view_changed","session_id":entry.id}
            }})
        };
        let sample = |request: &Value, seq, rev, title: &str| {
            let mut view = view(&entry.id, rev);
            view["windows"][0]["label"] = title.into();
            view["windows"][0]["layers"] = json!([]);
            json!({"type":"response","id":request["id"],"seq":seq,"payload":{"view":view}})
        };
        peer.send(dropped_view(11)).await;
        let read = loop {
            poll(&mut picker);
            if let Ok(read) = time::timeout(Duration::from_millis(20), peer.next()).await {
                break read;
            }
        };
        assert_eq!(read["method"], "session.view");
        assert_eq!(read["payload"]["session_id"], entry.id);
        peer.send(dropped_view(12)).await;
        peer.send(sample(&read, 11, 9, "Lab Stale Window")).await;
        let read = loop {
            poll(&mut picker);
            assert!(!frame_text(&draw(&mut picker)).contains("Lab Stale Window"));
            if let Ok(read) = time::timeout(Duration::from_millis(20), peer.next()).await {
                break read;
            }
        };
        peer.send(sample(&read, 12, 10, "Lab New Window")).await;
        loop {
            poll(&mut picker);
            if frame_text(&draw(&mut picker)).contains("Lab New Window") {
                break;
            }
            time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("open search did not repair its view");
}

#[test]
fn picker_disconnect_retires_painted_rows_and_ignores_late_updates() {
    let current = session("session-01", "First");
    let live = session("session-02", "Peer");
    let (tx, rx) = mpsc::unbounded_channel();
    let mut inventory = Inventory::new(4, rx, vec![current.clone()], 10);
    let mut picker = Picker::new(1, 1);
    picker.set_sessions(inventory.list.entries.clone(), &current.id);
    picker.start_search();
    picker.paste("peer");
    let send_created = |seq: u64, entry: &SessionEntry| {
        let event = json!({"type":"session_created", "payload":{
            "session":{"session_id":entry.id,"label":entry.label}
        }});
        tx.send(Event::Server { connection: 4, seq, event, received_at: std::time::Instant::now() }).unwrap();
    };
    send_created(11, &live);
    assert!(picker.accept_inventory(inventory.poll(), &current.id));
    draw(&mut picker);
    assert_eq!(picker.chosen().unwrap().target.session, live.id);
    let old_paint = picker.paint;

    send_created(12, &session("session-03", "Peer too"));
    tx.send(Event::Lost("fixture".into())).unwrap();
    tx.send(Event::Back { resumed: false, connection: 5 }).unwrap();
    let disconnected = inventory.poll();
    assert!(matches!(disconnected, InventoryStatus::Disconnected));
    assert!(picker.accept_inventory(disconnected, &current.id));
    assert!(!picker.accept_inventory(inventory.poll(), &current.id));
    assert!(!picker.accept_inventory(InventoryStatus::Updated(vec![live]), &current.id));
    assert_ne!(picker.paint, old_paint);
    let grid = frame_text(&draw(&mut picker));
    assert!(grid.contains("Session list disconnected; reopen picker"));
    assert!(!grid.contains("[ssion-02]"));
    assert_eq!(picker.search.as_ref().unwrap().query, "peer");
    assert!(!picker.visible());
    assert!(picker.chosen().is_none());
    assert!(picker.numbered(0).is_none());
}

#[test]
fn picker_inventory_without_a_live_sender_is_disconnected() {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut inventory = Inventory::new(4, rx, vec![session("session-01", "First")], 10);
    drop(tx);
    assert!(matches!(inventory.poll(), InventoryStatus::Disconnected));
}

#[test]
fn compact_search_scrolls_to_show_the_selected_exact_row() {
    let mut picker = Picker::new(1, 1);
    let entries = (1..=12).map(|i| session(&format!("s-{i}"), &format!("Fixture {i}"))).collect();
    picker.set_sessions(entries, "s-1");
    picker.start_search();
    picker.move_selection(KeyCode::End);
    let area = Rect { w: 24, h: 3, ..AREA };
    let mut frame = Frame::new(area.w, area.h);
    picker.draw(&mut frame, area, SessionView::of(&Value::Null), "s-1");
    assert!(frame_text(&frame).contains("Fixture 12"));
    assert_eq!(picker.chosen().unwrap().target.session, "s-12");
}

#[test]
fn confirmation_requires_the_pane_in_its_original_window() {
    let target = Target {
        session: "session-01".into(),
        location: Location::Pane { window: "window-01".into(), block: "pane-200".into() },
    };
    let mut result = view("session-01", 8);
    assert!(target.in_view(SessionView::of(&result), false));
    assert!(!target.in_view(SessionView::of(&result), true));
    result["windows"][0]["focused_block_id"] = json!("pane-200");
    assert!(target.in_view(SessionView::of(&result), true));
    result["windows"][0]["window_id"] = json!("window-02");
    result["active_window_id"] = json!("window-02");
    assert!(!target.in_view(SessionView::of(&result), false));
}
