use super::*;
use crate::app::tests::no_request;

#[tokio::test]
async fn reconnecting_mouse_keeps_local_scrollback_and_selection_without_requests() {
    let (mut app, _, mut peer, _, _) = fixture().await;
    data_chunk(&mut app, 2, "right", b"Lab scrollback\r\n".repeat(80));
    app.on_lost("Lab connection lost".into());
    app.render_to(&mut Vec::new()).unwrap();
    assert_eq!(app.display.target(), InputTarget::Pane(None));
    let pane = app.terminals.pane("right").unwrap();
    assert!(pane.ready() && pane.mouse_tracking());
    assert!(pane.scrolled().is_none());

    mouse(&mut app, MouseEventKind::ScrollUp, 43);
    assert_eq!(app.terminals.pane("right").unwrap().scrolled().map(|(above, _)| above), Some(3));
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 43);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 46);
    assert_eq!(app.selection.as_deref(), Some("right"));
    assert_eq!(app.terminals.pane("right").unwrap().selection_text().as_deref(), Some("b sc"));

    app.drag = None;
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 40);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 44);
    mouse(&mut app, MouseEventKind::Moved, 44);
    assert!(app.drag.is_none());
    assert!(app.pointer.capture.is_none());
    assert!(app.pending_pointer_focus().is_none());
    no_request(&mut peer).await;
}
