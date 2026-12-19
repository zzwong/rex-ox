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
