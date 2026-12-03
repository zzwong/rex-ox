use super::{oldest_session, startup_argv_for};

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
