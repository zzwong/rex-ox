use std::path::PathBuf;

use x11rb::protocol::{
    xinput,
    xproto::{ClientMessageEvent, SelectionRequestEvent},
};

use super::*;

fn press() -> xinput::ButtonPressEvent {
    xinput::ButtonPressEvent {
        response_type: 35,
        event: 10,
        root: 20,
        time: 42,
        detail: 1,
        deviceid: 2,
        sourceid: 7,
        button_mask: vec![0],
        ..Default::default()
    }
}

fn motion() -> xinput::MotionEvent {
    xinput::MotionEvent { time: 43, detail: 0, root_x: -2 << 16, root_y: 45 << 16, button_mask: vec![2], ..press() }
}

#[test]
fn native_press_excludes_sent_emulated_and_chorded_input() {
    for event in [
        xinput::ButtonPressEvent { response_type: 35 | 128, ..press() },
        xinput::ButtonPressEvent { flags: xinput::PointerEventFlags::POINTER_EMULATED, ..press() },
        xinput::ButtonPressEvent { detail: 3, ..press() },
        xinput::ButtonPressEvent { time: 0, ..press() },
        xinput::ButtonPressEvent { button_mask: vec![4], ..press() },
        xinput::ButtonPressEvent { sourceid: 2, ..press() },
    ] {
        assert!(Press::new(&event).is_none());
    }
}

#[test]
fn held_motion_and_release_belong_to_the_original_window_and_pointer() {
    for invalid in [
        xinput::MotionEvent { response_type: 35 | 128, ..motion() },
        xinput::MotionEvent { flags: xinput::PointerEventFlags::POINTER_EMULATED, ..motion() },
        xinput::MotionEvent { sourceid: 8, ..motion() },
        xinput::MotionEvent { deviceid: 4, ..motion() },
        xinput::MotionEvent { event: 9, ..motion() },
        xinput::MotionEvent { root: 21, ..motion() },
        xinput::MotionEvent { time: 41, ..motion() },
        xinput::MotionEvent { button_mask: vec![], ..motion() },
        xinput::MotionEvent { button_mask: vec![0], ..motion() },
        xinput::MotionEvent { button_mask: vec![6], ..motion() },
        xinput::MotionEvent { button_mask: vec![2, 1], ..motion() },
    ] {
        let mut copy = FileCopy::default();
        copy.track_press(&Event::XinputButtonPress(press()));
        copy.track_press(&Event::XinputMotion(motion()));
        assert_eq!(copy.press.unwrap().motion.unwrap().packed(), 0xfffe_002d);
        copy.track_press(&Event::XinputMotion(invalid));
        copy.track_press(&Event::XinputMotion(motion()));
        assert!(copy.press.is_none());
    }
}

#[test]
fn release_focus_loss_and_destruction_invalidate_the_press() {
    let mut copy = FileCopy::default();
    for event in [
        Event::XinputButtonRelease(xinput::ButtonReleaseEvent { detail: 1, ..motion() }),
        Event::XinputHierarchy(Default::default()),
        Event::FocusOut(xproto::FocusOutEvent { event: 10, ..Default::default() }),
        Event::DestroyNotify(xproto::DestroyNotifyEvent { window: 10, ..Default::default() }),
        Event::UnmapNotify(xproto::UnmapNotifyEvent { window: 10, ..Default::default() }),
    ] {
        copy.track_press(&Event::XinputButtonPress(press()));
        let first = copy.press.unwrap().id;
        copy.track_press(&event);
        assert!(copy.press.is_none());
        copy.track_press(&Event::XinputButtonPress(press()));
        assert_ne!(copy.press.unwrap().id, first);
    }
}

#[test]
fn only_one_absolute_file_or_directory_is_encoded_as_a_complete_uri_list() {
    let path = PathBuf::from("/lab/a b%20#?é");
    let encode = |entries| protocol::payload(&FileDragPaths::new(entries));
    for directory in [false, true] {
        assert_eq!(encode(vec![(path.clone(), directory)]).unwrap(), b"file:///lab/a%20b%2520%23%3F%C3%A9\r\n");
        assert!(encode(vec![(PathBuf::from("relative"), directory)]).is_none());
    }
    assert!(encode(vec![]).is_none());
    assert!(encode(vec![(path.clone(), false), (path, false)]).is_none());
}

fn point(x: i16, time: u32) -> Position {
    Position { x, y: 16, time }
}

#[test]
fn status_is_for_one_position_and_cannot_accept_a_later_release() {
    let now = Instant::now();
    let mut exchange = Exchange::new(point(10, 1), now);
    assert_eq!(exchange.motion(point(11, 2), now), Action::Wait);
    assert_eq!(exchange.motion(point(12, 3), now), Action::Wait);
    assert_eq!(exchange.release(point(12, 4), now), Action::Wait);
    assert_eq!(exchange.status(true, now), Action::Position(point(12, 3)));
    assert!(exchange.drop_time().is_none());
    assert_eq!(exchange.status(false, now), Action::Cancel);
    assert!(exchange.drop_time().is_none());
}

#[test]
fn only_an_accepted_release_at_the_last_position_can_drop_once() {
    let now = Instant::now();
    for release_first in [true, false] {
        let mut exchange = Exchange::new(point(10, 1), now);
        let release = point(10, 2);
        if release_first {
            assert_eq!(exchange.release(release, now), Action::Wait);
            assert_eq!(exchange.status(true, now), Action::Drop(release));
        } else {
            assert_eq!(exchange.status(true, now), Action::Wait);
            assert!(exchange.drop_time().is_none());
            assert_eq!(exchange.release(release, now), Action::Drop(release));
        }
        assert_eq!(exchange.status(true, now), Action::Wait);
        assert_eq!(exchange.drop_time(), Some(2));
        assert_eq!(exchange.deadline(), Some(now + Duration::from_secs(2)));
    }
    let mut exchange = Exchange::new(point(10, 1), now);
    assert_eq!(exchange.status(true, now), Action::Wait);
    assert_eq!(exchange.release(point(11, 2), now), Action::Cancel);
    assert!(exchange.drop_time().is_none());
}

#[test]
fn motion_cannot_extend_a_stalled_reply_or_the_whole_gesture() {
    let now = Instant::now();
    let mut exchange = Exchange::new(point(10, 1), now);
    assert_eq!(exchange.motion(point(11, 2), now + Duration::from_secs(1)), Action::Wait);
    assert_eq!(exchange.deadline(), Some(now + Duration::from_secs(2)));
    let drag =
        Drag { press: Press::new(&press()).unwrap(), visit: None, bytes: Some(vec![1]), expires: now + LIFETIME };
    assert_eq!(drag.deadline(), now + LIFETIME);
}

#[test]
fn ignore_previous_visit_other_target_non_copy_and_refusal() {
    let status =
        |owner, target, flags, action| ClientMessageEvent::new(32, owner, 20u32, [target, flags, 0, 0, action]);
    let ok = |e: ClientMessageEvent| protocol::reply_from(&e, 11, 30) && protocol::accepts_copy(&e, 40);
    assert!(ok(status(11, 30, 3, 40)));
    assert!(!ok(status(10, 30, 3, 40)));
    assert!(!ok(status(11, 31, 3, 40)));
    assert!(!ok(status(11, 30, 2, 40)));
    assert!(!ok(status(11, 30, 1, 41)));
    assert!(!ok(ClientMessageEvent { format: 8, ..status(11, 30, 1, 40) }));
}

#[test]
fn a_helper_window_must_belong_to_the_accepting_connection() {
    use x11rb::protocol::res::Client;
    let clients = [
        Client { resource_base: 0x200000, resource_mask: 0x1fffff },
        Client { resource_base: 0x400000, resource_mask: 0x1fffff },
    ];
    assert!(wire::same_client(&clients, 0x200004, 0x200009));
    assert!(!wire::same_client(&clients, 0x200004, 0x400009));
    assert!(!wire::same_client(&[], 0x200004, 0x200009));
    assert!(!wire::same_client(&clients, 0x600004, 0x600009));
}

#[test]
fn only_one_server_conversion_for_the_drop_can_take_the_path() {
    let valid = SelectionRequestEvent {
        response_type: xproto::SELECTION_REQUEST_EVENT,
        sequence: 0,
        owner: 11,
        requestor: 30,
        selection: 50,
        target: 60,
        property: 70,
        time: 80,
    };
    let mut payload = Some(vec![42]);
    let mut take =
        |request: SelectionRequestEvent, time| protocol::take_payload(&mut payload, &request, 11, 50, 60, time);
    assert!(take(valid, None).is_none());
    for invalid in [
        SelectionRequestEvent { response_type: valid.response_type | 128, ..valid },
        SelectionRequestEvent { owner: 10, ..valid },
        SelectionRequestEvent { requestor: 0, ..valid },
        SelectionRequestEvent { selection: 51, ..valid },
        SelectionRequestEvent { target: 61, ..valid },
        SelectionRequestEvent { property: 0, ..valid },
        SelectionRequestEvent { time: 0, ..valid },
        SelectionRequestEvent { time: 79, ..valid },
    ] {
        assert!(take(invalid, Some(80)).is_none());
    }
    assert_eq!(take(valid, Some(80)), Some(vec![42]));
    assert!(take(valid, Some(80)).is_none());
}
