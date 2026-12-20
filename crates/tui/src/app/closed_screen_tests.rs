use super::{
    tests::{host_bytes, host_reader, no_request, recovery_fixture},
    *,
};

#[tokio::test]
async fn closed_screen_only_offers_undo_after_draw() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, _, mut peer, _, _) = recovery_fixture().await;
        let (mut reader, mut host) = host_reader(&mut app);
        host.write_all(b"\x1dU").unwrap();
        let stale_prefix = reader.recv().await.unwrap();
        let stale_undo = reader.recv().await.unwrap();
        app.show_closed_session();
        host_bytes(&mut app, &mut reader, &mut host, b"\x1dU", 2).await;
        no_request(&mut peer).await;
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.target(), InputTarget::Pane(Some(1)));
        app.on_input(stale_prefix);
        app.on_input(stale_undo);
        no_request(&mut peer).await;
        host_bytes(&mut app, &mut reader, &mut host, b"\x1dU", 2).await;
        let undo = peer.next().await;
        assert_eq!(undo["method"], rex_core::session::close::UNDO_METHOD);
        assert_eq!(undo["payload"], json!({}));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn closed_screen_session_name_opens_the_session_list() {
    let (mut app, _, mut peer, _, _) = recovery_fixture().await;
    let (mut reader, mut host) = host_reader(&mut app);
    app.show_closed_session();
    app.render_to(&mut Vec::new()).unwrap();
    assert_eq!(app.display.target(), InputTarget::Pane(Some(1)));
    assert!(app.painted_tabs.session_end > 0);
    host_bytes(&mut app, &mut reader, &mut host, b"\x1b[<0;1;24M", 1).await;
    assert!(matches!(app.overlay, Some(Overlay::Sessions(_))));
    let list = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(list["method"], "session.list");
    peer.answer(&list, json!({"sessions":[]})).await;
    no_request(&mut peer).await;
}
