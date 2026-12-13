use super::{
    test_peer::Peer,
    tests::{answer_program_status, key, no_request, prefix},
    *,
};

const PROCESS: &str = "com.superlogical.terminal.process";
const ACTIONS: [(char, &str); 3] =
    [('c', "session.new_window"), ('|', "session.new_split"), ('F', "session.new_layer")];

fn view(revision: u64, focus: Option<&str>, flavor: &str) -> Value {
    json!({
        "session_id":"s", "revision":revision, "active_window_id":"w",
        "windows":[{"window_id":"w", "focused_block_id":focus, "layers":[{
            "kind":"tiled", "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                "before":{"block_id":"a"}, "after":{"block_id":"b"}}},
            "blocks":[{"block_id":"a", "flavor":flavor}, {"block_id":"b", "flavor":flavor}],
        }]}],
    })
}

fn paint_layout(app: &mut App) {
    // Stamp the shown layout without opening unrelated terminal data streams.
    app.placement = place_window(app.active_window().unwrap(), app.pane_area());
    app.display.frame_drawn(Some(1), app.attachment.revision());
    app.display.publish_target(InputTarget::Layout { connection: 1, epoch: app.display.epoch() }).unwrap();
}

async fn fixture(shown: Value) -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>, tokio::net::TcpListener) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
    let (ctl, _) = connected.unwrap();
    let (data_tx, _) = stream::bounded_channel();
    let (msg_tx, msgs) = mpsc::unbounded_channel();
    let mut app = App::new(endpoint, ctl, "s".into(), (1, shown), (80, 24), data_tx, msg_tx);
    paint_layout(&mut app);
    (app, peer, msgs, listener)
}

fn press(app: &mut App, command: char) {
    prefix(app);
    key(app, KeyCode::Char(command), KeyModifiers::NONE);
}

async fn request(peer: &mut Peer, method: &str) -> Value {
    let request = tokio::time::timeout(Duration::from_secs(5), peer.next()).await.unwrap();
    assert_eq!(request["method"], method);
    request
}

async fn lookup(peer: &mut Peer, block: &str) -> Value {
    let read = request(peer, PROCESS).await;
    assert_eq!(read["payload"], json!({"session_id":"s", "block_id":block, "args":{}}));
    read
}

async fn expect_create(peer: &mut Peer, method: &str, cwd: Option<&str>) -> Value {
    let create = request(peer, method).await;
    let body = &create["payload"];
    assert_eq!(body["session_id"], "s");
    assert_eq!(body["layout"], session::shell_layout(cwd));
    assert!(body["idempotency_key"].is_string());
    match method {
        "session.new_split" => {
            assert_eq!(body["anchor_id"], "a");
            assert_eq!(body["direction"], "horizontal");
            assert_eq!(body["side"], "after");
            assert_eq!(body["focus"], true);
        }
        "session.new_layer" => {
            assert_eq!(body["window_id"], "w");
            assert_eq!(body["bounds"], json!([0.15, 0.12, 0.7, 0.72]));
            assert_eq!(body["focus"], true);
        }
        _ => {}
    }
    create
}

async fn acknowledge(peer: &mut Peer, create: &Value) {
    let reply = if create["method"] == "session.new_split" {
        json!({"anchor_id":"a", "block_ids":["new"], "split_ids":["split"], "revision":3})
    } else {
        json!({"revision":3})
    };
    peer.answer(create, reply).await;
}

async fn shell_cwd(peer: &mut Peer, block: &str, cwd: &str) {
    let read = lookup(peer, block).await;
    peer.answer(&read, json!({"child":{"name":"sh", "cwd":cwd}})).await;
}

#[tokio::test]
async fn new_shells_use_the_source_directory() {
    for (command, method) in ACTIONS {
        let (mut app, mut peer, mut msgs, _) = fixture(view(1, Some("a"), session::SHELL_FLAVOR)).await;
        press(&mut app, command);
        shell_cwd(&mut peer, "a", "/lab/project").await;
        let create = expect_create(&mut peer, method, Some("/lab/project")).await;
        acknowledge(&mut peer, &create).await;
        tokio::time::timeout(Duration::from_secs(2), app.tasks.join_next()).await.unwrap().unwrap().unwrap();
        app.on_msg(msgs.try_recv().unwrap());
        assert!(msgs.try_recv().is_err());
        assert!(app.status.is_none());
        no_request(&mut peer).await;
        app.attachment.control().close();
    }
}

#[tokio::test]
async fn unavailable_directory_uses_the_default_layout() {
    for (reply, (command, method)) in ["error", "no shell", "silent"].into_iter().zip(ACTIONS) {
        let (mut app, mut peer, _, _) = fixture(view(1, Some("a"), session::SHELL_FLAVOR)).await;
        let started = Instant::now();
        press(&mut app, command);
        let read = lookup(&mut peer, "a").await;
        match reply {
            "error" => {
                peer.send(json!({"type":"response", "id":read["id"], "error":{
                    "code":"unsupported_method", "message":"fixture refusal"
                }}))
                .await
            }
            "no shell" => peer.answer(&read, json!({"child":null,"ancestors":[],"foreground":null})).await,
            _ => {}
        }
        let create = expect_create(&mut peer, method, None).await;
        if reply == "silent" {
            assert!(started.elapsed() >= Duration::from_secs(2));
        }
        acknowledge(&mut peer, &create).await;
        no_request(&mut peer).await;
        app.attachment.control().close();
    }
}

#[tokio::test]
async fn custom_or_unfocused_panes_do_not_trigger_a_lookup() {
    for (command, method) in ACTIONS {
        let (mut app, mut peer, _, _) = fixture(view(1, Some("a"), "fixture.custom")).await;
        press(&mut app, command);
        expect_create(&mut peer, method, None).await;
        app.attachment.control().close();
    }
    let (mut app, mut peer, _, _) = fixture(view(1, None, session::SHELL_FLAVOR)).await;
    press(&mut app, 'c');
    expect_create(&mut peer, "session.new_window", None).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn a_focus_move_during_lookup_does_not_retarget_the_split() {
    let (mut app, mut peer, _, _) = fixture(view(1, Some("a"), session::SHELL_FLAVOR)).await;
    press(&mut app, '|');
    let read = lookup(&mut peer, "a").await;
    press(&mut app, '|');
    no_request(&mut peer).await;

    app.on_view(1, view(2, Some("b"), session::SHELL_FLAVOR));
    assert_eq!(app.focused_block().as_deref(), Some("b"));
    answer_program_status(&mut peer, "s", &["a", "b"]).await;
    peer.answer(&read, json!({"child":{"name":"sh", "cwd":"/lab/original"}})).await;
    let create = expect_create(&mut peer, "session.new_split", Some("/lab/original")).await;
    acknowledge(&mut peer, &create).await;
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn each_new_shell_reads_the_directory_again() {
    let (mut app, mut peer, mut msgs, _) = fixture(view(1, Some("a"), session::SHELL_FLAVOR)).await;
    for (revision, cwd) in [(2, "/lab/project"), (3, "/lab/second")] {
        press(&mut app, 'c');
        shell_cwd(&mut peer, "a", cwd).await;
        let create = expect_create(&mut peer, "session.new_window", Some(cwd)).await;
        peer.answer(&create, json!({"revision":revision})).await;
        app.on_msg(msgs.recv().await.unwrap());
        app.on_view(1, view(revision, Some("a"), session::SHELL_FLAVOR));
        paint_layout(&mut app);
        app.finish_painted_shell_create();
        if revision == 2 {
            answer_program_status(&mut peer, "s", &["a", "b"]).await;
            for _ in 0..2 {
                app.on_msg(msgs.recv().await.unwrap());
            }
        }
    }
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn replacement_connection_cannot_inherit_the_reserved_create() {
    for (command, _) in ACTIONS {
        let (mut app, mut first, mut msgs, listener) = fixture(view(1, Some("a"), session::SHELL_FLAVOR)).await;
        press(&mut app, command);
        lookup(&mut first, "a").await;
        press(&mut app, 'h');
        drop(first);
        let mut replacement =
            tokio::time::timeout(Duration::from_secs(5), Peer::accept(&listener, 27, true)).await.unwrap();
        let ctl = app.attachment.control().clone();
        tokio::time::timeout(Duration::from_secs(5), async {
            while ctl.connection() != 2 || !ctl.is_up() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let notice = tokio::time::timeout(Duration::from_secs(5), msgs.recv()).await.unwrap().unwrap();
        app.on_msg(notice);
        no_request(&mut replacement).await;
        app.on_back(2, true);
        assert_eq!(app.status.as_deref(), Some("Commands not run."));
        request(&mut replacement, "session.view").await;
        no_request(&mut replacement).await;
        ctl.close();
    }
}

async fn withheld_create_reply(command: char, method: &str, status: &str) {
    let (mut app, mut peer, mut msgs, _) = fixture(view(1, Some("a"), session::SHELL_FLAVOR)).await;
    press(&mut app, command);
    shell_cwd(&mut peer, "a", "/lab/project").await;
    expect_create(&mut peer, method, Some("/lab/project")).await;
    // Advance only the reply deadline. Socket reads and the no-retry check
    // need real time, and each case needs its own runtime clock.
    tokio::time::pause();
    let notice = tokio::time::timeout(Duration::from_secs(20), msgs.recv()).await.unwrap().unwrap();
    tokio::time::resume();
    app.on_msg(notice);
    assert_eq!(app.status.as_deref(), Some(status));
    let read = request(&mut peer, "session.view").await;
    assert_eq!(read["payload"], json!({"session_id":"s"}));
    peer.answer(&read, view(1, Some("a"), session::SHELL_FLAVOR)).await;
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn unanswered_window_create_reads_the_view_once_and_never_retries() {
    withheld_create_reply('c', "session.new_window", "Window not confirmed. Check the window list.").await;
}

#[tokio::test]
async fn unanswered_split_create_reads_the_view_once_and_never_retries() {
    withheld_create_reply('|', "session.new_split", "Rex did not confirm the new pane. Check the tab.").await;
}

#[tokio::test]
async fn unanswered_float_create_reads_the_view_once_and_never_retries() {
    withheld_create_reply('F', "session.new_layer", "Rex did not confirm the new float. Check the tab.").await;
}
