use super::*;

fn with_hold_test(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut TestApp)) {
    with_hold_test_at(module_path!(), name, test);
}

#[::core::prelude::v1::test]
fn tab_window_resumes_typing_after_an_unanswered_move() {
    with_hold_test("tab_window_resumes_typing_after_an_unanswered_move", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        paint(app, presenter);
        tab_key(app, presenter, "f5", 71, false);
        age(app, owner, surface);
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f6", "press")]));
    });
}

#[::core::prelude::v1::test]
fn tab_window_resumes_typing_after_bad_request() {
    with_hold_test("tab_window_resumes_typing_after_bad_request", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        rt.block_on(refuse_request_with(&mut peer, &focus, "bad_request"));
        pump_messages(&rt, &mut messages, owner, app);
        app.run_until_parked();
        let notice = pane_notice(app, owner, surface);
        age(app, owner, surface);
        drain(app, owner);
        paint(app, presenter);
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f6", "press")]));
        assert_eq!(notice, Some(KEYS_NOT_SENT), "the refusal must wake the hold before its deadline");
    });
}

#[::core::prelude::v1::test]
fn tab_window_resumes_typing_on_a_peers_newer_view() {
    with_hold_test("tab_window_resumes_typing_on_a_peers_newer_view", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        admit(app, owner, hold_view(3, TARGET));
        paint(app, presenter);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        tab_key(app, presenter, "f6", 72, false);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a newer view is not proof of the move");
        age(app, owner, surface);
        drain(app, owner);
        paint(app, presenter);
        tab_key(app, presenter, "f7", 73, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f7", "press")]));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_resumes_at_expiry_if_no_newer_view_is_known() {
    with_hold_test("quick_terminal_resumes_at_expiry_if_no_newer_view_is_known", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        paint_main(app, owner);
        main_key(app, owner, "f5", 71, "press");
        age(app, owner, SurfaceKey::Main);
        main_key(app, owner, "f6", 72, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f6", "press")]));

        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        pump(&rt, &mut messages, owner, app);
        main_key(app, owner, "f7", 73, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a late reply must still raise the floor");
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        main_key(app, owner, "f8", 74, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f8", "press")]));
    });
}

fn main_held_repeats_follow_press(name: &str, quick: bool) {
    with_hold_test(name, move |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, quick);
        main_key(app, owner, "f5", 71, "press");
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        main_key(app, owner, "f5", 71, "repeat");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        drain(app, owner);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press"), (ALT, "f5", "repeat")]));
        main_key(app, owner, "f5", 71, "repeat");
        main_key(app, owner, "f5", 71, "release");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "repeat"), (ALT, "f5", "release")]));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_held_repeats_follow_the_press() {
    main_held_repeats_follow_press("quick_terminal_held_repeats_follow_the_press", true);
}

#[::core::prelude::v1::test]
fn main_with_presenters_held_repeats_follow_the_press() {
    main_held_repeats_follow_press("main_with_presenters_held_repeats_follow_the_press", false);
}

#[::core::prelude::v1::test]
fn pane_window_held_repeats_follow_the_press() {
    with_hold_test("pane_window_held_repeats_follow_the_press", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = pane_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        tab_key(app, presenter, "f5", 71, true);
        tab_release(app, presenter, "f5", 71);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, split_float_view(2, ALT, true));
        assert_eq!(
            rt.block_on(keys_sent(&mut peer)),
            key_list(&[(ALT, "f5", "press"), (ALT, "f5", "repeat"), (ALT, "f5", "release")])
        );
    });
}
