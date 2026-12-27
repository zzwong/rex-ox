use super::tests::COPY_MOTIONS;
use super::*;
use crate::commands::Fold;

#[::core::prelude::v1::test]
fn character_spacing_schema_and_dispatch_keep_text_and_legacy_numbers_distinct() {
    use crate::settings::{CharacterSpacingUnit::*, Settings};
    const SPACING: &str = "client.setting.terminal.advanced_fonts.character_spacing";
    const PX: &str = "client.setting.terminal.advanced_fonts.character_spacing_px";
    let actions = ClientActions::new();
    let schema = |name| actions.args_schema(actions.entry(name).unwrap()).unwrap();
    let advertised = schema(SPACING);
    let percent = json!({"type": "integer", "minimum": -50, "maximum": 100});
    assert_eq!(advertised["properties"]["value"]["oneOf"], json!([percent, {"type":"string", "minLength":1}]));
    assert_eq!(schema(PX)["properties"]["value"], json!({"type": "integer", "minimum": -5, "maximum": 20}));
    for args in [None, Some(json!({}))] {
        assert_eq!(actions.command(SPACING, args.as_ref()), Some(Command::Setting(SPACING, None)));
    }

    let fixture = |unit| Settings {
        character_spacing_pct: 15,
        character_spacing_px: 4,
        character_spacing_unit: unit,
        ..Settings::default()
    };
    for (name, input, current, unit, pct, px) in [
        (SPACING, json!(" -5 px "), Percent, Pixels, 15, -5),
        (SPACING, json!("+20px"), Percent, Pixels, 15, 20),
        (SPACING, json!("+100%"), Pixels, Percent, 100, 4),
        (SPACING, json!("-50 %"), Pixels, Percent, -50, 4),
        (SPACING, json!("+3"), Pixels, Pixels, 15, 3),
        (SPACING, json!("+3"), Percent, Percent, 3, 4),
        (SPACING, json!("21"), Percent, Percent, 21, 4),
        (SPACING, json!(100), Pixels, Percent, 100, 4),
        (SPACING, json!(-50), Pixels, Percent, -50, 4),
        (PX, json!(20), Percent, Pixels, 15, 20),
        (PX, json!(-5), Percent, Pixels, 15, -5),
    ] {
        let args = json!({"value": input});
        let Some(Command::Setting(decl, Some(value))) = actions.command(name, Some(&args)) else {
            panic!("{name} didn't dispatch {args}");
        };
        let mut settings = fixture(current);
        crate::setting_actions::find(decl).unwrap().apply(&mut settings, Some(&value)).unwrap();
        assert_eq!(
            (settings.character_spacing_unit, settings.character_spacing_pct, settings.character_spacing_px),
            (unit, pct, px),
            "{args}"
        );
    }

    for (name, input) in [
        (SPACING, json!("")),
        (SPACING, json!("  ")),
        (SPACING, json!("2 em")),
        (SPACING, json!("+-2px")),
        (SPACING, json!("2 px%")),
        (SPACING, json!("2.5 px")),
        (SPACING, json!("2.0%")),
        (SPACING, json!("1e0")),
        (SPACING, json!("NaN")),
        (SPACING, json!("-inf px")),
        (SPACING, json!("-6px")),
        (SPACING, json!("21px")),
        (SPACING, json!("-51%")),
        (SPACING, json!("101%")),
        (SPACING, json!("101")),
        (SPACING, json!(-51)),
        (SPACING, json!(101)),
        (SPACING, json!(2.5)),
        (SPACING, json!(2.0)),
        (SPACING, json!(true)),
        (SPACING, Value::Null),
        (SPACING, json!({})),
        (PX, json!("2 px")),
        (PX, json!("2")),
        (PX, json!(2.0)),
        (PX, json!(-6)),
        (PX, json!(21)),
    ] {
        assert!(actions.command(name, Some(&json!({"value": input}))).is_none(), "{name} accepted {input}");
        let mut settings = fixture(Pixels);
        assert!(crate::setting_actions::find(name).unwrap().apply(&mut settings, Some(&input)).is_err());
        assert_eq!(settings, fixture(Pixels), "{name} changed settings for {input}");
    }

    // Only application knows the current unit and can refuse this bare value.
    let Some(Command::Setting(_, Some(value))) = actions.command(SPACING, Some(&json!({"value": "21"}))) else {
        panic!("bare text must reach application");
    };
    let mut settings = fixture(Pixels);
    assert!(crate::setting_actions::find(SPACING).unwrap().apply(&mut settings, Some(&value)).is_err());
    assert_eq!(settings, fixture(Pixels));
}

#[::core::prelude::v1::test]
fn directions_pick_the_named_action() {
    let actions = ClientActions::new();
    let right = json!({"direction": "right"});
    assert_eq!(actions.command("pane.split", Some(&right)), actions.command("pane.split.right", None));
    assert_eq!(actions.command("pane.split", None), None);
    assert_eq!(actions.command("dev_layout", None), None);
}

#[::core::prelude::v1::test]
fn pane_focus_wraps_unless_explicitly_disabled() {
    let actions = ClientActions::new();
    for (args, command) in [
        (json!({"direction": "left"}), Some(Command::Focus("left"))),
        (json!({"direction": "left", "wrap": true}), Some(Command::Focus("left"))),
        (json!({"direction": "left", "wrap": false}), Some(Command::FocusNoWrap("left"))),
        (json!({"direction": "left", "wrap": "no"}), None),
        (json!({"direction": "left", "wrap": null}), None),
        (json!({"wrap": false}), None),
    ] {
        assert_eq!(actions.command("pane.focus", Some(&args)), command, "{args}");
    }
}

#[::core::prelude::v1::test]
fn pane_resize_bindings_require_a_direction_and_take_a_positive_amount() {
    let actions = ClientActions::new();
    for (args, command) in [
        (json!({"direction": "left"}), Some(Command::ResizePane("left", 5.0))),
        (json!({"direction": "right", "amount": 2.5}), Some(Command::ResizePane("right", 2.5))),
        (json!({"direction": "left", "amount": 0}), None),
        (json!({"direction": "left", "amount": -1}), None),
        (json!({"direction": "left", "amount": "5"}), None),
        (json!({"direction": "left", "amount": null}), None),
        (json!({"direction": "auto"}), None),
        (json!({"direction": "left", "wrap": false}), None),
        (json!({"amount": 5}), None),
    ] {
        assert_eq!(actions.command("pane.resize", Some(&args)), command, "{args}");
    }
}

#[::core::prelude::v1::test]
fn pane_send_key_bindings_require_one_key() {
    use rex_core::keys::RexKey;

    let actions = ClientActions::new();
    let send = |args: Option<&Value>| actions.command("pane.send_key", args);
    assert_eq!(
        send(Some(&json!({"key": "ctrl+u"}))),
        Some(Command::SendKey(RexKey { ctrl: true, ..RexKey::typed('u') }))
    );
    assert_eq!(send(None), None);
    for args in [json!({}), json!({"key": 5}), json!({"key": "ctrl+b>c"})] {
        assert_eq!(send(Some(&args)), None, "{args}");
    }
}

#[::core::prelude::v1::test]
fn session_folds_take_an_optional_non_empty_session_id() {
    let actions = ClientActions::new();
    for (name, verb, default) in [
        ("session.collapse", Fold::Collapse, Command::CollapseSession),
        ("session.expand", Fold::Expand, Command::ExpandSession),
        ("session.collapse_others", Fold::CollapseOthers, Command::CollapseOtherSessions),
    ] {
        assert_eq!(actions.command(name, None), Some(default.clone()), "{name}");
        assert_eq!(actions.command(name, Some(&json!({}))), Some(default), "{name}");
        assert_eq!(
            actions.command(name, Some(&json!({"session_id": "s2"}))),
            Some(Command::FoldSession(verb, "s2".to_owned())),
            "{name}"
        );
        for bad in [json!(""), json!(3), json!({})] {
            assert_eq!(actions.command(name, Some(&json!({"session_id": bad}))), None, "{name}: {bad}");
        }
    }
}

#[::core::prelude::v1::test]
fn copy_mode_actions_decode_mac_and_legacy_arguments() {
    use rex_core::copy_motion::FindChar;

    use crate::copymode::{Act, Motion, Shape};
    let actions = ClientActions::new();
    let run = |name, args| actions.command(&format!("pane.copy_mode.{name}"), Some(&args));
    let expect = |name, args: Value, act| {
        assert_eq!(run(name, args.clone()), Some(Command::InCopyMode(act, None)), "{name} {args}");
    };
    for (to, motion, expected) in COPY_MOTIONS {
        expect("move", json!({"to": to}), Act::Move(expected));
        expect("move", json!({"motion": motion}), Act::Move(expected));
    }
    assert_eq!(
        run("move", json!({"to": "word_forward", "count": 2})),
        Some(Command::InCopyMode(Act::Move(Motion::WordForward), Some(2)))
    );
    for (mode, old, shape) in
        [("char", "character", Shape::Chars), ("line", "line", Shape::Lines), ("block", "block", Shape::Block)]
    {
        expect("select", json!({"mode": mode}), Act::Select(shape));
        expect("select", json!({"shape": old}), Act::Select(shape));
    }
    for (direction, back, old_till) in [("forward", false, "till_forward"), ("backward", true, "till_backward")] {
        expect("search", json!({"direction": direction}), Act::Search { back });
        expect("find", json!({"direction": direction}), Act::Find(FindChar { back, till: false }));
        for till in [false, true] {
            expect("find", json!({"direction": direction, "till": till}), Act::Find(FindChar { back, till }));
        }
        expect("find", json!({"direction": old_till}), Act::Find(FindChar { back, till: true }));
    }
    for (direction, reverse) in [("same", false), ("opposite", true), ("reverse", true)] {
        expect("search_again", json!({"direction": direction}), Act::SearchAgain { reverse });
        expect("find_again", json!({"direction": direction}), Act::FindAgain { reverse });
    }
    for digit in 0..=9 {
        expect("count", json!({"digit": digit}), Act::Count(digit));
        expect("count", json!({"digit": digit.to_string()}), Act::Count(digit));
    }
}

#[::core::prelude::v1::test]
fn copy_mode_actions_do_not_guess_missing_or_invalid_arguments() {
    let actions = ClientActions::new();
    for name in ["move", "select", "search", "search_again", "find", "find_again", "count"] {
        assert_eq!(actions.command(&format!("pane.copy_mode.{name}"), Some(&json!({}))), None, "{name}");
    }
    for (name, args) in [
        ("move", json!({"to": "sideways"})),
        ("move", json!({"to": "next_word"})),
        ("move", json!({"to": false, "motion": "left"})),
        ("move", json!({"to": "down", "count": 0})),
        ("move", json!({"to": "down", "count": "2"})),
        ("select", json!({"mode": "character"})),
        ("find", json!({"direction": "forward", "till": "yes"})),
        ("count", json!({"digit": 10})),
        ("count", json!({"digit": -1})),
        ("count", json!({"digit": 1.5})),
        ("count", json!({"digit": "07"})),
    ] {
        assert_eq!(actions.command(&format!("pane.copy_mode.{name}"), Some(&args)), None, "{name} {args}");
    }
}

#[::core::prelude::v1::test]
fn scroll_actions_take_a_count() {
    let actions = ClientActions::new();
    for (name, args, expected) in [
        ("client.scroll.lines", json!({"count": -1}), Some(Command::ScrollLines(-1))),
        ("client.scroll.lines", json!({"count": 3}), Some(Command::ScrollLines(3))),
        ("client.scroll.lines", json!({"count": 0}), Some(Command::ScrollLines(0))),
        ("client.scroll.lines", json!({"count": i32::MIN}), Some(Command::ScrollLines(i32::MIN))),
        ("client.scroll.lines", json!({"count": i64::from(i32::MAX) + 1}), None),
        ("client.scroll.lines", json!({"count": 1.5}), None),
        ("client.scroll.lines", json!({"count": 2.0}), None),
        ("client.scroll.lines", json!({"count": "3"}), None),
        ("client.scroll.lines", json!({"count": 1, "rows": 1}), None),
        ("client.scroll.lines", json!({}), None),
        ("client.scroll.pages", json!({"count": -0.5}), Some(Command::ScrollPages(-500))),
        ("client.scroll.pages", json!({"count": 1}), Some(Command::ScrollPages(1000))),
        ("client.scroll.pages", json!({"count": 0.0004}), Some(Command::ScrollPages(1))),
        ("client.scroll.pages", json!({"count": -0.0004}), Some(Command::ScrollPages(-1))),
        ("client.scroll.pages", json!({"count": 0}), Some(Command::ScrollPages(0))),
        ("client.scroll.pages", json!({"count": -1000}), Some(Command::ScrollPages(-1_000_000))),
        ("client.scroll.pages", json!({"count": 1000.5}), None),
        ("client.scroll.pages", json!({"count": "0.5"}), None),
        ("client.scroll.pages", json!({"count": 1, "lines": 1}), None),
        ("client.scroll.pages", json!({}), None),
    ] {
        assert_eq!(actions.command(name, Some(&args)), expected, "{name} {args}");
    }
    assert_eq!(actions.command("client.scroll.lines", None), None);
    assert!(actions.repeats("client.scroll.lines") && actions.repeats("client.scroll.pages"));
}

#[::core::prelude::v1::test]
fn go_to_tab_takes_a_positive_index_or_last_tab() {
    let actions = ClientActions::new();
    for (args, expected) in [
        (json!({"index": -1}), Some(Command::GoToLastTab)),
        (json!({"index": 1}), Some(Command::GoToTabNumber(1))),
        (json!({"index": 9}), Some(Command::GoToTabNumber(9))),
        (json!({"index": 0}), None),
        (json!({"index": -2}), None),
        (json!({"index": 1.5}), None),
        (json!({"index": "3"}), None),
        (json!({}), None),
    ] {
        assert_eq!(actions.command("client.tab.goto", Some(&args)), expected, "{args}");
    }
}

/// A host action asks which host unless a binding names one.
#[::core::prelude::v1::test]
fn host_actions_take_a_host_and_move_into_current_takes_a_window() {
    use crate::host_picker::HostVerb;
    let actions = ClientActions::new();
    let run = |name: &str, args: Value| actions.command(name, Some(&args));
    let lab = || Some("Lab".to_owned());
    let cases: &[(&str, Value, Option<Command>)] = &[
        ("client.host.switch", json!({}), Some(Command::Host(HostVerb::Switch, None))),
        ("client.host.switch", json!({"host": "Lab"}), Some(Command::Host(HostVerb::Switch, lab()))),
        ("session.new.on_host", json!({"host": "Lab"}), Some(Command::Host(HostVerb::NewSession, lab()))),
        ("client.host.connect", json!({"host": "Lab"}), Some(Command::Host(HostVerb::Connect, lab()))),
        ("client.host.disconnect", json!({"host": "Lab"}), Some(Command::Host(HostVerb::Disconnect, lab()))),
        ("client.host.remove", json!({"host": "Lab"}), Some(Command::Host(HostVerb::Remove, lab()))),
        ("client.host.remove", json!({"host": " "}), None),
        ("client.host.remove", json!({"host": 3}), None),
        (
            "client.tab.move_into_current",
            json!({"window_id": "tab-two"}),
            Some(Command::MoveIntoCurrentTab("tab-two".to_owned())),
        ),
        ("client.tab.move_into_current", json!({"window_id": ""}), None),
        ("client.tab.move_into_current", json!({}), None),
    ];
    for (name, args, cmd) in cases {
        assert_eq!(run(name, args.clone()).as_ref(), cmd.as_ref(), "{name} {args}");
    }
}

#[::core::prelude::v1::test]
fn tab_attention_actions_take_optional_targets_and_states() {
    let actions = ClientActions::new();
    let mute = "client.tab.mute";
    let unread = "client.tab.unread";
    for args in [None, Some(json!({}))] {
        assert_eq!(actions.command(mute, args.as_ref()), Some(Command::ToggleMuteTab(None)));
        assert_eq!(actions.command(unread, args.as_ref()), Some(Command::MarkTabUnread(None)));
    }
    let cases = [
        (mute, json!({"muted": false}), Some(Command::MuteTab { window: None, muted: Some(false) })),
        (mute, json!({"window_id": "w2"}), Some(Command::MuteTab { window: Some("w2".into()), muted: None })),
        (
            unread,
            json!({"block_id": "b3", "unread": true}),
            Some(Command::TabUnread { window: None, block: Some("b3".into()), unread: Some(true) }),
        ),
        (mute, json!({"muted": "yes"}), None),
        (mute, json!({"window_id": ""}), None),
        (mute, json!({"block_id": "b3"}), None),
        (unread, json!({"block_id": ""}), None),
        (unread, json!({"unread": null}), None),
    ];
    for (name, args, expected) in cases {
        assert_eq!(actions.command(name, Some(&args)), expected, "{name} {args}");
    }
}

#[::core::prelude::v1::test]
fn theme_and_appearance_actions_take_optional_strings() {
    let actions = ClientActions::new();
    let change = "client.theme.change";
    let import = "client.theme.import";
    let appearance = "client.appearance.switch_mode";
    for (name, key, default) in [
        (change, "name", Command::ChooseTheme),
        (import, "path", Command::ImportTheme),
        (appearance, "mode", Command::SwitchAppearance),
    ] {
        assert_eq!(actions.command(name, Some(&json!({}))), Some(default), "{name}");
        for bad in [json!(3), Value::Null] {
            assert_eq!(actions.command(name, Some(&json!({key: bad}))), None, "{name}: {bad}");
        }
        assert_eq!(actions.command(name, Some(&json!(["dark"]))), None, "{name}");
    }
    let cases = [
        (change, json!({"name": "paper"}), Some(Command::ApplyNamedTheme("paper".to_owned()))),
        (import, json!({"path": "/themes/Paper"}), Some(Command::ConfirmThemeImport("/themes/Paper".to_owned()))),
        (import, json!({"path": "themes/Paper"}), None),
        (import, json!({"path": "/themes/Pap\ner"}), None),
        (appearance, json!({"mode": "light"}), Some(Command::Appearance(Some(false)))),
        (appearance, json!({"mode": "dark"}), Some(Command::Appearance(Some(true)))),
        (appearance, json!({"mode": "toggle"}), Some(Command::SwitchAppearance)),
        (appearance, json!({"mode": "sepia"}), None),
    ];
    for (name, args, cmd) in cases {
        assert_eq!(actions.command(name, Some(&args)), cmd, "{name}: {args}");
    }
}

/// A binding or script names a setting with the value to give it, or
/// with none to do what its palette row does.
#[::core::prelude::v1::test]
fn settings_take_a_value_or_none() {
    let actions = ClientActions::new();
    let run = |name: &str, args: Option<Value>| actions.command(name, args.as_ref());
    let style = "client.setting.terminal.cursor.style";
    assert_eq!(run(style, None), Some(Command::Setting(style, None)));
    assert_eq!(run(style, Some(json!({}))), Some(Command::Setting(style, None)));
    assert_eq!(run(style, Some(json!({"value": "bar"}))), Some(Command::Setting(style, Some(json!("bar")))));
    assert_eq!(run(style, Some(json!({"value": "beam"}))), None);
    let declared = actions.declared();
    let decl = declared.iter().find(|a| a["name"] == style).unwrap();
    assert_eq!(decl["title"], "Cursor Style");
    assert_eq!(decl["args"]["properties"]["value"]["enum"], json!(["block", "bar", "underline"]));
    let trail = declared.iter().find(|a| a["name"] == "client.setting.terminal.cursor.shaders").unwrap();
    assert_eq!(trail["title"], "Cursor Shaders");
    assert_eq!(trail["args"]["properties"]["value"]["type"], "boolean");
    let shader = "client.setting.terminal.cursor.shader";
    let effect = declared.iter().find(|a| a["name"] == shader).unwrap();
    assert_eq!(effect["title"], "Cursor Shader");
    assert_eq!(run(shader, None), Some(Command::Setting(shader, None)));
    assert_eq!(run(shader, Some(json!({"value": true}))), None);
}
