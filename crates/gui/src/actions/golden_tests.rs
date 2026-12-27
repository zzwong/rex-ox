use super::tests::COPY_MOTIONS;
use super::*;

/// The settings' actions, which `setting_actions` declares and tests.
fn is_setting(action: &Value) -> bool {
    action["name"].as_str().is_some_and(|n| crate::setting_actions::find(n).is_some())
}

#[::core::prelude::v1::test]
fn declared_repeat_actions_match_the_mac_catalog() {
    let actions = ClientActions::new();
    let declared: Vec<_> = actions
        .declared()
        .into_iter()
        .filter(|action| action["repeats"] == true)
        .map(|action| action["name"].as_str().unwrap().to_owned())
        .collect();
    let expected = [
        "session.next",
        "session.previous",
        "client.tab.next",
        "client.tab.previous",
        "client.tab.move",
        "client.tab.move.backward",
        "client.tab.move.forward",
        "client.tab.move_to_previous_session",
        "client.tab.move_to_next_session",
        "pane.focus",
        "pane.focus.left",
        "pane.focus.right",
        "pane.focus.up",
        "pane.focus.down",
        "pane.focus_next",
        "pane.focus_previous",
        "client.navigate.back",
        "client.navigate.forward",
        "pane.move",
        "pane.move.left",
        "pane.move.right",
        "pane.move.up",
        "pane.move.down",
        "pane.resize",
        "pane.send_key",
        "pane.copy_mode.move",
        "pane.copy_mode.search_again",
        "pane.copy_mode.find_again",
        "client.key.forward",
        "client.prompt.previous",
        "client.prompt.next",
        "client.scroll.page_up",
        "client.scroll.page_down",
        "client.scroll.lines",
        "client.scroll.pages",
        "client.find.next",
        "client.find.previous",
        "client.font.increase",
        "client.font.decrease",
        "client.list.next",
        "client.list.previous",
    ];
    let mut declared = declared;
    declared.sort();
    let mut expected: Vec<_> = expected.into_iter().map(str::to_owned).collect();
    expected.sort();
    assert_eq!(declared, expected);
    assert!(actions.repeats("client.tab.next"));
    assert!(!actions.repeats("client.tab.new"));
    for action in actions.declared().iter().filter(|action| action["repeats"].is_null()) {
        assert!(action.get("repeats").is_none(), "{}", action["name"]);
    }
}

/// What `client.keymap` is told this client performs, by name and
/// title. Bindings in `init.lua` and other clients rely on these names.
/// Order isn't compared: the server keeps the list for `client.inspect`
/// and `client.perform`, and nothing reads its order.
#[::core::prelude::v1::test]
fn declared_actions_are_unchanged() {
    let expected: &[(&str, &str)] = &[
        ("client.notice.dismiss", "Dismiss Notice"),
        ("pane.view_activity", "View Activity…"),
        ("session.switch", "Change Session…"),
        ("session.rename", "Rename Session"),
        ("client.tab.rename", "Rename Tab"),
        ("session.new", "New Session"),
        ("client.tab.new", "New Tab"),
        ("pane.go_to_directory", "Go to Directory…"),
        ("client.tab.close", "Close Tab"),
        ("session.previous", "Previous Session"),
        ("session.next", "Next Session"),
        ("session.refresh", "Refresh Sessions"),
        ("session.close", "Close Session"),
        ("session.undo_close", "Undo Close"),
        ("client.tab.close_others", "Close Other Tabs"),
        ("client.tab.next", "Show Next Tab"),
        ("client.tab.previous", "Show Previous Tab"),
        ("client.tab.move.backward", "Move Tab Backward"),
        ("client.tab.move.forward", "Move Tab Forward"),
        ("session.move.up", "Move Session Up"),
        ("session.move.down", "Move Session Down"),
        ("client.tab.move_to_new_window", "Move Tab to New Window"),
        ("client.tab.move_to_previous_session", "Move Tab to Previous Session"),
        ("client.tab.move_to_next_session", "Move Tab to Next Session"),
        ("client.tab.move_to_session", "Move Tab to Session…"),
        ("client.tab.float", "Float Tab"),
        ("client.tab.mute", "Mute Tab"),
        ("client.tab.unread", "Mark as Unread"),
        ("client.navigate.back", "Navigate Back"),
        ("client.navigate.forward", "Navigate Forward"),
        ("pane.split.left", "Split Pane Left"),
        ("pane.split.right", "Split Pane Right"),
        ("pane.split.up", "Split Pane Up"),
        ("pane.split.down", "Split Pane Down"),
        ("pane.split.auto", "Split Pane Best Fit"),
        ("pane.focus.left", "Focus Pane Left"),
        ("pane.focus.right", "Focus Pane Right"),
        ("pane.focus.up", "Focus Pane Up"),
        ("pane.focus.down", "Focus Pane Down"),
        ("pane.focus_next", "Focus Next Pane"),
        ("pane.focus_previous", "Focus Previous Pane"),
        ("pane.move.left", "Move Pane Left"),
        ("pane.move.right", "Move Pane Right"),
        ("pane.move.up", "Move Pane Up"),
        ("pane.move.down", "Move Pane Down"),
        ("pane.float", "Float Pane"),
        ("pane.new_floating", "New Floating Pane"),
        ("pane.minimize_floating", "Minimize Floating Window"),
        ("pane.minimize_all_floating", "Minimize Floating Windows"),
        ("pane.zoom", "Zoom Pane"),
        ("pane.close", "Close Pane"),
        ("pane.close_others", "Close Other Panes"),
        ("pane.balance", "Balance Splits"),
        ("pane.move_to_tab", "Move Pane to Tab…"),
        ("pane.move_to_new_tab", "Move Pane to New Tab"),
        ("pane.go_to", "Go to Anything…"),
        ("pane.insert_path", "Insert Path…"),
        ("pane.insert_file", "Insert File…"),
        ("pane.upload", "Upload to Pane Folder…"),
        ("pane.download", "Download from Pane…"),
        ("client.host.forward_port", "Forward Port…"),
        ("client.host.close_port_forward", "Close Port Forward…"),
        ("pane.rename", "Rename Pane"),
        ("pane.paste", "Paste into Pane"),
        ("pane.copy", "Copy from Pane"),
        ("pane.select_all", "Select All in Pane"),
        ("client.prompt.previous", "Jump to Previous Prompt"),
        ("client.prompt.next", "Jump to Next Prompt"),
        ("client.scroll.page_up", "Scroll Page Up"),
        ("client.scroll.page_down", "Scroll Page Down"),
        ("client.scroll.top", "Scroll to Top"),
        ("client.scroll.bottom", "Scroll to Bottom"),
        ("client.scroll.lines", "Scroll by Lines"),
        ("client.scroll.pages", "Scroll by Pages"),
        ("client.find.open", "Find…"),
        ("client.font.increase", "Increase Font Size"),
        ("client.font.decrease", "Decrease Font Size"),
        ("client.font.reset", "Reset Font Size"),
        ("client.sidebar.toggle", "Toggle Sidebar"),
        ("client.settings", "Settings…"),
        ("client.shortcuts.edit", "Change Shortcut…"),
        ("client.diagnostics", "Rex Diagnostics"),
        ("client.agents.setup", "Install Rex for Agents"),
        ("client.onboarding", "Open Onboarding Session…"),
        ("client.version.copy", "Copy Version Info"),
        ("client.debug.copy", "Copy Debug Info"),
        ("client.config.copy_path", "Copy Config File Path"),
        ("client.pair_device", "Pair Device with QR Code…"),
        ("client.host.add", "Add Remote Host…"),
        ("client.theme.change", "Change Theme…"),
        ("client.sidebar.activity.toggle", "Toggle Activity"),
        ("client.sidebar.activity.by_session", "Show Activity by Session"),
        ("client.sidebar.activity.by_priority", "Show Activity by Priority"),
        ("client.pane_header.reveal", "Reveal Pane Header"),
        ("client.toolbar.reveal", "Reveal Toolbar"),
        ("session.collapse", "Collapse Session"),
        ("session.expand", "Expand Session"),
        ("session.collapse_others", "Collapse Other Sessions"),
        ("client.sidebar.filter.focus", "Focus Tab Filter"),
        ("client.toolbar.tabs.focus", "Focus Toolbar Tabs"),
        ("client.visibility.toggle", "Toggle Visibility"),
        ("client.window.new", "New Window"),
        ("client.window.close", "Close Window"),
        ("client.window.fullscreen.toggle", "Toggle Full Screen"),
        ("client.palette.toggle", "Command Palette…"),
        ("pane.copy_mode.enter", "Enter Copy Mode"),
        ("app.leader", "Leader Key"),
        ("client.mode.enter", "Enter Mode"),
        ("client.mode.exit", "Exit Mode"),
        ("client.mode.exit_all", "Exit All Modes"),
        ("client.list.next", "Highlight Next List Row"),
        ("client.list.previous", "Highlight Previous List Row"),
        ("client.key_hints.show", "Show Key Hints"),
        ("client.key.forward", "Send Key to Server"),
        ("client.url.open", "Open URL or File"),
        ("pane.copy_id", "Copy Block ID"),
        ("pane.show_program_resume", "Show Program Resume"),
        ("pane.split", "Split Pane"),
        ("pane.focus", "Focus Pane"),
        ("pane.move", "Move Pane"),
        ("pane.resize", "Resize Pane"),
        ("session.select", "Go to Session"),
        ("pane.copy_mode.exit", "Exit Copy Mode"),
        ("pane.copy_mode.move", "Move Copy Mode Cursor"),
        ("pane.copy_mode.select", "Select in Copy Mode"),
        ("pane.copy_mode.swap_ends", "Swap Copy Mode Selection Ends"),
        ("pane.copy_mode.yank", "Yank Copy Mode Selection"),
        ("pane.copy_mode.copy_to_line_end", "Yank to End of Line in Copy Mode"),
        ("pane.copy_mode.search", "Search in Copy Mode"),
        ("pane.copy_mode.search_again", "Repeat Copy Mode Search"),
        ("pane.copy_mode.find", "Find Character in Copy Mode"),
        ("pane.copy_mode.find_again", "Repeat Copy Mode Character Find"),
        ("pane.copy_mode.count", "Type Copy Mode Count"),
        ("session.new.on_host", "New Session on Host…"),
        ("client.host.switch", "Switch Host"),
        ("client.host.remove", "Remove Host…"),
        ("client.host.disconnect", "Disconnect Host…"),
        ("client.host.connect", "Connect Host…"),
        ("client.tab.goto", "Go to Tab"),
        ("client.tab.move_into_current", "Move into Current Tab"),
        ("client.tab.move", "Move Tab"),
        ("client.find.next", "Find Next"),
        ("client.find.previous", "Find Previous"),
        ("client.tab_style.toggle", "Toggle Toolbar Layout"),
        ("client.theme.import", "Import Theme File"),
        ("client.theme.migrate_ghostty", "Migrate theme from Ghostty config"),
        ("client.appearance.switch_mode", "Switch Appearance Mode"),
        ("client.server.restart", "Restart Server…"),
        ("client.config.reload", "Reload Config"),
        ("client.close", "Close"),
        ("client.about", "About Rex"),
        ("client.update.install", "Install Update and Relaunch"),
        ("client.update.accept_when_idle", "Relaunch when Idle"),
        ("client.help", "Rex Help"),
        ("client.quit", "Quit Rex"),
        ("pane.send_key", "Send Key"),
        ("client.tab.show_in_own_window", "Show Tab in Its Own Window"),
        ("client.tab.restore_to_this_window", "Restore to This Window"),
        (crate::commands::SHOW_PANE_WINDOW_ACTION, crate::commands::SHOW_PANE_WINDOW),
        (crate::commands::QUICK_TERMINAL_ACTION, "Toggle Quick Terminal"),
    ];
    let req = keymap_request(&ClientActions::new(), &crate::settings::default_shortcuts());
    for name in ["client.notice.dismiss", "pane.view_activity"] {
        let action = req["actions"].as_array().unwrap().iter().find(|a| a["name"] == name).unwrap();
        assert!(action.get("args").is_none(), "{action}");
    }
    let mut got: Vec<(&str, &str)> = req["actions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| !is_setting(a))
        .map(|a| {
            assert_eq!(a["kind"], "client", "{a}");
            let keys: Vec<&String> = a.as_object().unwrap().keys().collect();
            assert!(
                keys.iter().all(|k| {
                    ["name", "kind", "title", "args", "keywords", "category", "repeats"].contains(&k.as_str())
                }),
                "{a}"
            );
            (a["name"].as_str().unwrap(), a["title"].as_str().unwrap())
        })
        .collect();
    let mut expected = expected.to_vec();
    for &(id, old_title, new_title) in crate::commands::LINUX_TITLE_OVERRIDES {
        let entry = expected.iter_mut().find(|(name, _)| *name == id).unwrap();
        assert_eq!(entry.1, old_title, "{id}");
        entry.1 = new_title;
    }
    got.sort_unstable();
    expected.sort_unstable();
    assert_eq!(got, expected);
}

#[::core::prelude::v1::test]
fn declared_names_run_the_same_commands() {
    use crate::{activity::Grouping, copymode::Act, host_picker::HostVerb};
    let actions = ClientActions::new();
    let cases: &[(&str, Option<Command>)] = &[
        ("client.notice.dismiss", Some(Command::DismissNotice)),
        ("pane.view_activity", Some(Command::ViewActivity)),
        ("session.switch", Some(Command::OpenSessions)),
        ("session.rename", Some(Command::RenameSession)),
        ("client.tab.rename", Some(Command::RenameTab)),
        ("session.new", Some(Command::NewSession)),
        ("client.tab.new", Some(Command::NewTab)),
        ("pane.go_to_directory", Some(Command::GoToDirectory)),
        ("client.tab.close", Some(Command::CloseCurrentTab)),
        ("session.previous", Some(Command::CycleSession(false))),
        ("session.next", Some(Command::CycleSession(true))),
        ("session.refresh", Some(Command::RefreshSessions)),
        ("session.close", Some(Command::CloseSession)),
        ("session.undo_close", Some(Command::UndoClose)),
        ("client.tab.close_others", Some(Command::CloseOtherTabs)),
        ("client.tab.next", Some(Command::NextTab)),
        ("client.tab.previous", Some(Command::PrevTab)),
        ("client.tab.move.backward", Some(Command::MoveTab(false))),
        ("client.tab.move.forward", Some(Command::MoveTab(true))),
        ("session.move.up", Some(Command::MoveSession(false))),
        ("session.move.down", Some(Command::MoveSession(true))),
        ("client.tab.move_to_new_window", Some(Command::MoveTabToNewWindow)),
        ("client.tab.move_to_previous_session", Some(Command::MoveTabToSession(false))),
        ("client.tab.move_to_next_session", Some(Command::MoveTabToSession(true))),
        ("client.tab.move_to_session", Some(Command::MoveTabToChosenSession)),
        ("client.tab.float", Some(Command::FloatTab(None))),
        ("client.tab.mute", Some(Command::ToggleMuteTab(None))),
        ("client.tab.unread", Some(Command::MarkTabUnread(None))),
        ("client.navigate.back", Some(Command::NavigateBack)),
        ("client.navigate.forward", Some(Command::NavigateForward)),
        ("pane.split.left", Some(Command::SplitLeft)),
        ("pane.split.right", Some(Command::SplitRight)),
        ("pane.split.up", Some(Command::SplitUp)),
        ("pane.split.down", Some(Command::SplitDown)),
        ("pane.split.auto", Some(Command::SplitBestFit)),
        ("pane.focus.left", Some(Command::Focus("left"))),
        ("pane.focus.right", Some(Command::Focus("right"))),
        ("pane.focus.up", Some(Command::Focus("up"))),
        ("pane.focus.down", Some(Command::Focus("down"))),
        ("pane.focus_next", Some(Command::CyclePane(true))),
        ("pane.focus_previous", Some(Command::CyclePane(false))),
        ("pane.move.left", Some(Command::MovePane("left"))),
        ("pane.move.right", Some(Command::MovePane("right"))),
        ("pane.move.up", Some(Command::MovePane("up"))),
        ("pane.move.down", Some(Command::MovePane("down"))),
        ("pane.float", Some(Command::FloatPane)),
        ("pane.new_floating", Some(Command::NewFloat)),
        ("pane.minimize_floating", Some(Command::MinimizePane)),
        ("pane.minimize_all_floating", Some(Command::MinimizeFloats)),
        ("pane.zoom", Some(Command::Zoom)),
        ("pane.close", Some(Command::ClosePane)),
        ("pane.close_others", Some(Command::CloseOtherPanes)),
        ("pane.balance", Some(Command::BalanceSplits)),
        ("pane.move_to_tab", Some(Command::MovePaneToTab)),
        ("pane.go_to", Some(Command::OpenAnything)),
        ("pane.insert_path", Some(Command::InsertPath)),
        ("pane.insert_file", Some(Command::InsertFile)),
        ("pane.upload", Some(Command::UploadToPane)),
        ("pane.download", Some(Command::DownloadFromPane)),
        ("client.host.forward_port", Some(Command::ForwardPort)),
        ("client.host.close_port_forward", Some(Command::ClosePortForward)),
        ("pane.move_to_new_tab", Some(Command::MovePaneToNewTab)),
        ("client.shortcuts.edit", Some(Command::EditShortcuts)),
        ("client.config.copy_path", Some(Command::CopyConfigPath)),
        ("client.pair_device", Some(Command::PairDevice)),
        ("client.window.fullscreen.toggle", Some(Command::ToggleFullScreen)),
        ("pane.rename", Some(Command::RenamePane)),
        ("pane.paste", Some(Command::Paste)),
        ("pane.copy", Some(Command::Copy)),
        ("pane.select_all", Some(Command::SelectAll)),
        ("client.prompt.previous", Some(Command::PromptJump(true))),
        ("client.prompt.next", Some(Command::PromptJump(false))),
        ("client.scroll.page_up", Some(Command::ScrollPage(true))),
        ("client.scroll.page_down", Some(Command::ScrollPage(false))),
        ("client.scroll.top", Some(Command::ScrollEdge(true))),
        ("client.scroll.bottom", Some(Command::ScrollEdge(false))),
        ("client.scroll.lines", None),
        ("client.scroll.pages", None),
        ("client.find.open", Some(Command::Find)),
        ("client.font.increase", Some(Command::TextSize(Some(1.0)))),
        ("client.font.decrease", Some(Command::TextSize(Some(-1.0)))),
        ("client.font.reset", Some(Command::TextSize(None))),
        ("client.sidebar.toggle", Some(Command::ToggleSidebar)),
        ("client.settings", Some(Command::OpenSettings)),
        ("client.diagnostics", Some(Command::Diagnostics)),
        ("client.agents.setup", Some(Command::InstallAgents)),
        ("client.onboarding", Some(Command::Onboarding)),
        ("client.version.copy", Some(Command::CopyVersionInfo)),
        ("client.debug.copy", Some(Command::CopyDebugInfo)),
        ("client.host.add", Some(Command::AddRemoteHost)),
        ("client.theme.change", Some(Command::ChooseTheme)),
        ("client.theme.migrate_ghostty", Some(Command::MigrateGhosttyTheme)),
        ("client.sidebar.activity.toggle", Some(Command::ShowActivity)),
        ("client.sidebar.activity.by_session", Some(Command::ActivityBy(Grouping::Session))),
        ("client.sidebar.activity.by_priority", Some(Command::ActivityBy(Grouping::Priority))),
        ("client.pane_header.reveal", Some(Command::RevealHeader)),
        ("client.toolbar.reveal", Some(Command::RevealToolbar)),
        ("session.collapse", Some(Command::CollapseSession)),
        ("session.expand", Some(Command::ExpandSession)),
        ("session.collapse_others", Some(Command::CollapseOtherSessions)),
        ("client.sidebar.filter.focus", Some(Command::FocusTabFilter)),
        ("client.toolbar.tabs.focus", Some(Command::FocusToolbarTabs)),
        ("client.visibility.toggle", Some(Command::ToggleVisibility)),
        ("client.window.new", Some(Command::NewWindow)),
        ("client.window.close", Some(Command::CloseWindow)),
        ("client.palette.toggle", Some(Command::OpenPalette)),
        ("pane.copy_mode.enter", Some(Command::CopyMode)),
        ("app.leader", Some(Command::Leader)),
        ("client.mode.enter", None),
        ("client.mode.exit", None),
        ("client.mode.exit_all", None),
        ("client.list.next", Some(Command::HighlightListRow(true))),
        ("client.list.previous", Some(Command::HighlightListRow(false))),
        ("client.key_hints.show", Some(Command::ShowKeyHints)),
        ("client.key.forward", None),
        ("client.url.open", None),
        ("pane.copy_id", Some(Command::CopyPaneId)),
        ("pane.show_program_resume", Some(Command::ShowProgramResume)),
        ("pane.split", None),
        ("pane.focus", None),
        ("pane.move", None),
        ("pane.resize", None),
        ("session.select", None),
        ("pane.copy_mode.exit", Some(Command::InCopyMode(Act::Exit, None))),
        ("pane.copy_mode.move", None),
        ("pane.copy_mode.select", None),
        ("pane.copy_mode.swap_ends", Some(Command::InCopyMode(Act::SwapEnds, None))),
        ("pane.copy_mode.yank", Some(Command::InCopyMode(Act::Yank, None))),
        ("pane.copy_mode.copy_to_line_end", Some(Command::InCopyMode(Act::YankToLineEnd, None))),
        ("pane.copy_mode.search", None),
        ("pane.copy_mode.search_again", None),
        ("pane.copy_mode.find", None),
        ("pane.copy_mode.find_again", None),
        ("pane.copy_mode.count", None),
        ("session.new.on_host", Some(Command::Host(HostVerb::NewSession, None))),
        ("client.host.switch", Some(Command::Host(HostVerb::Switch, None))),
        ("client.host.remove", Some(Command::Host(HostVerb::Remove, None))),
        ("client.host.disconnect", Some(Command::Host(HostVerb::Disconnect, None))),
        ("client.host.connect", Some(Command::Host(HostVerb::Connect, None))),
        ("client.tab.goto", None),
        ("client.tab.move", None),
        ("client.find.next", Some(Command::FindNext(true))),
        ("client.find.previous", Some(Command::FindNext(false))),
        ("client.tab_style.toggle", Some(Command::ToggleToolbarLayout)),
        ("client.theme.import", Some(Command::ImportTheme)),
        ("client.appearance.switch_mode", Some(Command::SwitchAppearance)),
        ("client.server.restart", Some(Command::RestartServer)),
        ("client.config.reload", Some(Command::ReloadConfig)),
        ("client.close", Some(Command::Close)),
        ("client.about", Some(Command::About)),
        ("client.update.install", Some(Command::InstallAndRelaunch)),
        ("client.update.accept_when_idle", Some(Command::RelaunchWhenIdle)),
        ("client.help", Some(Command::Help)),
        ("client.quit", Some(Command::Quit)),
        ("pane.send_key", None),
        ("client.tab.show_in_own_window", Some(Command::ShowTabWindow(None))),
        ("client.tab.restore_to_this_window", Some(Command::RestoreTabWindow(None))),
        (crate::commands::SHOW_PANE_WINDOW_ACTION, Some(Command::ShowPaneWindow)),
        (crate::commands::QUICK_TERMINAL_ACTION, Some(Command::ToggleQuickTerminal)),
    ];
    for (name, cmd) in cases {
        assert_eq!(actions.command(name, None).as_ref(), cmd.as_ref(), "{name}");
        assert!(actions.performs(name), "{name}");
    }
    let directions: &[(&str, &str, Option<Command>)] = &[
        ("pane.split", "left", Some(Command::SplitLeft)),
        ("pane.split", "right", Some(Command::SplitRight)),
        ("pane.split", "up", Some(Command::SplitUp)),
        ("pane.split", "down", Some(Command::SplitDown)),
        ("pane.split", "auto", Some(Command::SplitBestFit)),
        ("pane.split", "diagonal", None),
        ("pane.focus", "left", Some(Command::Focus("left"))),
        ("pane.focus", "right", Some(Command::Focus("right"))),
        ("pane.focus", "up", Some(Command::Focus("up"))),
        ("pane.focus", "down", Some(Command::Focus("down"))),
        ("pane.focus", "auto", None),
        ("pane.focus", "diagonal", None),
        ("pane.move", "left", Some(Command::MovePane("left"))),
        ("pane.move", "right", Some(Command::MovePane("right"))),
        ("pane.move", "up", Some(Command::MovePane("up"))),
        ("pane.move", "down", Some(Command::MovePane("down"))),
        ("pane.move", "auto", None),
        ("pane.move", "diagonal", None),
        ("pane.resize", "left", Some(Command::ResizePane("left", 5.0))),
        ("pane.resize", "right", Some(Command::ResizePane("right", 5.0))),
        ("pane.resize", "up", Some(Command::ResizePane("up", 5.0))),
        ("pane.resize", "down", Some(Command::ResizePane("down", 5.0))),
        ("client.tab.move", "backward", Some(Command::MoveTab(false))),
        ("client.tab.move", "forward", Some(Command::MoveTab(true))),
        ("client.tab.move", "left", None),
    ];
    for (name, dir, cmd) in directions {
        let args = json!({"direction": dir});
        assert_eq!(actions.command(name, Some(&args)).as_ref(), cmd.as_ref(), "{name} {dir}");
    }
    let performs: &[(&str, bool)] = &[
        ("pane.split", true),
        ("pane.focus", true),
        ("pane.move", true),
        ("client.mode.enter", true),
        ("pane.insert_file", true),
        ("client.host.forward_port", true),
        ("client.host.close_port_forward", true),
        ("pane.move_to_new_tab", true),
        ("client.window.fullscreen.toggle", true),
        ("client.key.forward", true),
        ("client.url.open", true),
        ("dev_layout", false),
        ("app.go_back", false),
    ];
    for (name, yes) in performs {
        assert_eq!(actions.performs(name), *yes, "{name}");
    }
}

#[::core::prelude::v1::test]
fn shortcuts_keep_their_names() {
    let actions = ClientActions::new();
    let expected: &[(&str, Option<&str>)] = &[
        ("client.notice.dismiss", Some("client.notice.dismiss")),
        ("pane.view_activity", Some("pane.view_activity")),
        ("app.palette", Some("client.palette.toggle")),
        ("app.sessions", Some("session.switch")),
        ("app.anything", Some("pane.go_to")),
        ("app.themes", Some("client.theme.change")),
        ("app.settings", Some("client.settings")),
        ("app.quit", Some("client.quit")),
        ("app.window_new", Some("client.window.new")),
        ("app.window_close", Some("client.window.close")),
        ("app.fullscreen", Some("client.window.fullscreen.toggle")),
        ("app.sidebar", Some("client.sidebar.toggle")),
        ("app.activity", Some("client.sidebar.activity.toggle")),
        ("client.sidebar.filter.focus", Some("client.sidebar.filter.focus")),
        ("client.toolbar.tabs.focus", Some("client.toolbar.tabs.focus")),
        ("app.leader", Some("app.leader")),
        ("app.navigate_back", Some("client.navigate.back")),
        ("app.navigate_forward", Some("client.navigate.forward")),
        ("session.new", Some("session.new")),
        ("session.rename", Some("session.rename")),
        ("session.undo_close", Some("session.undo_close")),
        ("session.refresh", Some("session.refresh")),
        ("session.collapse", Some("session.collapse")),
        ("session.expand", Some("session.expand")),
        ("session.collapse_others", Some("session.collapse_others")),
        ("session.move.up", Some("session.move.up")),
        ("session.move.down", Some("session.move.down")),
        ("session.go_to_directory", Some("pane.go_to_directory")),
        ("session.new_on_host", Some("session.new.on_host")),
        ("tab.new", Some("client.tab.new")),
        ("tab.close", Some("client.tab.close")),
        ("tab.next", Some("client.tab.next")),
        ("tab.prev", Some("client.tab.previous")),
        ("tab.rename", Some("client.tab.rename")),
        ("tab.unread", Some("client.tab.unread")),
        ("pane.split_left", Some("pane.split.left")),
        ("pane.split_right", Some("pane.split.right")),
        ("pane.split_up", Some("pane.split.up")),
        ("pane.split_down", Some("pane.split.down")),
        ("pane.split_auto", Some("pane.split.auto")),
        ("pane.close", Some("pane.close")),
        ("pane.zoom", Some("pane.zoom")),
        ("pane.float", Some("pane.float")),
        ("pane.minimize_floating", Some("pane.minimize_floating")),
        ("pane.focus_left", Some("pane.focus.left")),
        ("pane.focus_right", Some("pane.focus.right")),
        ("pane.focus_up", Some("pane.focus.up")),
        ("pane.focus_down", Some("pane.focus.down")),
        ("pane.focus_previous", Some("pane.focus_previous")),
        ("pane.focus_next", Some("pane.focus_next")),
        ("pane.prompt_prev", Some("client.prompt.previous")),
        ("pane.prompt_next", Some("client.prompt.next")),
        ("pane.insert_path", Some("pane.insert_path")),
        ("find.open", Some("client.find.open")),
        ("find.next", Some("client.find.next")),
        ("find.previous", Some("client.find.previous")),
        ("view.zoom_in", Some("client.font.increase")),
        ("view.zoom_out", Some("client.font.decrease")),
        ("view.zoom_reset", Some("client.font.reset")),
        ("view.toolbar_layout", Some("client.tab_style.toggle")),
        ("view.copy", Some("pane.copy")),
        ("view.paste", Some("pane.paste")),
        ("view.copy_mode", Some("pane.copy_mode.enter")),
        ("view.select_all", Some("pane.select_all")),
        // The rows the page gained when it listed every action, by the
        // names `client.keymap` knows them.
        ("app.close", Some("client.close")),
        ("client.diagnostics", Some("client.diagnostics")),
        ("client.onboarding", Some("client.onboarding")),
        ("client.version.copy", Some("client.version.copy")),
        ("client.debug.copy", Some("client.debug.copy")),
        ("client.pair_device", Some("client.pair_device")),
        ("client.shortcuts.edit", Some("client.shortcuts.edit")),
        ("client.agents.setup", Some("client.agents.setup")),
        ("client.about", Some("client.about")),
        ("client.update.install", Some("client.update.install")),
        ("client.update.accept_when_idle", Some("client.update.accept_when_idle")),
        ("client.help", Some("client.help")),
        ("session.select", Some("session.select")),
        ("session.next", Some("session.next")),
        ("session.previous", Some("session.previous")),
        ("session.close", Some("session.close")),
        ("client.host.switch", Some("client.host.switch")),
        ("client.host.add", Some("client.host.add")),
        ("client.host.remove", Some("client.host.remove")),
        ("client.host.disconnect", Some("client.host.disconnect")),
        ("client.host.connect", Some("client.host.connect")),
        ("client.host.forward_port", Some("client.host.forward_port")),
        ("client.host.close_port_forward", Some("client.host.close_port_forward")),
        ("client.tab.close_others", Some("client.tab.close_others")),
        ("client.tab.goto", Some("client.tab.goto")),
        ("client.tab.move", Some("client.tab.move")),
        ("client.tab.move.backward", Some("client.tab.move.backward")),
        ("client.tab.move.forward", Some("client.tab.move.forward")),
        ("client.tab.move_to_new_window", Some("client.tab.move_to_new_window")),
        ("client.tab.move_to_previous_session", Some("client.tab.move_to_previous_session")),
        ("client.tab.move_to_next_session", Some("client.tab.move_to_next_session")),
        ("client.tab.move_to_session", Some("client.tab.move_to_session")),
        ("client.tab.float", Some("client.tab.float")),
        ("client.tab.mute", Some("client.tab.mute")),
        ("client.tab.move_into_current", Some("client.tab.move_into_current")),
        ("pane.split", Some("pane.split")),
        ("pane.focus", Some("pane.focus")),
        ("pane.move", Some("pane.move")),
        ("pane.move.left", Some("pane.move.left")),
        ("pane.move.right", Some("pane.move.right")),
        ("pane.move.up", Some("pane.move.up")),
        ("pane.move.down", Some("pane.move.down")),
        ("pane.resize", Some("pane.resize")),
        ("pane.new_floating", Some("pane.new_floating")),
        ("pane.minimize_all_floating", Some("pane.minimize_all_floating")),
        ("pane.close_others", Some("pane.close_others")),
        ("pane.balance", Some("pane.balance")),
        ("pane.move_to_new_tab", Some("pane.move_to_new_tab")),
        ("pane.move_to_tab", Some("pane.move_to_tab")),
        ("pane.insert_file", Some("pane.insert_file")),
        ("pane.upload", Some("pane.upload")),
        ("pane.download", Some("pane.download")),
        ("pane.copy_id", Some("pane.copy_id")),
        ("pane.show_program_resume", Some("pane.show_program_resume")),
        ("pane.rename", Some("pane.rename")),
        ("pane.clear_terminal", None),
        ("pane.reset_terminal", None),
        ("client.scroll.page_up", Some("client.scroll.page_up")),
        ("client.scroll.page_down", Some("client.scroll.page_down")),
        ("client.scroll.top", Some("client.scroll.top")),
        ("client.scroll.bottom", Some("client.scroll.bottom")),
        ("client.mode.enter", Some("client.mode.enter")),
        ("client.mode.exit", Some("client.mode.exit")),
        ("client.mode.exit_all", Some("client.mode.exit_all")),
        ("client.sidebar.activity.by_session", Some("client.sidebar.activity.by_session")),
        ("client.sidebar.activity.by_priority", Some("client.sidebar.activity.by_priority")),
        ("client.toolbar.reveal", Some("client.toolbar.reveal")),
        ("client.pane_header.reveal", Some("client.pane_header.reveal")),
        ("client.theme.import", Some("client.theme.import")),
        ("client.theme.migrate_ghostty", Some("client.theme.migrate_ghostty")),
        ("client.appearance.switch_mode", Some("client.appearance.switch_mode")),
        ("view.more_opaque", None),
        ("view.more_translucent", None),
        ("client.config.copy_path", Some("client.config.copy_path")),
        ("client.server.restart", Some("client.server.restart")),
        ("client.config.reload", Some("client.config.reload")),
        ("client.tab.show_in_own_window", Some("client.tab.show_in_own_window")),
        ("client.tab.restore_to_this_window", Some("client.tab.restore_to_this_window")),
        (crate::commands::SHOW_PANE_WINDOW_ACTION, Some(crate::commands::SHOW_PANE_WINDOW_ACTION)),
        (crate::commands::QUICK_TERMINAL_ACTION, Some(crate::commands::QUICK_TERMINAL_ACTION)),
    ];
    let defaults = crate::settings::default_shortcuts();
    let got: Vec<(&str, Option<String>)> = defaults
        .iter()
        .filter(|e| !e.id.contains('='))
        // Every setting action names itself, and `setting_actions`' tests
        // hold its rows to that; this list is the actions this client
        // performs rather than the settings it changes.
        .filter(|e| !crate::commands::by_shortcut(&e.id).is_some_and(|row| matches!(row.run, Run::Setting)))
        .map(|e| (e.id.as_str(), actions.name_for_shortcut(&e.id)))
        .collect();
    let mut got: Vec<(&str, Option<&str>)> = got.iter().map(|(id, n)| (*id, n.as_deref())).collect();
    // By ID: the page's order is its own.
    got.sort_by_key(|(id, _)| *id);
    let mut expected = expected.to_vec();
    expected.sort_by_key(|(id, _)| *id);
    assert_eq!(got, expected);
}

/// The arguments other clients and the CLI type their requests
/// against, which the server checks before asking this client.
#[::core::prelude::v1::test]
fn arguments_are_declared_as_json_schemas() {
    let req = keymap_request(&ClientActions::new(), &crate::settings::default_shortcuts());
    let args: Vec<(&str, &Value)> = req["actions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a.get("args").is_some() && !is_setting(a))
        .map(|a| (a["name"].as_str().unwrap(), &a["args"]))
        .collect();
    let direction = |dirs: &[&str]| {
        json!({
            "type": "object",
            "properties": {"direction": {"type": "string", "enum": dirs}},
            "required": ["direction"],
            "additionalProperties": false,
        })
    };
    let mut focus = direction(&["left", "right", "up", "down"]);
    focus["properties"]["wrap"] = json!({"type": "boolean"});
    let mut resize = direction(&["left", "right", "up", "down"]);
    resize["properties"]["amount"] = json!({"type": "number", "exclusiveMinimum": 0});
    let select = json!({
        "type": "object",
        "properties": {
            "session_id": {"type": "string", "minLength": 1},
            "window_id": {"type": "string", "minLength": 1},
        },
        "required": ["session_id"],
        "additionalProperties": false,
    });
    let fold = json!({
        "type": "object",
        "properties": {"session_id": {"type": "string", "minLength": 1}},
        "additionalProperties": false,
    });
    let mode = json!({
        "type": "object",
        "properties": {"name": {"type": "string", "minLength": 1}, "once": {"type": "boolean"}},
        "required": ["name"],
        "additionalProperties": false,
    });
    let enums = |arg, values: &[&str]| object_schema(arg, json!({"type": "string", "enum": values}));
    let motion_names: Vec<_> = COPY_MOTIONS.iter().map(|&(to, _, _)| to).collect();
    let mut move_copy = enums("to", &motion_names);
    move_copy["properties"]["count"] = json!({
        "type": "integer", "minimum": 1,
        "description": "How many times to repeat the motion. The default is the count typed before it, or 1.",
    });
    let search_copy = direction(&["forward", "backward"]);
    let repeat_copy = direction(&["same", "opposite"]);
    let mut find_copy = search_copy.clone();
    find_copy["properties"]["till"] = json!({
        "type": "boolean",
        "description": "Whether to stop one character short of the match. The default is false.",
    });
    let count_copy = object_schema(
        "digit",
        json!({
            "type": "integer", "minimum": 0, "maximum": 9,
            "description": "The digit to add to the count, from 0 through 9.",
        }),
    );
    let host = json!({
        "type": "object",
        "properties": {"host": {"type": "string", "minLength": 1}},
        "additionalProperties": false,
    });
    let tab = json!({
        "type": "object",
        "properties": {"index": {"oneOf": [
            {"type": "integer", "minimum": 1},
            {"type": "integer", "minimum": -1, "maximum": -1}
        ]}},
        "required": ["index"],
        "additionalProperties": false,
    });
    let window = json!({
        "type": "object",
        "properties": {"window_id": {"type": "string", "minLength": 1}},
        "required": ["window_id"],
        "additionalProperties": false,
    });
    let mute = json!({
        "type": "object",
        "properties": {"window_id": {"type": "string", "minLength": 1}, "muted": {"type": "boolean"}},
        "additionalProperties": false,
    });
    let scroll_lines = json!({
        "type": "object",
        "properties": {"count": {
            "type": "integer", "minimum": -2_147_483_648_i64, "maximum": 2_147_483_647,
            "description": "How many rows to scroll. Negative scrolls back through the scrollback.",
        }},
        "required": ["count"],
        "additionalProperties": false,
    });
    let scroll_pages = json!({
        "type": "object",
        "properties": {"count": {
            "type": "number", "minimum": -1000.0, "maximum": 1000.0,
            "description": "How many pages to scroll, where 0.5 is half a page. Negative scrolls back through the scrollback.",
        }},
        "required": ["count"],
        "additionalProperties": false,
    });
    let unread = json!({
        "type": "object",
        "properties": {
            "window_id": {"type": "string", "minLength": 1},
            "block_id": {"type": "string", "minLength": 1},
            "unread": {"type": "boolean"},
        },
        "additionalProperties": false,
    });
    assert_eq!(
        args,
        [
            ("client.host.switch", &host),
            ("client.host.connect", &host),
            ("client.host.disconnect", &host),
            ("client.host.remove", &host),
            ("session.new.on_host", &host),
            ("client.tab.mute", &mute),
            ("client.tab.unread", &unread),
            ("session.collapse", &fold),
            ("session.expand", &fold),
            ("session.collapse_others", &fold),
            ("client.scroll.lines", &scroll_lines),
            ("client.scroll.pages", &scroll_pages),
            ("client.mode.enter", &mode),
            (
                "client.theme.change",
                &json!({
                    "type": "object", "properties": {"name": {"type": "string"}},
                    "additionalProperties": false,
                })
            ),
            (
                "client.theme.import",
                &json!({
                    "type": "object", "properties": {"path": {"type": "string"}},
                    "additionalProperties": false,
                })
            ),
            (
                "client.appearance.switch_mode",
                &json!({
                    "type": "object", "properties": {"mode": {"type": "string", "enum": ["light", "dark", "toggle"]}},
                    "additionalProperties": false,
                })
            ),
            ("pane.split", &direction(&["left", "right", "up", "down", "auto"])),
            ("pane.focus", &focus),
            ("pane.move", &direction(&["left", "right", "up", "down"])),
            ("pane.resize", &resize),
            ("session.select", &select),
            ("client.tab.goto", &tab),
            ("client.tab.move_into_current", &window),
            ("client.tab.move", &direction(&["backward", "forward"])),
            (
                "client.url.open",
                &json!({
                    "type": "object",
                    "properties": {
                        "url": {"type": "string"},
                        "forward": {
                            "type": "object",
                            "properties": {
                                "port": {"type": "integer", "minimum": 1, "maximum": 65535},
                                "host": {"type": "string"},
                                "address": {"type": "string"},
                                "pid": {"type": "integer"},
                            },
                            "required": ["port"], "additionalProperties": false,
                        },
                    },
                    "required": ["url"], "additionalProperties": false,
                })
            ),
            ("pane.copy_mode.move", &move_copy),
            ("pane.copy_mode.select", &enums("mode", &["char", "line", "block"])),
            ("pane.copy_mode.search", &search_copy),
            ("pane.copy_mode.search_again", &repeat_copy),
            ("pane.copy_mode.find", &find_copy),
            ("pane.copy_mode.find_again", &repeat_copy),
            ("pane.copy_mode.count", &count_copy),
            (
                "pane.send_key",
                &json!({
                    "type": "object", "properties": {"key": {"type": "string", "minLength": 1}},
                    "required": ["key"], "additionalProperties": false,
                })
            ),
            (
                "client.tab.show_in_own_window",
                &json!({"type": "object", "properties": {"window_id": {"type": "string", "minLength": 1}}, "additionalProperties": false})
            ),
            (
                "client.tab.restore_to_this_window",
                &json!({"type": "object", "properties": {"window_id": {"type": "string", "minLength": 1}}, "additionalProperties": false})
            ),
        ]
    );
}
