use serde_json::json;

use super::*;
use crate::{
    palette::{CommandAvailability, rows::mode_items},
    tab_menu::TabMoveUnavailable,
};

#[::core::prelude::v1::test]
fn command_option_exports_selection_and_availability_without_changing_row_id() {
    let title = "Move Tab to New Window";
    let action = Action::Run(Command::MoveTabToNewWindow);
    let availability = CommandAvailability { tab_move: Some(TabMoveUnavailable::OnlyTab), ..Default::default() };
    for (reason, selected, interactive) in
        [(availability.why(&action), true, true), (None, false, true), (None, true, false)]
    {
        let row =
            result_option(div().id("command").on_click(|_, _, _| {}), title.into(), selected, reason, interactive);
        assert_eq!(Element::id(&row), Some("command".into()));
        let mut node = accesskit::Node::new(row.a11y_role().unwrap());
        row.write_a11y_info(&mut node);
        assert_eq!(node.role(), accesskit::Role::ListBoxOption);
        assert_eq!(node.label(), Some(title));
        assert_eq!(node.is_selected(), Some(selected));
        assert_eq!(node.is_disabled(), !interactive || reason.is_some());
        assert_eq!(node.description(), reason);
        assert_eq!(node.supports_action(accesskit::Action::Click), interactive && reason.is_none());
    }
}

#[::core::prelude::v1::test]
fn float_tab_reason_has_a_line_below_its_title() {
    let item = Item::new("Float Tab", Action::Run(Command::FloatTab(None)));
    let reason = "Only single-pane tabs can be floated. The tab hasn't moved.";
    assert_eq!(reason_line(&item, Some(reason)), Some(reason));
    assert!(row_height(&item, Some(reason)) > row_height(&item, None));
}

#[::core::prelude::v1::test]
fn move_tab_reasons_have_a_line_below_their_titles() {
    let reason = TabMoveUnavailable::OnlyTab.message();
    for (title, command) in [
        ("Move Tab to New Window", Command::MoveTabToNewWindow),
        ("Move Tab to Previous Session", Command::MoveTabToSession(false)),
        ("Move Tab to Next Session", Command::MoveTabToSession(true)),
    ] {
        let item = Item::new(title, Action::Run(command));
        assert_eq!(reason_line(&item, Some(reason)), Some(reason), "{title}");
        assert!(row_height(&item, Some(reason)) > row_height(&item, None), "{title}");
    }
}

#[::core::prelude::v1::test]
fn transfer_checks_are_independent_of_the_highlight() {
    let mut item = Item::new("notes.txt", Action::Dir(Step::Pick { path: "/fixture/notes.txt".into(), dir: false }));
    for checked in [false, true] {
        item.current = checked;
        for highlighted in [false, true] {
            let row = transfer_row(div().id("file"), &item, highlighted, true);
            let mut node = accesskit::Node::new(row.a11y_role().unwrap());
            row.write_a11y_info(&mut node);
            assert_eq!(node.role(), AccessibleRole::ListBoxOption);
            assert_eq!(node.label(), Some("notes.txt"));
            assert_eq!(node.is_selected(), Some(highlighted));
            assert_eq!(node.toggled(), Some(if checked { Toggled::True } else { Toggled::False }));
        }
    }
    let cancel = Item::new("Cancel", Action::Back);
    let row = transfer_row(div().id("cancel"), &cancel, true, false);
    let mut node = accesskit::Node::new(row.a11y_role().unwrap());
    row.write_a11y_info(&mut node);
    assert_eq!(node.role(), AccessibleRole::Button);
    assert_eq!(node.is_selected(), Some(true));
    assert_eq!(node.toggled(), None);
}

#[::core::prelude::v1::test]
fn transfer_review_exports_its_text_as_the_label_value() {
    let summary = transfer_summary(
        &["notes.txt".into(), "from ~/work on Studio".into()],
        "Saved in ~/Downloads. Nothing there is replaced.",
    );
    let label = transfer_review_label(summary.clone());
    let mut node = accesskit::Node::new(label.a11y_role().unwrap());
    label.write_a11y_info(&mut node);
    assert_eq!(node.role(), AccessibleRole::Label);
    assert_eq!(node.value(), Some(summary.as_str()));
}

#[::core::prelude::v1::test]
fn transfer_browser_rows_follow_the_action_not_the_index() {
    let row_id = |step| transfer_browser_row_id(&Action::Dir(step)).unwrap();
    let pick = |path: &str, dir| Step::Pick { path: path.into(), dir };
    let download = |dir: &str, name: &str| Step::Download { dir: dir.into(), names: vec![name.into()] };
    let checked = pick("/fixture/a", false);
    let other = pick("/fixture/b", false);
    let pinned = download("/fixture", "a");
    let before = [checked.clone(), other.clone()].map(row_id);
    let after = [pinned.clone(), checked.clone(), other].map(row_id);
    assert_eq!(before, after[1..]);
    assert_ne!(after[0], row_id(download("/fixture", "b")));
    assert_ne!(after[0], row_id(download("/other", "a")));
    assert_ne!(after[1], row_id(pick("/fixture/a", true)));
    assert_ne!(row_id(Step::Open("/fixture/a".into())), row_id(Step::UploadTo("/fixture/a".into())));
}

#[::core::prelude::v1::test]
fn startup_command_paste_does_not_accept_text_the_field_would_rewrite() {
    assert_eq!(startup_paste_error("printf '%s' 'two words'"), None);
    for changed in ["echo a\nb", "echo a\rb", "echo 'a\tb'", "echo\0"] {
        assert!(startup_paste_error(changed).is_some());
    }
}

#[::core::prelude::v1::test]
fn mode_rows_keep_their_mouse_identity_across_reloads() {
    let rows = |names: &[&str]| {
        let modes = names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>();
        mode_items(Some(&crate::server_keymap::ServerKeymap::parse(&json!({"modes": modes}))))
    };
    let before = rows(&["resize", "copy"]);
    let after = rows(&["copy", "navigate"]);
    assert_eq!(mode_row_id(&before[0]), mode_row_id(&after[0]));
    assert_eq!(mode_row_id(&before[2]), mode_row_id(&after[1]));
    assert_ne!(mode_row_id(&before[0]), mode_row_id(&after[1]));
    assert_ne!(mode_row_id(&before[1]), mode_row_id(&after[1]));
    assert_ne!(mode_row_id(&before[1]), mode_row_id(&after[2]));
}
