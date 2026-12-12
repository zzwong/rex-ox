use serde_json::json;

use super::{oldest_session, startup_argv_for};
use crate::workspace::{
    Command, Msg, Ordered,
    tests::{
        bootstrap_test_control, bootstrap_test_display, show_test_snapshot, test_control_peer, with_test_workspace,
    },
};

#[::core::prelude::v1::test]
fn a_confirmed_new_tab_needs_an_admitted_view_and_no_later_choice() {
    with_test_workspace(
        module_path!(),
        "a_confirmed_new_tab_needs_an_admitted_view_and_no_later_choice",
        |handle, app| {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let (ctl, _, _peer) = runtime.block_on(test_control_peer());
            handle
                .update(app, |ws, _, cx| {
                    bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                    bootstrap_test_display(ws, "session", ctl.connection());
                    let tabs = json!({"session_id": "session", "revision": 1, "active_window_id": "main", "windows": [
                        {"window_id": "main"}, {"window_id": "presented"}, {"window_id": "peer"},
                    ]});
                    show_test_snapshot(ws, tabs.clone());
                    ws.open_test_presenter("presented", cx);
                    let (tx, mut worker) = crate::workspace::ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    for (revision, reply_first, later_choice) in [(2, true, false), (3, false, false), (4, false, true)]
                    {
                        ws.choose_main_tab("main");
                        ws.command(Command::NewTab, cx);
                        let Ordered::NewShell { pick: Some(navigation), .. } = worker.try_recv().unwrap() else {
                            panic!("New Tab must record the initiating choice");
                        };
                        assert!(ws.main_tab_creation_pending());
                        let tab = format!("created-{revision}");
                        let mut admitted = tabs.clone();
                        admitted["revision"] = json!(revision);
                        admitted["active_window_id"] = json!("peer");
                        admitted["windows"].as_array_mut().unwrap().push(json!({"window_id": tab}));
                        let reply = |ws: &crate::workspace::Workspace| Msg::MainTabCreated {
                            control_id: ws.incarnation(),
                            connection: ctl.connection(),
                            navigation,
                            created: Some((tab.clone(), revision)),
                        };
                        if reply_first {
                            ws.on_msg(reply(ws), cx);
                            assert_eq!(ws.main_tab_id(), Some("main"));
                            assert!(ws.main_tab_creation_pending());
                        }
                        if later_choice {
                            ws.selecting_focus();
                            ws.choose_main_tab("peer");
                        }
                        ws.on_view(admitted);
                        if !reply_first {
                            assert_eq!(ws.main_tab_id(), Some(if later_choice { "peer" } else { "main" }));
                            ws.on_msg(reply(ws), cx);
                        }
                        assert_eq!(ws.main_tab_id(), Some(if later_choice { "peer" } else { tab.as_str() }));
                        assert!(!ws.main_tab_creation_pending());
                    }
                })
                .unwrap();
            ctl.close();
        },
    );
}

#[::core::prelude::v1::test]
fn startup_command_is_selected_by_destination_not_socket_transport() {
    let local = "/lab/local.sock";
    let value = "printf 'two words'";
    let expected = Some(vec!["printf".to_owned(), "two words".to_owned()]);
    assert_eq!(startup_argv_for(local, local, value), expected);
    assert_eq!(startup_argv_for("unix:///lab/local.sock", local, value), expected);
    for remote in ["unix:///lab/remote.sock", "http://127.0.0.1:4321", "ssh://terminal.example"] {
        assert_eq!(startup_argv_for(remote, local, value), None);
        if !rex_core::server::is_local(remote) {
            assert_eq!(startup_argv_for(remote, remote, value), None);
        }
    }
    assert_eq!(startup_argv_for(local, local, "  "), None);
    assert_eq!(startup_argv_for(local, local, "'"), None);
}

#[tokio::test]
async fn default_folder_without_search_permission_falls_back_with_a_notice() {
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let folder = path.to_str().unwrap();
    let original = path.metadata().unwrap().permissions();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400)).unwrap();
    let (cwd, notice) = super::resolve_new_session_folder(Some(folder)).await;
    std::fs::set_permissions(path, original).unwrap();

    assert_eq!(cwd, None);
    assert_eq!(
        notice,
        Some(format!("Default folder “{folder}” isn’t available. The session starts in the server's default folder."))
    );
}

#[::core::prelude::v1::test]
fn windows_replacing_the_last_session_all_keep_the_oldest() {
    let a = "session:01a20ae1-6c2c-75c1-b212-385653cc1814".to_owned();
    let b = "session:01a20ae1-6c4d-7eae-8537-513db64b2dbf".to_owned();
    let listed = vec![a.clone(), b.clone()];
    assert_eq!(oldest_session(&a, &listed), a);
    assert_eq!(oldest_session(&b, &listed), a);
    // Listing failed or came back before the other window's create.
    assert_eq!(oldest_session(&b, &[]), b);
}
