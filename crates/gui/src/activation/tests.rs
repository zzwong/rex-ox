use std::{
    os::unix::{
        ffi::OsStringExt,
        fs::{PermissionsExt, symlink},
    },
    process::Command,
    sync::mpsc as blocking,
    thread,
};

use super::*;

fn private_runtime() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap()
}

fn scope(runtime: &Path) -> Arc<Scope> {
    Scope::open(runtime, "test-scope").unwrap().unwrap()
}

#[test]
fn display_and_profile_key_uses_effective_values_and_os_bytes() {
    let runtime = Path::new("/private/run");
    let key = |env: &[(&str, &str)], changes: &[(usize, OsString)]| {
        let mut roots = ["/home", "/config/settings.json", "/state", "/data", "/rex.sock"].map(|s| Some(s.into()));
        for (i, v) in changes {
            roots[*i] = Some(v.clone());
        }
        scope_key(runtime, |k| env.iter().find(|(name, _)| *name == k).map(|(_, v)| (*v).into()), roots)
    };
    let wl = key(&[("WAYLAND_DISPLAY", "wayland-0")], &[]);
    assert!(wl.is_some());
    assert_eq!(wl, key(&[("WAYLAND_DISPLAY", "/private/run/wayland-0"), ("DISPLAY", ":92")], &[]));
    let x = key(&[("DISPLAY", ":91.0")], &[]);
    for env in
        [vec![("DISPLAY", ":91.1")], vec![("DISPLAY", ":92.0")], vec![("DISPLAY", ":91.0"), ("XDG_SESSION_ID", "2")]]
    {
        assert_ne!(x, key(&env, &[]));
    }
    for i in 0..5 {
        let env = [("DISPLAY", ":91.0")];
        let raw = |b| OsString::from_vec(vec![b'/', b]);
        assert_ne!(x, key(&env, &[(i, raw(0xff))]));
        assert_ne!(key(&env, &[(i, raw(0xff))]), key(&env, &[(i, raw(0xfe))]));
    }
    for env in
        [vec![], vec![("DISPLAY", ":91"), ("WAYLAND_SOCKET", "3")], vec![("DISPLAY", ":91"), ("ZED_HEADLESS", "1")]]
    {
        assert!(key(&env, &[]).is_none());
    }
}

#[test]
fn unsafe_directories_are_not_used_but_long_private_paths_work() {
    let temp = private_runtime();
    let dir = temp.path().join("d".repeat(200));
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Scope::open(&dir, "test-scope").unwrap().is_none());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let alias = temp.path().join("alias");
    symlink(&dir, &alias).unwrap();
    assert!(Scope::open(&alias, "test-scope").unwrap().is_none());
    symlink(&dir, dir.join("unsafe-scope")).unwrap();
    assert!(Scope::open(&dir, "unsafe-scope").is_err());
    let (s, _rt, _entry, rx) = provider(&dir, true);
    let caller = thread::spawn(move || s.elect(None).unwrap().is_none());
    reply(rx, None, HANDLED);
    assert!(caller.join().unwrap());
}

fn provider(dir: &Path, active: bool) -> (Arc<Scope>, tokio::runtime::Runtime, Advertisement, mpsc::Receiver<Request>) {
    let scope = scope(dir);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let (listener, staging) = scope.stage().unwrap();
    let (ad, stop) = scope.advertise(staging, active).unwrap();
    let (tx, rx) = mpsc::channel(1);
    rt.spawn(async move {
        let listener = tokio::net::UnixListener::from_std(listener).unwrap();
        serve(|| async { listener.accept().await.map(|(stream, _)| stream) }, stop, tx).await;
    });
    (scope, rt, ad, rx)
}

#[test]
fn accept_recovers_from_descriptor_exhaustion_with_the_same_advertisement() {
    let dir = private_runtime();
    let scope = scope(dir.path());
    let (listener, staging) = scope.stage().unwrap();
    let (ad, stop) = scope.advertise(staging, true).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let (tx, rx) = mpsc::channel(1);
    let (failed, seen) = blocking::channel();
    let worker = rt.spawn(async move {
        let listener = tokio::net::UnixListener::from_std(listener).unwrap();
        let mut failures = 0;
        serve(
            || {
                let inject_error = failures < 2;
                failures += 1;
                let (listener, failed) = (&listener, &failed);
                async move {
                    if inject_error {
                        failed.send(Instant::now()).unwrap();
                        Err(Errno::MFILE.into())
                    } else {
                        listener.accept().await.map(|(stream, _)| stream)
                    }
                }
            },
            stop,
            tx,
        )
        .await;
    });
    let first = seen.recv_timeout(EXCHANGE).unwrap();
    let second = seen.recv_timeout(EXCHANGE).unwrap();
    assert!(second.duration_since(first) >= Duration::from_millis(90));
    let sender = scope.clone();
    let caller = thread::spawn(move || sender.elect(Some("gesture")).unwrap().is_none());
    reply(rx, Some("gesture"), HANDLED);
    assert!(caller.join().unwrap());
    assert_eq!(scope.candidates().unwrap(), std::slice::from_ref(&ad.path));
    drop(ad);
    rt.block_on(worker).unwrap();
    assert!(scope.candidates().unwrap().is_empty());
}

fn reply(mut rx: mpsc::Receiver<Request>, token: Option<&str>, result: u8) {
    let Request(actual, ack) = rx.blocking_recv().unwrap();
    assert_eq!(actual.as_deref(), token);
    ack.send(result).unwrap();
}

#[test]
fn election_waits_through_publication_and_for_ui_ack() {
    let dir = private_runtime();
    let scope = scope(dir.path());
    let gate = scope.elect(None).unwrap().expect("first caller goes cold");
    let (result, finished) = blocking::channel();
    let (started, ready) = blocking::channel();
    let caller = thread::spawn(move || {
        started.send(()).unwrap();
        result.send(scope.elect(Some("gesture")).map(|gate| gate.is_none())).unwrap();
    });
    ready.recv().unwrap();
    assert!(scope_for_probe(dir.path()).is_err());
    assert!(finished.try_recv().is_err());
    let (_, _rt, _entry, mut incoming) = provider(dir.path(), true);
    drop(gate);
    let Request(token, ack) = incoming.blocking_recv().unwrap();
    assert_eq!(token.as_deref(), Some("gesture"));
    assert!(finished.try_recv().is_err());
    ack.send(HANDLED).unwrap();
    assert!(finished.recv_timeout(EXCHANGE).unwrap().unwrap());
    caller.join().unwrap();
}

fn scope_for_probe(dir: &Path) -> Result<OwnedFd> {
    scope(dir).lock(Instant::now() + Duration::from_millis(40))
}

#[test]
fn focus_order_survives_minimize_and_close_and_gone_does_not_consume_token() {
    let dir = private_runtime();
    let (s, _a, a, mut arx) = provider(dir.path(), true);
    let (_, _b, b, brx) = provider(dir.path(), false);
    let names =
        |s: &Scope| s.candidates().unwrap().into_iter().map(|p| p.file_name().unwrap().to_owned()).collect::<Vec<_>>();
    let (a_name, b_name) = (a.path.file_name().unwrap(), b.path.file_name().unwrap());
    assert_eq!(names(&s), [a_name, b_name]);
    stamp(&b.path, true).unwrap();
    assert_eq!(names(&s), [b_name, a_name]);
    stamp(&a.path, true).unwrap();
    assert_eq!(names(&s), [a_name, b_name]); // No focus-out stamp.
    let caller = thread::spawn(move || s.elect(Some("gesture")).unwrap().is_none());
    let Request(_, gone) = arx.blocking_recv().unwrap();
    drop(a);
    gone.send(GONE).unwrap();
    reply(brx, Some("gesture"), HANDLED);
    assert!(caller.join().unwrap());
    assert_eq!(names(&scope(dir.path())), [b_name]);
    drop(b);
    assert!(scope(dir.path()).candidates().unwrap().is_empty());
}

#[test]
fn socket_ranking_uses_display_focus_order_not_processing_order() {
    let dir = private_runtime();
    let (s, _a, a, _arx) = provider(dir.path(), false);
    let (_, _b, b, _brx) = provider(dir.path(), false);
    let stamp = |entry: &Advertisement, received, order| {
        set_rank(&entry.path, rustix::time::Timespec { tv_sec: received, tv_nsec: 0 }, Some(order)).unwrap();
    };

    stamp(&b, 20, 200);
    stamp(&a, 30, 100);
    let b_in_scope = s.path().join(b.path.file_name().unwrap());
    assert_eq!(s.candidates().unwrap(), [b_in_scope.clone(), a.path.clone()]);

    stamp(&a, 40, 300);
    assert_eq!(s.candidates().unwrap(), [a.path.clone(), b_in_scope]);
}

#[test]
fn lost_and_stalled_replies_do_not_select_a_second_window() {
    for outcome in [None, Some(0xff), Some(HANDLED)] {
        let dir = private_runtime();
        let (_, _fallback, _b, mut fallback) = provider(dir.path(), false);
        let (s, _rt, _entry, mut incoming) = provider(dir.path(), true);
        let caller = thread::spawn(move || s.elect(Some("once")));
        let Request(token, ack) = incoming.blocking_recv().unwrap();
        assert_eq!(token.as_deref(), Some("once"));
        let held = match outcome {
            Some(HANDLED) => Some(ack), // Hold it past the deadline.
            Some(reply) => {
                ack.send(reply).unwrap();
                None
            }
            None => {
                drop(ack); // Lose the reply after submitting the activation.
                None
            }
        };
        let err = caller.join().unwrap().unwrap_err();
        drop(held);
        assert!(err.to_string().contains("not opening another window"));
        assert!(incoming.try_recv().is_err());
        assert!(fallback.try_recv().is_err());
    }
}

#[test]
fn workspace_advertisement_lives_with_the_window_not_its_root() {
    use crate::workspace::tests::{test_workspace_root_at, with_test_clipboard_workspace};
    use gpui_kit::AppContext as _;

    with_test_clipboard_workspace(
        module_path!(),
        "workspace_advertisement_lives_with_the_window_not_its_root",
        |w, app| {
            let dir = private_runtime();
            let s = scope(dir.path());
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
            app.update(|cx| {
                install(Some(s.clone()), None, cx);
                let auxiliary =
                    cx.open_window_sync(Default::default(), |_, cx| cx.new(|_| gpui_kit::EmptyView)).unwrap();
                publish(w, rt.handle(), cx).unwrap();
                let candidates = s.candidates().unwrap();
                assert_eq!(candidates.len(), 1);
                auxiliary.update(cx, |_, window, _| window.activate_window()).unwrap();
                let original = w.entity(cx).unwrap();
                w.update(cx, |ws, window, cx| {
                    assert_ne!(ws.endpoint(), "replacement-host");
                    window.replace_root(cx, |window, cx| {
                        test_workspace_root_at(rt.handle(), "replacement-host", window, cx)
                    });
                })
                .unwrap();
                assert_ne!(original, w.entity(cx).unwrap());
                assert_eq!(w.read(cx).unwrap().endpoint(), "replacement-host");
                assert_eq!(s.candidates().unwrap(), candidates);
                w.update(cx, |_, window, _| window.remove_window()).unwrap();
                assert!(s.candidates().unwrap().is_empty());
            });
        },
    );
}

#[test]
fn presenter_focus_ranks_its_workspace_and_sources_follow_window_close() {
    use crate::workspace::tests::{open_test_workspace, with_test_clipboard_workspace};
    use gpui_kit::AppContext as _;

    with_test_clipboard_workspace(
        module_path!(),
        "presenter_focus_ranks_its_workspace_and_sources_follow_window_close",
        |workspace, app| {
            let dir = private_runtime();
            let s = scope(dir.path());
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
            app.update(|cx| {
                install(Some(s.clone()), None, cx);
                let other = open_test_workspace(rt.handle(), cx);
                publish(workspace, rt.handle(), cx).unwrap();
                publish(other, rt.handle(), cx).unwrap();
                let open_source = |owner: WindowHandle<Workspace>, cx: &mut App| {
                    let source =
                        cx.open_window_sync(Default::default(), |_, cx| cx.new(|_| gpui_kit::EmptyView)).unwrap();
                    source.update(cx, |_, window, cx| watch_presenter(window, owner.into(), cx)).unwrap();
                    source
                };
                let presenter = open_source(workspace, cx);
                let survivor = open_source(workspace, cx);
                let unrelated = open_source(other, cx);
                let (workspace_path, other_path) = {
                    let windows = cx.global_mut::<Windows>();
                    // The headless platform has no native focus keys; inject display events
                    // through the same ranking path as the X11/Wayland readers.
                    windows.entries.get_mut(&workspace.window_id()).unwrap().key = Some(WindowKey::X11(101));
                    windows.entries.get_mut(&other.window_id()).unwrap().key = Some(WindowKey::X11(102));
                    windows.sources.get_mut(&presenter.window_id()).unwrap().key = Some(WindowKey::X11(103));
                    assert_eq!(windows.sources.len(), 3);
                    (
                        windows.entries[&workspace.window_id()].path.clone(),
                        windows.entries[&other.window_id()].path.clone(),
                    )
                };
                let windows = cx.global::<Windows>();
                let received = rustix::time::Timespec { tv_sec: 20, tv_nsec: 0 };
                windows.record(received, &[(WindowKey::X11(101), 100), (WindowKey::X11(102), 200)]);
                assert_eq!(s.candidates().unwrap(), [other_path.clone(), workspace_path.clone()]);
                windows.record(received, &[(WindowKey::X11(103), 300)]);
                assert_eq!(s.candidates().unwrap(), [workspace_path.clone(), other_path.clone()]);
                // A later event for the workspace wins over an earlier presenter event
                // in the same dispatch; neither source gets a separate advertisement.
                windows.record(received, &[(WindowKey::X11(103), 400), (WindowKey::X11(101), 600)]);
                windows.record(received, &[(WindowKey::X11(102), 500)]);
                assert_eq!(s.candidates().unwrap(), [workspace_path, other_path.clone()]);

                presenter.update(cx, |_, window, _| window.remove_window()).unwrap();
                let windows = cx.global::<Windows>();
                assert!(!windows.sources.contains_key(&presenter.window_id()));
                assert!(windows.sources.contains_key(&survivor.window_id()));
                let retained_root = workspace.entity(cx).unwrap();
                workspace.update(cx, |_, window, _| window.remove_window()).unwrap();
                let windows = cx.global::<Windows>();
                assert!(!windows.entries.contains_key(&workspace.window_id()));
                assert!(!windows.sources.contains_key(&survivor.window_id()));
                assert_eq!(windows.sources.len(), 1);
                assert_eq!(windows.sources[&unrelated.window_id()].workspace, other.window_id());
                assert_eq!(s.candidates().unwrap(), [other_path]);
                drop(retained_root);
                survivor.update(cx, |_, window, _| window.remove_window()).unwrap();
                unrelated.update(cx, |_, window, _| window.remove_window()).unwrap();
                other.update(cx, |_, window, _| window.remove_window()).unwrap();
                assert!(cx.global::<Windows>().sources.is_empty());
                assert!(s.candidates().unwrap().is_empty());
            });
        },
    );
}

#[test]
fn rejects_malformed_frames_before_dispatch() {
    let dir = private_runtime();
    let (_, _rt, entry, mut rx) = provider(dir.path(), true);
    assert!(same_user(geteuid().as_raw()));
    assert!(!same_user(geteuid().as_raw() ^ 1));
    for frame in [&[2, 0, 0][..], &[VERSION, 0xff, 0xff], &[VERSION, 0, 1, 0xff], &[VERSION, 0]] {
        let mut stream = UnixStream::connect(&entry.path).unwrap();
        stream.set_read_timeout(Some(EXCHANGE)).unwrap();
        stream.write_all(frame).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn dead_starter_releases_gate_and_dead_published_candidate_is_pruned() {
    const CHILD: &str = "REX_ACTIVATION_TEST_CHILD";
    if let Some(runtime) = std::env::var_os(CHILD) {
        let runtime = PathBuf::from(runtime);
        let scope = scope(&runtime);
        let _gate = scope.lock(Instant::now() + EXCHANGE).unwrap();
        let _published = runtime.join("publish").exists().then(|| {
            let (listener, staging) = scope.stage().unwrap();
            (listener, scope.advertise(staging, true).unwrap())
        });
        fs::write(runtime.join("ready"), []).unwrap();
        loop {
            thread::park();
        }
    }
    for publish in [false, true] {
        let dir = private_runtime();
        if publish {
            fs::write(dir.path().join("publish"), []).unwrap();
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "activation::tests::dead_starter_releases_gate_and_dead_published_candidate_is_pruned"])
            .env(CHILD, dir.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + EXCHANGE;
        while !dir.path().join("ready").exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let busy = scope_for_probe(dir.path());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(dir.path().join("ready").exists());
        assert!(busy.is_err());
        let s = scope(dir.path());
        assert_eq!(s.candidates().unwrap().len(), usize::from(publish));
        if publish {
            let (_, _rt, _ad, incoming) = provider(dir.path(), false);
            let caller = thread::spawn(move || s.elect(None).unwrap().is_none());
            reply(incoming, None, HANDLED);
            assert!(caller.join().unwrap());
            assert_eq!(scope(dir.path()).candidates().unwrap().len(), 1);
        } else {
            let cold = s.elect(None).unwrap().unwrap();
            drop(cold); // First window failed: no publication and no retained gate.
            assert!(s.candidates().unwrap().is_empty());
            assert!(s.elect(None).unwrap().is_some());
        }
    }
}
