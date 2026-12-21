use super::*;
use crate::{keys, workspace::keyboard::KeyRepeat};
use rex_core::input::PhysicalKey;

#[::core::prelude::v1::test]
fn quick_terminal_wayland_alt_repeats_keep_the_held_press_shift() {
    with_hold_test_at(module_path!(), "quick_terminal_wayland_alt_repeats_keep_the_held_press_shift", |owner, app| {
        let MainMove { rt, mut peer, mut messages, focus, .. } = main_move(owner, app, true);
        let surface = SurfaceKey::Main;
        let code = 38;
        let mut keystroke = Keystroke::parse("alt-shift-a").unwrap();
        keystroke.key_char = Some("A".into());
        let pressed = Some(keys::test_physical("key_a", true, Some('a')));
        let live = Some(keys::test_physical("key_a", false, Some('a')));
        let repeat = KeyDownEvent { keystroke: keystroke.clone(), is_held: true, prefer_character_input: false };
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    ws.surface.focus.focus(window, cx);
                    terminal_keys::TEST_DOWN.set(Some(code));
                    // The test compositor is not Wayland, so seed the repeat record its press would create.
                    ws.remember_key(&keystroke, pressed, KeyRepeat::Terminal { alt_press_shift: Some(true) });
                    let keys::Route::Key(key) = keys::route(&keystroke, pressed) else {
                        panic!("expected Alt+Shift+A")
                    };
                    ws.send_key_with_prefix(key, &[], Some(PhysicalKey { code, pair_release: true }), cx);
                    ws.clear_key_repeat();
                    ws.on_key_down_presenter(&repeat, live, window, cx);
                    terminal_keys::TEST_DOWN.set(None);
                })
                .unwrap()
        });
        assert_eq!(hold_len(app, owner, surface), Some(2));
        rt.block_on(expect_nothing(&mut peer));

        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        assert_eq!(hold_len(app, owner, surface), None);
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    terminal_keys::TEST_DOWN.set(Some(code));
                    ws.on_key_down_presenter(&repeat, live, window, cx);
                    terminal_keys::TEST_DOWN.set(None);
                })
                .unwrap()
        });

        let chords = rt.block_on(async {
            let mut chords = Vec::new();
            for action in ["press", "repeat", "repeat"] {
                let request = next_input(&mut peer).await;
                assert_eq!(request["method"], "client.key", "{request}");
                assert_eq!(request["payload"]["block_id"], ALT, "{request}");
                let key = &request["payload"]["key"];
                assert_eq!(key["action"], action);
                assert_eq!(key["key"], "key_a");
                assert_eq!(key["text"], "A");
                chords.push((key["mods"].clone(), key["consumed_mods"].clone()));
                answer_request(&mut peer, &request, json!({"handled": false})).await;
            }
            chords
        });
        assert_eq!(chords, vec![(json!("shift+alt"), json!("shift")); 3]);
    });
}
