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
        [vec![], vec![("DISPLAY", ":91"), ("WAYLAND_SOCKET", "3")], vec![("DISPLAY", ":91"), ("GPUI_HEADLESS", "1")]]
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
    endpoint_provider(dir, Endpoint::Workspace, active)
}

fn endpoint_provider(
    dir: &Path,
    endpoint: Endpoint,
    active: bool,
) -> (Arc<Scope>, tokio::runtime::Runtime, Advertisement, mpsc::Receiver<Request>) {
    let scope = scope(dir);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let (listener, staging) = scope.stage().unwrap();
    let (ad, stop) = scope.advertise(staging, endpoint, active).unwrap();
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
    let (ad, stop) = scope.advertise(staging, Endpoint::Workspace, true).unwrap();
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
    let Request(kind, actual, ack) = rx.blocking_recv().unwrap();
    assert_eq!(kind, RequestKind::Raise);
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
    let Request(kind, token, ack) = incoming.blocking_recv().unwrap();
    assert_eq!(kind, RequestKind::Raise);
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
    let Request(_, _, gone) = arx.blocking_recv().unwrap();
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
    for outcome in [None, Some(0xff), Some(REJECTED), Some(HANDLED)] {
        let dir = private_runtime();
        let (_, _fallback, _b, mut fallback) = provider(dir.path(), false);
        let (s, _rt, _entry, mut incoming) = provider(dir.path(), true);
        let caller = thread::spawn(move || s.elect(Some("once")));
        let Request(kind, token, ack) = incoming.blocking_recv().unwrap();
        assert_eq!(kind, RequestKind::Raise);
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

fn drive_peer<T: Send + 'static>(app: &gpui_kit::TestApp, peer: impl FnOnce() -> T + Send + 'static) -> T {
    let caller = thread::spawn(peer);
    let deadline = Instant::now() + GATE_WAIT;
    while !caller.is_finished() {
        assert!(Instant::now() < deadline);
        app.run_until_parked();
        thread::sleep(Duration::from_millis(2));
    }
    caller.join().unwrap()
}

#[test]
fn background_relaunch_opens_once_and_keeps_the_listener_until_close() {
    use crate::{
        kinetic,
        notify::Notifier,
        settings::Settings,
        workspace::{last_window_quits, tests::with_test_clipboard_workspace, workspace_windows},
    };

    with_test_clipboard_workspace(
        module_path!(),
        "background_relaunch_opens_once_and_keeps_the_listener_until_close",
        |template, app| {
            let dir = private_runtime();
            let s = scope(dir.path());
            let gate = s.elect(None).unwrap().unwrap();
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
            let local = format!("unix://{}/absent.sock", dir.path().display());
            Settings::update_committed(|settings| settings.show_window_on_launch = false).unwrap();
            app.update(|cx| {
                cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
                template.update(cx, |_, window, _| window.remove_window()).unwrap();
                kinetic::configure(true, cx);
                let _notifications = Notifier::install_for_test(dir.path(), "unix:path=/lab/bus", 1, cx);
                assert!(background::wait(rt.handle(), local.clone(), cx).is_err());
                install(Some(s.clone()), None, cx);
                background::wait(rt.handle(), local.clone(), cx).unwrap();
                assert!(cx.windows().is_empty());
                assert!(!last_window_quits(cx));
                assert!(background::waiting(cx));
            });
            let [path]: [PathBuf; 1] = s.candidates().unwrap().try_into().unwrap();
            drop(gate);
            let changed = Settings::update_committed(|settings| {
                settings.scroll_momentum = false;
                settings.tailscale_sign_in_notifications = false;
            })
            .unwrap();
            app.read(|cx| {
                assert!(kinetic::configured_for_test(cx));
                assert!(!Notifier::tailscale_preferences_match(&changed, cx));
            });
            let peer = s.clone();
            assert!(drive_peer(app, move || peer.elect(Some("gesture"))).unwrap().is_none());
            let workspace = app.update(|cx| {
                assert!(!background::waiting(cx));
                assert!(!kinetic::configured_for_test(cx));
                assert!(Notifier::tailscale_preferences_match(&changed, cx));
                assert!(last_window_quits(cx));
                let [window]: [_; 1] = workspace_windows(cx).try_into().unwrap();
                assert_eq!(window.read(cx).unwrap().endpoint(), local);
                window
            });
            let peer = s.clone();
            assert!(drive_peer(app, move || peer.elect(None)).unwrap().is_none());
            assert_eq!(s.candidates().unwrap(), [path]);
            app.update(|cx| {
                assert_eq!(workspace_windows(cx), [workspace]);
                workspace.update(cx, |_, window, _| window.remove_window()).unwrap();
            });
            assert!(s.candidates().unwrap().is_empty());
        },
    );
}

#[test]
fn background_retires_only_for_a_live_workspace_without_raising_it() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "background_retires_only_for_a_live_workspace_without_raising_it",
        |template, app| {
            let dir = private_runtime();
            let s = scope(dir.path());
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            app.update(|cx| {
                cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
                template.update(cx, |_, window, _| window.remove_window()).unwrap();
                install(Some(s.clone()), None, cx);
                background::wait(rt.handle(), "unix:///fixture/absent.sock".into(), cx).unwrap();
            });
            app.run_until_parked();
            let [pending]: [PathBuf; 1] = s.candidates().unwrap().try_into().unwrap();
            let (listener, staging) = s.stage().unwrap();
            let (stale, _stop) = s.advertise(staging, Endpoint::Workspace, true).unwrap();
            drop(listener);
            let gate = s.reserve_restart().unwrap();
            app.advance_clock(Duration::from_secs(6));
            app.run_until_parked();
            assert!(stale.path.exists(), "the watchdog must not probe outside the election lock");
            drop(gate);
            app.advance_clock(Duration::from_secs(6));
            app.run_until_parked();
            assert!(app.read(background::waiting));
            assert_eq!(s.candidates().unwrap(), [pending]);

            let (listener, staging) = s.stage().unwrap();
            let (live, _stop) = s.advertise(staging, Endpoint::Workspace, true).unwrap();
            app.advance_clock(Duration::from_secs(6));
            app.run_until_parked();
            assert_eq!(s.candidates().unwrap(), std::slice::from_ref(&live.path));
            let (mut probe, _) = listener.accept().unwrap();
            assert_eq!(probe.read(&mut [0]).unwrap(), 0, "the probe must not send an activation frame");
        },
    );
}

#[test]
fn losing_the_background_socket_releases_the_keepalive() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "losing_the_background_socket_releases_the_keepalive",
        |existing, app| {
            let dir = private_runtime();
            let s = scope(dir.path());
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            app.update(|cx| {
                install(Some(s.clone()), None, cx);
                background::wait(rt.handle(), "unix:///fixture/absent.sock".into(), cx).unwrap();
                assert!(!crate::workspace::last_window_quits(cx));
            });
            app.run_until_parked();
            fs::remove_file(&s.candidates().unwrap()[0]).unwrap();
            app.advance_clock(Duration::from_secs(6));
            app.run_until_parked();
            app.read(|cx| {
                assert!(crate::workspace::last_window_quits(cx));
                assert!(existing.read(cx).is_ok());
            });
        },
    );
}

#[test]
fn a_workspace_accepts_a_toggle_without_raising_and_quick_stays_reachable_alone() {
    use crate::workspace::tests::{test_workspace_root_at, with_test_clipboard_workspace};
    use gpui_kit::AppContext as _;

    with_test_clipboard_workspace(
        module_path!(),
        "a_workspace_accepts_a_toggle_without_raising_and_quick_stays_reachable_alone",
        |main, app| {
            let dir = private_runtime();
            let s = scope(dir.path());
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
            let other = app.update(|cx| {
                cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
                crate::quick_terminal::install(rt.handle(), format!("unix://{}/absent.sock", dir.path().display()), cx);
                install(Some(s.clone()), None, cx);
                publish(main, rt.handle(), cx).unwrap();
                let other = cx.open_window_sync(Default::default(), |_, cx| cx.new(|_| gpui_kit::EmptyView)).unwrap();
                other.update(cx, |_, window, _| window.activate_window()).unwrap();
                other
            });
            assert_eq!(app.update(|cx| main.is_active(cx)), Some(false));
            let peer = s.clone();
            assert!(drive_peer(app, move || elect_toggle(&peer, "gesture")).unwrap().is_none());
            let quick = app.update(|cx| {
                assert_eq!(main.is_active(cx), Some(false));
                let quick = crate::workspace::workspace_windows(cx)
                    .into_iter()
                    .find(|w| w.read(cx).unwrap().is_quick_terminal())
                    .unwrap();
                let original = quick.entity(cx).unwrap();
                quick
                    .update(cx, |_, window, cx| {
                        window.replace_root(cx, |window, cx| {
                            test_workspace_root_at(rt.handle(), "replacement-host", window, cx)
                        });
                    })
                    .unwrap();
                assert_ne!(original, quick.entity(cx).unwrap());
                quick
            });
            let [path]: [PathBuf; 1] = s.ranked(Endpoint::Quick).unwrap().try_into().unwrap();
            stamp(&path, true).unwrap();
            let [ordinary]: [PathBuf; 1] = s.candidates().unwrap().try_into().unwrap();
            assert!(ordinary.file_name().unwrap().as_bytes().starts_with(b"w-"));
            let peer = s.clone();
            assert!(drive_peer(app, move || peer.elect(None)).unwrap().is_none());
            assert_eq!(app.update(|cx| main.is_active(cx)), Some(true));
            app.update(|cx| {
                other.update(cx, |_, window, _| window.remove_window()).unwrap();
                main.update(cx, |_, window, _| window.remove_window()).unwrap();
                assert_eq!(cx.windows().len(), 1);
            });
            assert!(s.candidates().unwrap().is_empty());
            assert!(s.elect(None).unwrap().is_some());
            assert!(path.exists());
            let stream = UnixStream::connect(&path).unwrap();
            assert_eq!(drive_peer(app, move || exchange(stream, None, Instant::now() + EXCHANGE)).unwrap(), REJECTED);
            app.update(|cx| quick.update(cx, |_, window, _| window.activate_window()).unwrap());
            let peer = s.clone();
            assert!(drive_peer(app, move || elect_toggle(&peer, "")).unwrap().is_none());
            assert!(app.read(|cx| quick.entity(cx).is_err()));
            assert!(!path.exists());
            app.update(|cx| assert_eq!(quick::submit(quick, None, cx), GONE));
        },
    );
}

#[test]
fn closing_quick_owner_rejects_a_second_toggle_during_transfer_cleanup() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "closing_quick_owner_rejects_a_second_toggle_during_transfer_cleanup",
        |main, app| {
            let dir = private_runtime();
            let s = scope(dir.path());
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
            app.update(|cx| {
                install(Some(s.clone()), None, cx);
                crate::quick_terminal::install(rt.handle(), format!("unix://{}/absent.sock", dir.path().display()), cx);
                main.update(cx, |ws, w, cx| ws.command_in(crate::workspace::Command::ToggleQuickTerminal, w, cx))
                    .unwrap();
            });
            let quick = app.update(|cx| {
                let quick = crate::workspace::workspace_windows(cx).into_iter().find(|w| *w != main).unwrap();
                quick
                    .update(cx, |ws, window, cx| {
                        window.activate_window();
                        ws.test_hold_transfer_close(cx);
                    })
                    .unwrap();
                quick
            });
            let [path]: [PathBuf; 1] = s.ranked(Endpoint::Quick).unwrap().try_into().unwrap();
            for expected in [HANDLED, REJECTED] {
                let stream = UnixStream::connect(&path).unwrap();
                let reply = drive_peer(app, move || exchange_frame(stream, &[2, 1, 0, 0], Instant::now() + EXCHANGE));
                assert_eq!(reply.unwrap(), expected);
                assert!(app.read(|cx| quick.read(cx).unwrap().transfer_exit_pending(cx)));
                assert!(path.exists());
            }
            app.update(|cx| quick.update(cx, |_, window, _| window.remove_window()).unwrap());
            assert!(!path.exists());
        },
    );
}

#[test]
fn quick_publication_failure_names_desktop_activation() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "quick_publication_failure_names_desktop_activation",
        |main, app| {
            let dir = private_runtime();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            app.update(|cx| {
                install(Some(scope(dir.path())), None, cx);
                fs::remove_dir(dir.path().join("test-scope")).unwrap();
                crate::quick_terminal::install(rt.handle(), "unix:///fixture/absent.sock".into(), cx);
                main.update(cx, |ws, w, cx| ws.command_in(crate::workspace::Command::ToggleQuickTerminal, w, cx))
                    .unwrap();
            });
            app.read(|cx| {
                let toast = main.read(cx).unwrap().toast.as_ref().unwrap();
                assert_eq!(toast.text.as_ref(), "Could not open Quick Terminal. Desktop activation is unavailable.");
                assert!(toast.danger);
            });
        },
    );
}

#[test]
fn failed_quick_publication_closes_before_attach_but_excluded_processes_can_open() {
    use crate::workspace::QUICK_ATTACH_SUBMISSIONS;

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "failed_quick_publication_closes_before_attach_but_excluded_processes_can_open",
        |_, app| {
            let dir = private_runtime();
            let s = scope(dir.path());
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let open = |cx: &mut App| {
                crate::workspace::open_quick_workspace(
                    rt.handle().clone(),
                    "unix:///fixture/absent.sock".into(),
                    "unix:///fixture/absent.sock".into(),
                    None,
                    &crate::settings::Settings::default(),
                    cx,
                )
            };
            app.update(|cx| {
                install(None, None, cx);
                let excluded = open(cx).unwrap();
                assert!(cx.try_global::<Windows>().is_none());
                excluded.update(cx, |_, window, _| window.remove_window()).unwrap();
            });
            assert_eq!(QUICK_ATTACH_SUBMISSIONS.take(), 1);
            app.update(|cx| {
                install(Some(s.clone()), None, cx);
                fs::remove_dir(dir.path().join("test-scope")).unwrap();
                assert!(open(cx).unwrap_err().is::<Unpublished>());
                assert!(cx.global::<Windows>().quick.is_none());
                assert_eq!(crate::workspace::workspace_windows(cx).len(), 1);
            });
            assert_eq!(QUICK_ATTACH_SUBMISSIONS.take(), 0);
        },
    );
}

fn next_request(rt: &tokio::runtime::Runtime, rx: &mut mpsc::Receiver<Request>) -> Request {
    rt.block_on(async { tokio::time::timeout(EXCHANGE, rx.recv()).await }).unwrap().unwrap()
}

#[test]
fn toggle_frames_accept_split_headers_and_utf8_with_or_without_a_token() {
    let dir = private_runtime();
    let (_, rt, entry, mut rx) = provider(dir.path(), true);
    for token in [None, Some("λ".repeat(TOKEN_LIMIT / 2))] {
        let mut stream = UnixStream::connect(&entry.path).unwrap();
        stream.set_read_timeout(Some(EXCHANGE)).unwrap();
        let bytes = token.as_deref().unwrap_or_default().as_bytes();
        stream.write_all(&[2]).unwrap();
        stream.write_all(&[1, (bytes.len() >> 8) as u8]).unwrap();
        stream.write_all(&[bytes.len() as u8]).unwrap();
        for chunk in bytes.chunks(17) {
            stream.write_all(chunk).unwrap();
        }
        let Request(kind, actual, ack) = next_request(&rt, &mut rx);
        assert_eq!((kind, actual), (RequestKind::ToggleQuick, token));
        ack.send(HANDLED).unwrap();
        let mut reply = [0];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [HANDLED]);
    }
}

#[test]
fn malformed_toggles_and_foreign_peers_never_reach_dispatch() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let uid = geteuid().as_raw();
        for (peer, frame) in [
            (uid ^ 1, &[2, 1, 0, 0][..]),
            (uid, &[3, 1, 0, 0]),
            (uid, &[2, 0, 0, 0]),
            (uid, &[2, 2, 0, 0]),
            (uid, &[2, 1, 0]),
            (uid, &[2, 1, 0, 2, b'a']),
            (uid, &[2, 1, 0, 1, 0xff]),
        ] {
            let (mut sender, mut stream) = tokio::net::UnixStream::pair().unwrap();
            sender.write_all(frame).await.unwrap();
            sender.shutdown().await.unwrap();
            assert!(read_request(&mut stream, peer).await.is_err(), "{frame:?}");
        }
        let (mut sender, mut stream) = tokio::net::UnixStream::pair().unwrap();
        sender.write_all(&[2, 1, 0x10, 1]).await.unwrap();
        // Reject an oversized declaration without waiting for the payload.
        assert!(tokio::time::timeout(EXCHANGE, read_request(&mut stream, uid)).await.unwrap().is_err());
    });
}

#[test]
fn a_full_queue_rejects_a_toggle_before_acceptance() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let (tx, mut rx) = mpsc::channel(1);
        tx.try_send(Request(RequestKind::Raise, None, oneshot::channel().0)).unwrap();
        let (mut sender, stream) = tokio::net::UnixStream::pair().unwrap();
        sender.write_all(&[2, 1, 0, 0]).await.unwrap();
        receive(stream, &tx).await.unwrap();
        assert_eq!(sender.read_u8().await.unwrap(), REJECTED);
        assert_eq!(rx.try_recv().unwrap().0, RequestKind::Raise);
        assert!(rx.try_recv().is_err());
    });
}

// Test peer for the desktop command. A close cannot distinguish a version 1
// reader from a new reader that lost the acknowledgement after submission.
fn elect_toggle(scope: &Scope, token: &str) -> Result<Option<OwnedFd>> {
    let gate = scope.lock(Instant::now() + GATE_WAIT)?;
    let deadline = Instant::now() + EXCHANGE;
    ensure!(token.len() <= TOKEN_LIMIT, "oversized token");
    let mut frame = vec![2, 1];
    frame.extend((token.len() as u16).to_be_bytes());
    frame.extend(token.as_bytes());
    for endpoint in [Endpoint::Quick, Endpoint::Workspace] {
        for path in scope.ranked(endpoint)? {
            remaining(deadline)?;
            let Some(stream) = connect(&path)? else { continue };
            match exchange_frame(stream, &frame, deadline) {
                Ok(HANDLED) => return Ok(None),
                Ok(GONE) => continue,
                Ok(REJECTED) => bail!("toggle rejected"),
                Err(e)
                    if e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                        matches!(
                            e.kind(),
                            std::io::ErrorKind::UnexpectedEof
                                | std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::BrokenPipe
                        )
                    }) =>
                {
                    bail!("Restart Rex Ox to use the Quick Terminal; delivery uncertain")
                }
                _ => bail!("delivery uncertain"),
            }
        }
    }
    Ok(Some(gate))
}

#[test]
fn toggle_prunes_stale_owner_and_only_gone_allows_the_next_workspace() {
    let dir = private_runtime();
    let (s, a, _older, mut older) = provider(dir.path(), false);
    let (_, b, _newer, mut newer) = provider(dir.path(), true);
    let (listener, staging) = s.stage().unwrap();
    let (dead, _stop) = s.advertise(staging, Endpoint::Quick, true).unwrap();
    drop(listener);
    let caller = thread::spawn(move || elect_toggle(&s, "once"));
    let Request(kind, _, gone) = next_request(&b, &mut newer);
    assert_eq!(kind, RequestKind::ToggleQuick);
    assert!(!dead.path.exists());
    gone.send(GONE).unwrap();
    let Request(kind, token, ack) = next_request(&a, &mut older);
    assert_eq!((kind, token.as_deref()), (RequestKind::ToggleQuick, Some("once")));
    ack.send(HANDLED).unwrap();
    assert!(caller.join().unwrap().unwrap().is_none());
}

#[test]
fn two_toggle_elections_share_one_cold_start_and_prefer_the_owner() {
    let dir = private_runtime();
    let s = scope(dir.path());
    let start = Arc::new(std::sync::Barrier::new(2));
    let (tx, results) = blocking::channel();
    let callers = ["first", "second"].map(|token| {
        let (s, start, tx) = (s.clone(), start.clone(), tx.clone());
        thread::spawn(move || {
            start.wait();
            tx.send((token, elect_toggle(&s, token).unwrap())).unwrap();
        })
    });
    let (winner, gate) = results.recv_timeout(EXCHANGE).unwrap();
    let gate = gate.expect("one caller goes cold");
    let (_, rt, _owner, mut quick) = endpoint_provider(dir.path(), Endpoint::Quick, false);
    let (_, _w, _newer, mut ordinary) = provider(dir.path(), true);
    assert!(scope_for_probe(dir.path()).is_err());
    drop(gate);
    let Request(kind, token, ack) = next_request(&rt, &mut quick);
    assert_eq!(kind, RequestKind::ToggleQuick);
    assert!(scope_for_probe(dir.path()).is_err());
    ack.send(HANDLED).unwrap();
    let (other, result) = results.recv_timeout(EXCHANGE).unwrap();
    assert!(result.is_none());
    assert_ne!(winner, other);
    assert_eq!(token.as_deref(), Some(other));
    for caller in callers {
        caller.join().unwrap();
    }
    assert!(ordinary.try_recv().is_err());
}

#[test]
fn incompatible_close_never_launches_raises_or_retries() {
    let dir = private_runtime();
    let (s, rt, _fallback, mut fallback) = provider(dir.path(), false);
    let (old, staging) = s.stage().unwrap();
    let (_ad, _stop) = s.advertise(staging, Endpoint::Workspace, true).unwrap();
    let caller = thread::spawn(move || elect_toggle(&s, "gesture"));
    rt.block_on(async {
        let listener = tokio::net::UnixListener::from_std(old.try_clone().unwrap()).unwrap();
        let (mut stream, _) = tokio::time::timeout(EXCHANGE, listener.accept()).await.unwrap().unwrap();
        let mut header = [0; 3];
        stream.read_exact(&mut header).await.unwrap();
        assert_eq!(header, [2, 1, 0]);
    });
    let error = caller.join().unwrap().unwrap_err().to_string();
    assert!(error.contains("Restart Rex Ox to use the Quick Terminal"));
    assert_eq!(old.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert!(fallback.try_recv().is_err());
}

#[test]
fn rejected_lost_invalid_and_stalled_toggle_replies_stop_election() {
    for outcome in [Some(REJECTED), None, Some(0xff), Some(HANDLED)] {
        let dir = private_runtime();
        let (s, rt, _owner, mut incoming) = endpoint_provider(dir.path(), Endpoint::Quick, false);
        let (_, _w, _workspace, mut fallback) = provider(dir.path(), true);
        let caller = thread::spawn(move || elect_toggle(&s, "once"));
        let Request(kind, token, ack) = next_request(&rt, &mut incoming);
        assert_eq!((kind, token.as_deref()), (RequestKind::ToggleQuick, Some("once")));
        match outcome {
            Some(HANDLED) => {} // Hold past the deadline.
            Some(byte) => ack.send(byte).unwrap(),
            None => drop(ack),
        }
        let error = caller.join().unwrap().unwrap_err().to_string();
        assert!(error.contains(if outcome == Some(REJECTED) { "rejected" } else { "delivery uncertain" }));
        assert!(incoming.try_recv().is_err());
        assert!(fallback.try_recv().is_err());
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
            (listener, scope.advertise(staging, Endpoint::Workspace, true).unwrap())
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
