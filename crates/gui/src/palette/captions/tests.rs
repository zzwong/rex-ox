use serde_json::json;

use super::*;
use crate::{
    commands::UNDO_CLOSE_DISCONNECTED,
    palette::{
        TabSessionSource,
        tests::{asking, footer_labels},
    },
    tab_menu::TabMoveUnavailable,
};

#[::core::prelude::v1::test]
fn an_empty_command_list_keeps_its_footer_but_a_step_does_not() {
    let mut hints = Vec::new();
    assert!(empty_footer(&Mode::Commands, &mut hints, true), "the empty command list is dimmed");
    assert_eq!(footer_labels(&hints), [("Change Keybinding".to_owned(), "Ctrl ↩"), ("Run".to_owned(), "↩")]);

    // Rename Session has no rows over an empty field, and says what its
    // own field takes rather than offering the command list's keys.
    let mut hints = Vec::new();
    assert!(empty_footer(&Mode::Rename(Target::Session("s1".into())), &mut hints, true));
    assert!(hints.is_empty(), "a step keeps its own footer: {hints:?}");
}

/// Confirmations and `rex.ui` questions are second steps too, so each
/// names itself in the chip rather than leaving the magnifier there.
#[::core::prelude::v1::test]
fn confirmation_and_question_steps_put_their_name_in_the_chip() {
    assert_eq!(step_chip(&Mode::Confirm(Command::CloseSession), None), Some("Close Session".into()));
    assert!(!crate::commands::asks_first(&Command::CloseOtherTabs));
    assert!(!crate::commands::asks_first(&Command::CloseOtherPanes));

    // A question is named by its title, as the Mac names its steps. An
    // action that gives none still gets a chip rather than the magnifier.
    let named = asking(json!({"kind": "input", "title": "New branch"}));
    assert_eq!(step_chip(&Mode::Prompt("1".into()), Some(&named)), Some("New branch".into()));
    let unnamed = asking(json!({"kind": "input"}));
    assert_eq!(step_chip(&Mode::Prompt("1".into()), Some(&unnamed)), Some("Answer".into()));

    // The root lists keep the magnifier.
    assert_eq!(step_chip(&Mode::Commands, None), None);
    assert_eq!(step_chip(&Mode::Anything, None), None);
}

#[::core::prelude::v1::test]
fn add_host_save_is_not_dimmed_over_its_empty_field() {
    let mut hints = Vec::new();
    assert!(!empty_footer(&Mode::AddHost, &mut hints, true), "Add Host has no rows until an address is typed");
    hints.push(("Save".into(), "↩"));
    assert_eq!(footer_labels(&hints), [("Save".to_owned(), "↩")]);
}

#[::core::prelude::v1::test]
fn the_footer_offers_change_keybinding_only_on_bindable_rows() {
    let hints =
        |action: Action| footer_labels(&footer_hints_for(&Mode::Commands, Some(&action), false, None, false, true));
    // A row with a shortcut entry, bound or not, can open the step.
    assert_eq!(
        hints(Action::Run(Command::SplitLeft)),
        [("Change Keybinding".to_owned(), "Ctrl ↩"), ("Run".to_owned(), "↩")]
    );
    assert_eq!(
        hints(Action::Run(Command::NewWindow)),
        [("Change Keybinding".to_owned(), "Ctrl ↩"), ("Run".to_owned(), "↩")]
    );
    // A session, a host with an argument and a setting's value cannot.
    assert_eq!(hints(Action::Switch("s1".into())), [("Switch".to_owned(), "↩")]);
    assert_eq!(
        hints(Action::Run(Command::Host(crate::host_picker::HostVerb::Switch, Some("lab".into())))),
        [("Run".to_owned(), "↩")]
    );
    assert_eq!(
        hints(Action::Run(Command::Setting("client.setting.terminal.selection.copy_on_select", Some(json!(true))))),
        [("Set".to_owned(), "↩")]
    );
    // The step's own removal rows have nothing more to change.
    assert_eq!(hints(Action::ClearShortcut("pane.split_left".into(), "Alt+F".into())), [("Remove".to_owned(), "↩")]);
    assert_eq!(footer_labels(&footer_hints_for(&Mode::Commands, None, false, None, false, true)), []);
}

#[::core::prelude::v1::test]
fn move_tab_picker_footer_uses_back_only_over_another_step() {
    let source = TabSessionSource {
        scope: crate::chrome::tab_drag::Scope {
            host: "Lab".into(),
            connection: 1,
            session: "s1".into(),
            incarnation: 1,
            navigation: 0,
        },
        tab: "w1".into(),
    };
    let mode = Mode::MoveTabToSession(source);
    let hint = |in_step| footer_labels(&footer_hints_for(&mode, None, in_step, None, false, false));
    assert_eq!(hint(true), [("Back".to_owned(), "Esc")]);
    assert_eq!(hint(false), [("Cancel".to_owned(), "Esc")]);
}

#[::core::prelude::v1::test]
fn unavailable_commands_do_not_offer_run_or_change_keybinding() {
    let unavailable = CommandAvailability {
        connected: false,
        tab_move: Some(TabMoveUnavailable::RequiresRevision),
        tab_to_session: [Some(TabMoveUnavailable::OnlyTab), Some(TabMoveUnavailable::RequiresRevision)],
        tab_to_chosen_session: Some(TabMoveUnavailable::NoOtherSession.message()),
        tab_float: Some("This is the session's only tab."),
        pane_window: Some("Float the pane first"),
        restart: Some(crate::server_restart::Unavailable::NotService),
        transfer: Some(crate::workspace::file_transfer::Unavailable::RequiresRevision),
        tab_window_show: Some("Restore the other tab to this window first."),
        tab_window_restore: false,
    };
    let available = CommandAvailability { connected: true, tab_window_restore: true, ..Default::default() };
    for (command, reason) in [
        (Command::UndoClose, UNDO_CLOSE_DISCONNECTED),
        (Command::MoveTabToNewWindow, TabMoveUnavailable::RequiresRevision.message()),
        (Command::MoveTabToSession(false), TabMoveUnavailable::OnlyTab.message()),
        (Command::MoveTabToSession(true), TabMoveUnavailable::RequiresRevision.message()),
        (Command::MoveTabToChosenSession, TabMoveUnavailable::NoOtherSession.message()),
        (Command::FloatTab(None), "This is the session's only tab."),
        (Command::ShowTabWindow(None), "Restore the other tab to this window first."),
        (Command::RestoreTabWindow(None), "No tab is in its own window."),
        (Command::ShowPaneWindow, "Float the pane first"),
    ] {
        let action = Action::Run(command.clone());
        assert_eq!(unavailable.why(&action), Some(reason));
        assert_eq!(available.why(&action), None);
        let hints = |availability: CommandAvailability, in_step| {
            footer_labels(&footer_hints_for(
                &Mode::Commands,
                Some(&action),
                in_step,
                None,
                availability.why(&action).is_some(),
                true,
            ))
        };
        assert_eq!(hints(unavailable, false), []);
        assert_eq!(hints(unavailable, true), [("Back".to_owned(), "Esc")]);
        let enter = if command == Command::MoveTabToChosenSession { "Open" } else { "Run" };
        assert_eq!(hints(available, false), [("Change Keybinding".to_owned(), "Ctrl ↩"), (enter.to_owned(), "↩")]);
    }
}
