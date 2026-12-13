//! The host check before Quick Terminal opens, run to completion against a
//! fixture server and a stand-in for ssh.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Instant,
};

use futures::{SinkExt, StreamExt};
use gpui_kit::TestApp;
use serde_json::{Value, json};
use tokio::{runtime::Runtime, sync::watch};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::tests::{accept_test_stream, with_test_clipboard_workspace_configured_at};

type View = WindowHandle<Workspace>;
const LOCAL: &str = "unix:///fixture/local.sock";
const MAIN: &str = "unix:///fixture/main.sock";

/// Stands in for ssh's forward. Files in its folder choose what it does:
/// `ask` asks a question and waits, `untrusted` fails on an unknown host key,
/// `changed` on a changed one, `denied` refuses the login, and otherwise the
/// forward comes up once `open` exists.
const FAKE_SSH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
printf '%s\n' "$$" >> "$dir/calls"
prev=
spec=
for arg; do
  [ "$prev" = -L ] && spec=$arg
  prev=$arg
done
[ -n "$spec" ] || { echo 'ssh: unexpected call' >&2; exit 255; }
if [ -e "$dir/ask" ]; then
  printf '%s\n%s\n' "$REX_ASKPASS_SOCKET" "$REX_ASKPASS_CONTEXT" > "$dir/asking.tmp"
  mv "$dir/asking.tmp" "$dir/asking"
  exec sleep 30
fi
if [ -e "$dir/untrusted" ]; then
  printf '%s\n' 'No ED25519 host key is known for fixture.invalid and you have requested strict checking.' \
    'Host key verification failed.' >&2
  exit 255
fi
if [ -e "$dir/changed" ]; then
  printf '%s\n' '@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@' 'Host key verification failed.' >&2
  exit 255
fi
if [ -e "$dir/denied" ]; then
  printf '%s\n' 'fixture@fixture.invalid: Permission denied (publickey).' >&2
  exit 255
fi
while [ ! -e "$dir/open" ]; do sleep 0.05; done
ln -s "$(printf %s "$spec" | cut -d: -f2-)" "$(printf %s "$spec" | cut -d: -f1)"
exec sleep 60
"#;

fn fixture(name: &str, test: impl FnOnce(View, &mut TestApp, &Runtime, &Path)) {
    with_test_clipboard_workspace_configured_at(
        module_path!(),
        name,
        MAIN,
        |child, home| {
            let bin = home.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("ssh"), FAKE_SSH).unwrap();
            std::fs::set_permissions(bin.join("ssh"), std::fs::Permissions::from_mode(0o700)).unwrap();
            child.env("REX_SSH_COMMAND", bin.join("ssh"));
        },
        |main, app| {
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            app.update(|cx| install(rt.handle(), LOCAL.into(), cx));
            test(main, app, &rt, &home);
        },
    );
}

/// Answers `session.list` on `socket` once `gate` is open, and reports each request.
fn serve(rt: &Runtime, socket: &Path, gate: watch::Receiver<bool>) -> mpsc::Receiver<()> {
    let listener = {
        let _entered = rt.enter();
        tokio::net::UnixListener::bind(socket).unwrap()
    };
    let (asked, lists) = mpsc::channel();
    rt.spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (mut gate, asked) = (gate.clone(), asked.clone());
            tokio::spawn(async move {
                let mut ws = accept_test_stream(stream, false).await;
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let request: Value = serde_json::from_str(text.as_str()).unwrap();
                    if request["method"] != "session.list" {
                        continue;
                    }
                    let _ = asked.send(());
                    let _ = gate.wait_for(|open| *open).await;
                    let reply = json!({"type":"response", "id":request["id"], "seq":0, "payload":{"sessions":[]}});
                    if ws.send(Message::text(reply.to_string())).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    lists
}

fn select_hosts(addresses: &[&str]) {
    let hosts: Vec<Value> = addresses
        .iter()
        .enumerate()
        .map(|(i, address)| json!({"id": format!("h{i}"), "name": format!("Lab {i}"), "address": address}))
        .collect();
    let hosts = Settings::parse_json(&json!({ "remote_hosts": hosts }));
    Settings::update_committed(|s| {
        s.remote_hosts = hosts.remote_hosts;
        s.quick_terminal_host = QuickTerminalHost::configured(&s.remote_hosts[0]);
    })
    .unwrap();
}

fn press(source: View, app: &mut TestApp) -> bool {
    let scheduled = app.update(|cx| toggle(Trigger { source: Some(source), wayland_token: None, x11_time: None }, cx));
    app.run_until_parked();
    scheduled
}

fn quick(app: &mut TestApp) -> Option<View> {
    app.update(|cx| cx.global::<Controller>().handle())
}

fn opened_on(app: &mut TestApp) -> String {
    let view = quick(app).expect("Quick Terminal is open");
    app.update(|cx| view.read(cx).unwrap().endpoint().to_owned())
}

/// Runs the app and the controller runtime until `done`.
fn settle(rt: &Runtime, app: &mut TestApp, what: &str, mut done: impl FnMut(&mut TestApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.run_until_parked();
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "{what}");
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
    }
}

fn hide(rt: &Runtime, app: &mut TestApp) {
    let view = quick(app).unwrap();
    app.update(|cx| view.update(cx, |_, window, _| window.activate_window()).unwrap());
    app.run_until_parked();
    assert!(press(view, app));
    settle(rt, app, "Quick Terminal hides", |app| quick(app).is_none());
}

fn opening(main: View, app: &mut TestApp) -> bool {
    app.update(|cx| main.update(cx, |_, window, cx| opening_from(window, cx)).unwrap())
}

#[test]
fn a_completed_check_opens_the_host_with_no_window_connected_to_it() {
    fixture("a_completed_check_opens_the_host_with_no_window_connected_to_it", |main, app, rt, home| {
        let socket = home.join("remote.sock");
        let (_gate, open) = watch::channel(true);
        let lists = serve(rt, &socket, open);
        let remote = format!("unix://{}", socket.display());
        select_hosts(&[&remote]);
        app.update(|cx| assert!(!connected(&remote, cx)));
        assert!(press(main, app));
        assert!(quick(app).is_none(), "the window waits for the check");
        settle(rt, app, "the check opens Quick Terminal", |app| quick(app).is_some());
        assert!(lists.try_recv().is_ok(), "the check asked the host");
        assert_eq!(opened_on(app), remote);
        let view = quick(app).unwrap();
        app.update(|cx| assert!(view.read(cx).unwrap().toast.is_none()));
    });
}

#[test]
fn a_change_during_the_check_opens_this_computer() {
    fixture("a_change_during_the_check_opens_this_computer", |main, app, rt, home| {
        let socket = home.join("remote.sock");
        let (gate, open) = watch::channel(false);
        let lists = serve(rt, &socket, open);
        let remote = format!("unix://{}", socket.display());
        let other = format!("unix://{}", home.join("other.sock").display());
        for change in ["none", "host", "paused", "disconnected"] {
            select_hosts(&[&remote, &other]);
            gate.send_replace(false);
            assert!(press(main, app));
            settle(rt, app, "the check reaches the host", |_| lists.try_recv().is_ok());
            match change {
                "host" => Settings::update_committed(|s| {
                    s.quick_terminal_host = QuickTerminalHost::configured(&s.remote_hosts[1]);
                })
                .map(drop)
                .unwrap(),
                "paused" => Settings::update_committed(|s| s.remote_hosts[0].paused = true).map(drop).unwrap(),
                "disconnected" => assert!(crate::host_link::disconnect(&remote)),
                _ => {}
            }
            gate.send_replace(true);
            settle(rt, app, change, |app| quick(app).is_some());
            let expected = if change == "none" { remote.as_str() } else { LOCAL };
            assert_eq!(opened_on(app), expected, "{change}");
            hide(rt, app);
            crate::host_link::reconnect(&remote);
            while lists.try_recv().is_ok() {}
        }
    });
}

#[test]
fn a_second_toggle_cancels_the_check() {
    fixture("a_second_toggle_cancels_the_check", |main, app, rt, home| {
        let socket = home.join("remote.sock");
        let (gate, open) = watch::channel(false);
        let lists = serve(rt, &socket, open);
        let remote = format!("unix://{}", socket.display());
        select_hosts(&[&remote]);
        assert!(press(main, app));
        settle(rt, app, "the check reaches the host", |_| lists.try_recv().is_ok());
        assert!(opening(main, app));
        assert!(press(main, app), "the second toggle is accepted");
        assert!(!opening(main, app), "keys reach the source again");
        gate.send_replace(true);
        rt.block_on(async { tokio::time::sleep(CHECK * 2).await });
        app.run_until_parked();
        assert!(quick(app).is_none());
        app.update(|cx| {
            assert!(workspace::workspace_windows(cx).iter().all(|w| !w.read(cx).unwrap().is_quick_terminal()));
        });
        assert!(press(main, app));
        settle(rt, app, "the next toggle opens Quick Terminal", |app| quick(app).is_some());
        assert_eq!(opened_on(app), remote);
    });
}

fn ssh_address(home: &Path) -> String {
    format!("ssh://lab@fixture.invalid{}", home.join("remote.sock").display())
}

fn calls(home: &Path) -> Vec<u32> {
    std::fs::read_to_string(home.join("bin/calls")).unwrap_or_default().lines().map(|l| l.parse().unwrap()).collect()
}

fn ended(pid: u32) -> bool {
    // A killed child stays a zombie until the runtime reaps it.
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map_or(true, |stat| stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')))
}

#[test]
fn a_slow_ssh_forward_finishes_after_the_check_for_the_next_open() {
    fixture("a_slow_ssh_forward_finishes_after_the_check_for_the_next_open", |main, app, rt, home| {
        let (_gate, open) = watch::channel(true);
        let lists = serve(rt, &home.join("remote.sock"), open);
        let address = ssh_address(home);
        select_hosts(&[&address]);
        let started = Instant::now();
        assert!(press(main, app));
        settle(rt, app, "the check gives up", |app| quick(app).is_some());
        assert!(started.elapsed() >= SSH_CHECK, "an SSH host gets the longer check");
        assert_eq!(opened_on(app), LOCAL);
        assert!(rex_core::ssh::existing_local_socket(&address).is_none());

        std::fs::write(home.join("bin/open"), "").unwrap();
        settle(rt, app, "the forward finishes after the check", |_| {
            rex_core::ssh::existing_local_socket(&address).is_some() && lists.try_recv().is_ok()
        });
        hide(rt, app);
        assert!(rex_core::ssh::existing_local_socket(&address).is_some(), "hiding keeps the forward");

        assert!(press(main, app));
        settle(rt, app, "the next open uses the forward", |app| quick(app).is_some());
        assert_eq!(opened_on(app), address);
        assert_eq!(calls(home).len(), 1, "one forward serves both opens");
    });
}

#[test]
fn an_ssh_question_during_the_check_opens_the_host_to_ask_there() {
    fixture("an_ssh_question_during_the_check_opens_the_host_to_ask_there", |main, app, rt, home| {
        let _questions = crate::askpass::listen(rt.handle()).unwrap();
        std::fs::write(home.join("bin/ask"), "").unwrap();
        let address = ssh_address(home);
        select_hosts(&[&address]);
        let started = Instant::now();
        assert!(press(main, app));
        settle(rt, app, "ssh asks", |_| home.join("bin/asking").exists());
        let asking = std::fs::read_to_string(home.join("bin/asking")).unwrap();
        let (socket, context) = asking.trim_end().split_once('\n').unwrap();
        assert!(context.starts_with("check:"), "{context}");
        let answer = rt.block_on(async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
            let request = json!({"prompt": "lab@fixture.invalid's password: ", "context": context});
            stream.write_all(format!("{request}\n").as_bytes()).await.unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.unwrap();
            answer
        });
        assert_eq!(answer, "", "the check answers nothing, so ssh cancels");
        settle(rt, app, "Quick Terminal opens on the host", |app| quick(app).is_some());
        assert!(started.elapsed() < SSH_CHECK, "the question ends the check");
        assert_eq!(opened_on(app), address);
        let check = calls(home)[0];
        settle(rt, app, "the check's ssh stops", |_| ended(check));
    });
}

#[test]
fn an_untrusted_ssh_host_key_opens_the_host_to_review_it_there() {
    fixture("an_untrusted_ssh_host_key_opens_the_host_to_review_it_there", |main, app, rt, home| {
        std::fs::write(home.join("bin/untrusted"), "").unwrap();
        let address = ssh_address(home);
        select_hosts(&[&address]);
        assert!(press(main, app));
        settle(rt, app, "Quick Terminal opens on the host", |app| quick(app).is_some());
        assert_eq!(opened_on(app), address);
    });
}

fn opens_the_host_to_show(name: &str, marker: &'static str) {
    fixture(name, |main, app, rt, home| {
        std::fs::write(home.join("bin").join(marker), "").unwrap();
        let address = ssh_address(home);
        select_hosts(&[&address]);
        assert!(press(main, app));
        settle(rt, app, "Quick Terminal opens on the host", |app| quick(app).is_some());
        assert_eq!(opened_on(app), address);
    });
}

#[test]
fn a_changed_ssh_host_key_opens_the_host_to_show_it_there() {
    opens_the_host_to_show("a_changed_ssh_host_key_opens_the_host_to_show_it_there", "changed");
}

#[test]
fn a_refused_ssh_login_opens_the_host_to_show_it_there() {
    opens_the_host_to_show("a_refused_ssh_login_opens_the_host_to_show_it_there", "denied");
}
