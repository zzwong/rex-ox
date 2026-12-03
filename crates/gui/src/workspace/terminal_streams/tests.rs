use super::{HashMap, Pane, record_stream_close};

#[::core::prelude::v1::test]
fn stream_close_preserves_only_the_recorded_snapshot_error() {
    let mut pane = Pane::new(1).unwrap();
    pane.feed(b"not a snapshot");
    let snapshot_error = pane.error.as_ref().unwrap();
    let block = "a".to_owned();
    let why = "stream closed";
    let mut errors = HashMap::from([(block.clone(), snapshot_error.clone())]);

    record_stream_close(&mut errors, block.clone(), why.into(), Some(&pane));
    assert_eq!(&errors[&block], snapshot_error);

    errors.insert(block.clone(), "terminal initialization failed".into());
    record_stream_close(&mut errors, block.clone(), why.into(), Some(&pane));
    assert_eq!(errors[&block], why);

    errors.clear();
    record_stream_close(&mut errors, block.clone(), why.into(), None);
    assert_eq!(errors[&block], why);
}

#[::core::prelude::v1::test]
fn repair_retires_receipt_probe() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
    use rex_core::stream::StreamPhase;

    with_test_workspace(module_path!(), "repair_retires_receipt_probe", |workspace, cx| {
        workspace
            .update(cx, |ws, _, cx| {
                let (_rt, _peer) = install_test_terminal_peer(ws);
                ws.ensure_stream("b1");
                let old = ws.streams["b1"].receipt.observer();
                let handle = ws.streams["b1"].cancel.clone();
                let destination = ws.receipt_destination(workspace.window_id(), cx.entity_id());
                ws.start_receipt(destination, cx).unwrap();
                old(StreamPhase::TransportSilent);
                ws.repair_closed_stream("b1".into(), handle.clone());
                let live = ws.streams["b1"].receipt.observer();
                old(StreamPhase::Resumed);
                live(StreamPhase::SnapshotOpened);
                let phases = |text: String| {
                    text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1.to_owned()).collect::<Vec<_>>()
                };
                assert_eq!(
                    phases(ws.copy_receipt().unwrap()),
                    ["connected C1", "S1 data transport silent", "S2 snapshot stream opened"]
                );
                ws.clear_receipt();
                live(StreamPhase::Ended);
                ws.start_receipt(destination, cx).unwrap();
                old(StreamPhase::Resumed);
                live(StreamPhase::WaitingForControl);
                assert_eq!(phases(ws.copy_receipt().unwrap()), ["connected C1", "S1 waiting for control"]);
            })
            .unwrap();
    });
}
