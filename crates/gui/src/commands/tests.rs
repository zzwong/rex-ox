use gpui_kit::{Keystroke, Modifiers};

use super::*;

/// Every action the Rex Mac reference lists, by name and title, in its
/// order. Its `client.setting.*` actions set Settings rows and aren't
/// listed here.
const MAC: &[(&str, &str)] = &[
    // Window
    ("client.window.new", "New Window"),
    ("client.window.close", "Close Window"),
    ("client.window.fullscreen.toggle", "Toggle Full Screen"),
    ("client.close", "Close"),
    // App
    ("client.palette.toggle", "Command Palette…"),
    ("client.settings", "Settings…"),
    ("client.diagnostics", "Rex Diagnostics"),
    ("client.onboarding", "Open Onboarding Session…"),
    ("client.permissions", "Grant System Permissions…"),
    ("client.visibility.toggle", "Toggle Visibility"),
    ("client.version.copy", "Copy Version Info"),
    ("client.debug.copy", "Copy Debug Info"),
    ("client.pair_device", "Pair Device with QR Code…"),
    ("client.update.accept", "Install Update"),
    ("client.update.accept_when_idle", "Relaunch when Idle"),
    ("client.update.check", "Check for Updates in Background"),
    ("client.update.status", "Report Update Status"),
    ("client.update.install", "Install Update and Relaunch"),
    ("client.update.set_automation", "Set Update Automation"),
    ("client.update.set_channel", "Set Update Channel"),
    ("client.notice.dismiss", "Dismiss Notice"),
    ("client.shortcuts.edit", "Change Shortcut…"),
    ("client.agents.setup", "Install Rex for Agents"),
    ("client.server.restart", "Restart Server…"),
    // Session
    ("session.new", "New Session"),
    ("session.new.on_host", "New Session on Host…"),
    ("session.switch", "Change Session…"),
    ("session.select", "Go to Session"),
    ("session.next", "Next Session"),
    ("session.previous", "Previous Session"),
    ("session.rename", "Rename Session"),
    ("session.close", "Close Session"),
    ("session.undo_close", "Undo Close"),
    ("session.refresh", "Refresh Sessions"),
    ("session.collapse", "Collapse Session"),
    ("session.expand", "Expand Session"),
    ("session.collapse_others", "Collapse Other Sessions"),
    // Host
    ("client.host.switch", "Switch Host"),
    ("client.host.add", "Add Remote Host…"),
    ("client.host.remove", "Remove Host…"),
    ("client.host.disconnect", "Disconnect Host…"),
    ("client.host.connect", "Connect Host…"),
    ("client.host.forward_port", "Forward Port…"),
    ("client.host.close_port_forward", "Close Port Forward…"),
    // Tab
    ("client.tab.new", "New Tab"),
    ("client.tab.close", "Close Tab"),
    ("client.tab.close_others", "Close Other Tabs"),
    ("client.tab.rename", "Rename Tab"),
    ("client.tab.next", "Show Next Tab"),
    ("client.tab.previous", "Show Previous Tab"),
    ("client.tab.goto", "Go to Tab"),
    ("client.tab.move", "Move Tab"),
    ("client.tab.move.backward", "Move Tab Backward"),
    ("client.tab.move.forward", "Move Tab Forward"),
    ("client.tab.move_to_new_window", "Move Tab to New Window"),
    ("client.tab.move_to_previous_session", "Move Tab to Previous Session"),
    ("client.tab.move_to_next_session", "Move Tab to Next Session"),
    ("client.tab.mute", "Mute Tab"),
    ("client.tab.unread", "Mark as Unread"),
    // Pane
    ("pane.split", "Split Pane"),
    ("pane.split.left", "Split Pane Left"),
    ("pane.split.right", "Split Pane Right"),
    ("pane.split.up", "Split Pane Up"),
    ("pane.split.down", "Split Pane Down"),
    ("pane.split.auto", "Split Pane Best Fit"),
    ("pane.focus", "Focus Pane"),
    ("pane.focus.left", "Focus Pane Left"),
    ("pane.focus.right", "Focus Pane Right"),
    ("pane.focus.up", "Focus Pane Up"),
    ("pane.focus.down", "Focus Pane Down"),
    ("pane.focus_next", "Focus Next Pane"),
    ("pane.focus_previous", "Focus Previous Pane"),
    ("client.navigate.back", "Navigate Back"),
    ("client.navigate.forward", "Navigate Forward"),
    ("pane.move", "Move Pane"),
    ("pane.move.left", "Move Pane Left"),
    ("pane.move.right", "Move Pane Right"),
    ("pane.move.up", "Move Pane Up"),
    ("pane.move.down", "Move Pane Down"),
    ("pane.float", "Float Pane"),
    ("pane.new_floating", "New Floating Pane"),
    ("pane.minimize_floating", "Minimize Floating Window"),
    ("pane.minimize_all_floating", "Minimize All Floating Windows"),
    ("pane.zoom", "Zoom Pane"),
    ("pane.close", "Close Pane"),
    ("pane.close_others", "Close Other Panes"),
    ("pane.balance", "Balance Splits"),
    ("pane.resize", "Resize Pane"),
    ("pane.move_to_new_tab", "Move Pane to New Tab"),
    ("pane.move_to_tab", "Move Pane to Tab…"),
    ("pane.go_to_directory", "Go to Directory…"),
    ("pane.go_to", "Go to Anything…"),
    ("pane.view_activity", "View Activity…"),
    ("pane.insert_path", "Insert Path…"),
    ("pane.insert_photo", "Insert Photo…"),
    ("pane.insert_file", "Insert File…"),
    ("pane.copy_id", "Copy Block ID"),
    ("pane.rename", "Rename Pane"),
    ("pane.show_program_resume", "Show Program Resume"),
    ("pane.paste", "Paste into Pane"),
    ("pane.copy", "Copy from Pane"),
    ("pane.select_all", "Select All in Pane"),
    ("pane.copy_mode.enter", "Enter Copy Mode"),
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
    ("pane.send_key", "Send Key"),
    ("client.key.forward", "Send Key to Server"),
    ("client.url.open", "Open URL or File"),
    ("client.prompt.previous", "Jump to Previous Prompt"),
    ("client.prompt.next", "Jump to Next Prompt"),
    ("client.scroll.page_up", "Scroll Page Up"),
    ("client.scroll.page_down", "Scroll Page Down"),
    ("client.scroll.lines", "Scroll by Lines"),
    ("client.scroll.pages", "Scroll by Pages"),
    ("client.scroll.top", "Scroll to Top"),
    ("client.scroll.bottom", "Scroll to Bottom"),
    ("client.quick_look", "Quick Look"),
    // Keys
    ("client.mode.enter", "Enter Mode"),
    ("client.mode.exit", "Exit Mode"),
    ("client.mode.exit_all", "Exit All Modes"),
    ("client.list.next", "Highlight Next List Row"),
    ("client.list.previous", "Highlight Previous List Row"),
    ("client.key_hints.show", "Show Key Hints"),
    // Find
    ("client.find.open", "Find…"),
    ("client.find.next", "Find Next"),
    ("client.find.previous", "Find Previous"),
    // View
    ("client.font.increase", "Increase Font Size"),
    ("client.font.decrease", "Decrease Font Size"),
    ("client.font.reset", "Reset Font Size"),
    ("client.sidebar.toggle", "Toggle Sidebar"),
    ("client.sidebar.activity.toggle", "Toggle Activity"),
    ("client.sidebar.activity.by_session", "Show Activity by Session"),
    ("client.sidebar.activity.by_priority", "Show Activity by Priority"),
    ("client.sidebar.filter.focus", "Focus Tab Filter"),
    ("client.toolbar.tabs.focus", "Focus Toolbar Tabs"),
    ("client.tab_style.toggle", "Toggle Toolbar Layout"),
    ("client.toolbar.reveal", "Reveal Toolbar"),
    ("client.pane_header.reveal", "Reveal Pane Header"),
    ("client.theme.change", "Change Theme…"),
    ("client.theme.import", "Import Theme File"),
    ("client.appearance.switch_mode", "Switch Appearance Mode"),
    ("client.config.copy_path", "Copy Config File Path"),
    ("client.config.reload", "Reload Config"),
];

/// The Mac actions this client doesn't declare, and why.
const LEFT_OUT: &[(&str, &str)] = &[
    ("client.permissions", "macOS only"),
    ("client.update.accept", "updates come from the package"),
    ("client.update.check", "updates come from the package"),
    ("client.update.status", "updates come from the package"),
    ("client.update.set_automation", "updates come from the package"),
    ("client.update.set_channel", "updates come from the package"),
    ("pane.insert_photo", "macOS photo library"),
    ("client.quick_look", "macOS only"),
];

/// Declared under the Mac's name with a title of this client's own.
const TITLED_APART: &[(&str, &str)] =
    &[("pane.minimize_all_floating", "Minimize Floating Windows"), ("client.diagnostics", "Rex Ox Diagnostics")];

#[::core::prelude::v1::test]
fn every_mac_action_is_declared_or_left_out_on_purpose() {
    for (name, title) in MAC {
        let entry = entries().iter().find(|e| e.name == Some(name));
        let left_out = LEFT_OUT.iter().any(|(n, _)| n == name);
        assert!(entry.is_some() != left_out, "{name}: declared {}, left out {left_out}", entry.is_some());
        let Some(entry) = entry else { continue };
        let expected = TITLED_APART.iter().find(|(n, _)| n == name).map_or(*title, |(_, t)| *t);
        assert_eq!(entry.declared_title(), expected, "{name}");
    }
    for (name, _) in LEFT_OUT.iter().chain(TITLED_APART) {
        assert!(MAC.iter().any(|(n, _)| n == name), "{name} isn't a Mac action");
    }
}

/// The Mac palette's root list, top to bottom, as captured on 2026-11-25
/// from Rex for Mac 0.1.0 build 2147: every row's title, and its two
/// headings marked with `#`. A switch reads as it did there.
const MAC_PALETTE: &[&str] = &[
    "Change Session…",
    "Rename Session",
    "Rename Tab",
    "Switch Host",
    "Add Remote Host…",
    "Disconnect Host…",
    "Remove Host…",
    "New Session",
    "New Tab",
    "Go to Directory…",
    "New Window",
    "Move Tab to New Window",
    "Mute Tab",
    "Mark as Unread",
    "Close Tab",
    "Previous Session",
    "Next Session",
    "Refresh Sessions",
    "Collapse Other Sessions",
    "Close Session",
    "Undo Close",
    "Close Window",
    "Enter Full Screen",
    "# Pane",
    "Split Pane Left",
    "Split Pane Right",
    "Split Pane Up",
    "Split Pane Down",
    "Split Pane Best Fit",
    "New Floating Pane",
    "Zoom Pane",
    "Focus Pane Left",
    "Focus Pane Right",
    "Focus Pane Up",
    "Focus Pane Down",
    "Focus Previous Pane",
    "Focus Next Pane",
    "Navigate Back",
    "Find…",
    "Jump to Previous Prompt",
    "Jump to Next Prompt",
    "Scroll Page Up",
    "Scroll Page Down",
    "Quick Look",
    "Insert Path…",
    "Insert Photo…",
    "Insert File…",
    "Rename Pane",
    "Show Program Resume",
    "Copy Block ID",
    "Paste into Pane",
    "Copy from Pane",
    "Select All in Pane",
    "Enter Copy Mode",
    "Clear Terminal",
    "Reset Terminal",
    "# Keys",
    "Enter Mode…",
    "Check for Updates…",
    "Change Update Channel",
    "Change Theme",
    "Migrate theme from Ghostty config",
    "Import Theme File…",
    "Change Interface Style",
    "Tint with theme",
    "Change Terminal Font",
    "Change Terminal Font Size",
    "Increase Font Size",
    "Decrease Font Size",
    "Change Padding Fill",
    "Selection Foreground",
    "Selection Background",
    "Set copy on selection",
    "Disable Rounded Selection Corners",
    "Enable Terminal Font Smoothing",
    "Disable Terminal Font Ligatures",
    "Change Bold and Italic Style",
    "Enable Display P3 Color Space",
    "Change Cursor Style",
    "Change Option Key Behavior",
    "Enable Force Cursor Style",
    "Change Cursor Blink Interval",
    "Enable Cursor Shaders",
    "Change Cursor Shader",
    "Comfortable Pane Style",
    "Compact Pane Style",
    "Disable Autobalance Splits",
    "Enable Focus Follows Mouse",
    "Show Border on Active Pane",
    "Tabs Above",
    "Tabs on the Left",
    "Tabs on the Right",
    "Tabs Below",
    "Switch to Vertical Tabs",
    "Disable Text Contrast Correction",
    "Always Show Pane Headers",
    "Show Pane Headers on Hover",
    "Hide Pane Headers",
    "Enable Tabs Fill Available Space",
    "Change Toolbar Behavior",
    "Change Tab Icon Count",
    "Change Tab Icon Color",
    "Change Shell Icon Theme",
    "Show Back and Forward Buttons",
    "Disable Trackpad Gestures",
    "Change Animation Style",
    "Change App Icon",
    "Change App Icon Visibility",
    "Disable Show Window on Launch",
    "Exclude Pane Header from Program Colors",
    "Change Inactive Pane Fade",
    "Disable Fade Panes for Inactive Windows",
    "Move Minimized Floating Wind…",
    "Change Light Theme",
    "Change Dark Theme",
    "Disable Extended Light Theme Palette",
    "Disable Extended Dark Theme Palette",
    "Change Terminal Font Style",
    "Change Character Spacing",
    "Change Line Height",
    "Change Horizontal Padding",
    "Change Vertical Padding",
    "Enable Force Theme Palette for Text",
    "Change Bold Text Colors",
    "Hide Key Sequence Hints",
    "Enable Smooth Scrolling",
    "Disable Smooth Terminal Resizing",
    "Disable Animation on Copy",
    "Change Links That Open Apps",
    "Hide Recently Used Paths",
    "Disable Prefer Generated Titles",
    "Change Notification Position",
    "Hide Activity in Tabs",
    "Hide System Notifications",
    "Disable Dock Icon Badge",
    "Disable Activity Sounds",
    "Change Activity Sound Volume",
    "Exclude Idle Processes from Activity",
    "Stop Animating Blocked Tabs",
    "Change Working Status",
    "Change Blocked Status",
    "Change Error Status",
    "Change Done Status",
    "Disable Terminal Notifications",
    "Change SSH Agent",
    "Enable Developer Mode",
    "Show Activity",
    "Show Activity by Session",
    "Show Activity by Priority",
    "Focus Tab Filter",
    "Auto Color Scheme",
    "Light Color Scheme",
    "Dark Color Scheme",
    "Pair Device with QR Code…",
    "Settings…",
    "Open Onboarding Session…",
    "Grant System Permissions…",
    "Copy Version Info",
    "Copy Debug Info",
    "Install Rex for Agents",
    "Restart Server…",
    "Copy Config File Path",
    "Reload Config",
];

/// The Mac palette's rows this client doesn't list, and why.
const NOT_LISTED: &[(&str, &str)] = &[
    ("Quick Look", "macOS only"),
    ("Insert Photo…", "macOS photo library"),
    ("Check for Updates…", "updates come from the package"),
    ("Change Update Channel", "updates come from the package"),
    ("Change Interface Style", "no Glass style"),
    ("Enable Terminal Font Smoothing", "no such setting yet"),
    ("Enable Display P3 Color Space", "macOS only"),
    ("Change Option Key Behavior", "macOS only"),
    ("Enable Cursor Shaders", "this client's switch says Disable Cursor Shaders while it is on"),
    ("Change Cursor Shader", "this client has one cursor shader"),
    ("Change App Icon", "macOS only"),
    ("Change App Icon Visibility", "macOS only"),
    ("Disable Show Window on Launch", "no such setting yet"),
    ("Grant System Permissions…", "macOS only"),
];

/// The settings the Mac capture had, where they aren't the defaults,
/// so the switches read as they did there.
fn as_captured() -> crate::settings::Settings {
    crate::settings::Settings {
        highlight_active_pane: false,
        smooth_scrolling: false,
        scroll_momentum: false,
        autobalance_splits: true,
        ligatures: true,
        include_idle_processes: true,
        cursor_trail: true,
        ..crate::settings::Settings::default()
    }
}

/// Every Mac row is listed, in the Mac's order and under its heading,
/// or left out for a reason. Rows only this client lists sit between.
#[::core::prelude::v1::test]
fn the_root_list_follows_the_mac_palette() {
    let items = commands(&crate::keybind::Keymap::default(), &as_captured());
    let mut heading = Group::Commands;
    let mut mac = Vec::new();
    for title in MAC_PALETTE {
        match *title {
            "# Pane" => heading = Group::Pane,
            "# Keys" => heading = Group::Keys,
            _ if NOT_LISTED.iter().any(|(t, _)| t == title) => {
                assert!(!items.iter().any(|i| i.title == *title), "{title} is listed");
            }
            "Move Minimized Floating Wind…" => mac.push(("Move Minimized Floating Windows".to_owned(), heading)),
            "Settings…" | "Open Onboarding Session…" => mac.push((without_ellipsis(title).to_owned(), heading)),
            _ => mac.push((title.to_string(), heading)),
        }
    }
    let ours: Vec<(String, Group)> =
        items.iter().filter(|i| mac.iter().any(|(t, _)| *t == i.title)).map(|i| (i.title.clone(), i.group)).collect();
    assert_eq!(ours, mac);
    for (title, _) in NOT_LISTED {
        assert!(MAC_PALETTE.contains(title), "{title} isn't a Mac row");
    }
    assert_eq!(items.first().map(|i| i.title.as_str()), Some("Change Session…"));
}

#[::core::prelude::v1::test]
fn action_names_drop_only_a_trailing_ellipsis() {
    for (title, expected) in [
        ("Find…", "Find"),
        ("Find...", "Find"),
        ("Settings", "Settings"),
        ("From… to", "From… to"),
        ("Label.", "Label."),
    ] {
        assert_eq!(without_ellipsis(title), expected);
    }
}

#[::core::prelude::v1::test]
fn palette_keeps_ellipses_on_rows_that_ask_for_input() {
    let items = commands(&crate::keybind::Keymap::default(), &crate::settings::Settings::default());
    let titled: Vec<_> = items.iter().map(|i| i.title.as_str()).filter(|t| without_ellipsis(t) != *t).collect();
    assert_eq!(
        titled,
        [
            "Change Session…",
            "Add Remote Host…",
            "Connect Host…",
            "Disconnect Host…",
            "Remove Host…",
            "Forward Port…",
            "Close Port Forward…",
            "New Session on Host…",
            "Go to Directory…",
            "Go to Anything…",
            "Move Tab to Session…",
            "Move Pane to Tab…",
            "Find…",
            "Insert Path…",
            "Insert File…",
            "Upload to Pane Folder…",
            "Download from Pane…",
            "Enter Mode…",
            "Import Theme File…",
            "Pair Device with QR Code…",
            "Restart Server…",
        ]
    );
}

#[::core::prelude::v1::test]
fn every_setting_is_placed_once() {
    for d in crate::setting_actions::DECLS {
        assert_eq!(entries().iter().filter(|e| e.name == Some(d.name)).count(), 1, "{}", d.name);
    }
}

#[::core::prelude::v1::test]
fn the_dock_badge_switch_sits_between_system_notifications_and_sounds() {
    let command = Command::Setting("client.setting.notifications.activity.dock_badge", None);
    let keys = crate::keybind::Keymap::default();
    for (dock_badge, title) in [(true, "Disable Dock Icon Badge"), (false, "Enable Dock Icon Badge")] {
        let settings = crate::settings::Settings { dock_badge, ..crate::settings::Settings::default() };
        let items = commands(&keys, &settings);
        let at = items.iter().position(|i| i.action == Action::Run(command.clone())).unwrap();
        assert_eq!(items[at].group, Group::Keys);
        assert_eq!(
            items[at - 1..=at + 1].iter().map(|i| i.title.as_str()).collect::<Vec<_>>(),
            ["Hide System Notifications", title, "Disable Activity Sounds"]
        );
    }
}

#[::core::prelude::v1::test]
fn trackpad_gestures_palette_offers_the_opposite_of_the_current_setting() {
    let name = "client.setting.interface.gestures.use_gestures";
    let command = Command::Setting(name, None);
    let entry = by_shortcut(name).unwrap();
    assert_eq!(entry.declared_title(), "Use Trackpad Gestures");
    assert_eq!(entry.scope, Scope::App);
    assert!(!opens_list(&command));

    let keys = crate::keybind::Keymap::default();
    for (trackpad_gestures, title) in [(true, "Disable Trackpad Gestures"), (false, "Enable Trackpad Gestures")] {
        let settings = crate::settings::Settings { trackpad_gestures, ..Default::default() };
        let items = commands(&keys, &settings);
        let row = items.iter().find(|i| i.action == Action::Run(command.clone())).unwrap();
        assert_eq!(row.title, title);
        assert_eq!(row.group, Group::Keys);
    }
}

#[::core::prelude::v1::test]
fn smooth_scrolling_palette_and_shortcut_run_the_same_switch() {
    let name = "client.setting.terminal.scrolling.smooth";
    let cmd = Command::Setting(name, None);
    let entry = by_shortcut(name).unwrap();
    assert_eq!(entry.name, Some(name));
    assert_eq!(entry.declared_title(), "Smooth Scrolling");
    assert_eq!(entry.scope, Scope::App);
    assert!(!opens_list(&cmd));

    let mut settings = crate::settings::Settings::default();
    let shortcut = settings.shortcuts.iter_mut().find(|s| s.id == name).unwrap();
    assert!(shortcut.effective_keys().is_empty());
    shortcut.custom_keys = Some(vec!["Ctrl+Alt+F12".to_owned()]);
    let keys = crate::keybind::Keymap::new(&settings.shortcuts);
    assert_eq!(keys.lookup(&stroke("Ctrl+Alt+F12")), Some(cmd.clone()));

    for (on, title) in [(false, "Enable Smooth Scrolling"), (true, "Disable Smooth Scrolling")] {
        settings.smooth_scrolling = on;
        let row = commands(&keys, &settings).into_iter().find(|i| i.action == Action::Run(cmd.clone())).unwrap();
        assert_eq!(row.title, title);
        assert_eq!(row.group, Group::Keys);
        assert_eq!(row.keys.as_deref(), Some("Ctrl+Alt+F12"));
    }
}

#[::core::prelude::v1::test]
fn smooth_terminal_resizing_palette_and_shortcut_run_the_same_switch() {
    let name = "client.setting.terminal.resizing.smooth";
    let cmd = Command::Setting(name, None);
    let entry = by_shortcut(name).unwrap();
    assert_eq!(entry.name, Some(name));
    assert_eq!(entry.declared_title(), "Smooth Terminal Resizing");
    assert_eq!(entry.scope, Scope::App);
    assert!(!opens_list(&cmd));

    let mut settings = crate::settings::Settings::default();
    let shortcut = settings.shortcuts.iter_mut().find(|s| s.id == name).unwrap();
    assert!(shortcut.effective_keys().is_empty());
    shortcut.custom_keys = Some(vec!["Ctrl+Alt+F11".to_owned()]);
    let keys = crate::keybind::Keymap::new(&settings.shortcuts);
    assert_eq!(keys.lookup(&stroke("Ctrl+Alt+F11")), Some(cmd.clone()));

    for (on, title) in [(true, "Disable Smooth Terminal Resizing"), (false, "Enable Smooth Terminal Resizing")] {
        settings.smooth_terminal_resizing = on;
        let row = commands(&keys, &settings).into_iter().find(|i| i.action == Action::Run(cmd.clone())).unwrap();
        assert_eq!(row.title, title);
        assert_eq!(row.group, Group::Keys);
        assert_eq!(row.keys.as_deref(), Some("Ctrl+Alt+F11"));
    }
}

#[::core::prelude::v1::test]
fn the_layout_switch_names_the_other_orientation() {
    let title = |layout| {
        let s = crate::settings::Settings { toolbar_layout: layout, ..crate::settings::Settings::default() };
        let items = commands(&crate::keybind::Keymap::default(), &s);
        items.into_iter().find(|i| i.action == Action::SetTabLayout(layout.flipped())).unwrap().title
    };
    use crate::settings::ToolbarLayout::{Above, Below, Left, Right};
    assert_eq!(
        [Above, Below, Left, Right].map(title),
        [
            "Switch to Vertical Tabs",
            "Switch to Vertical Tabs",
            "Switch to Horizontal Tabs",
            "Switch to Horizontal Tabs"
        ]
    );
}

#[::core::prelude::v1::test]
fn the_actions_that_had_no_shortcut_can_be_bound() {
    for id in [
        "app.activity",
        "app.fullscreen",
        "pane.focus_next",
        "pane.focus_previous",
        "pane.split_auto",
        "pane.split_left",
        "pane.split_up",
        "app.window_new",
        "app.window_close",
    ] {
        assert!(by_shortcut(id).is_some(), "{id} has no shortcut entry");
    }
}

#[::core::prelude::v1::test]
fn selection_sources_can_bind_the_picker_or_a_value() {
    for name in ["client.setting.terminal.selection.foreground", "client.setting.terminal.selection.background"] {
        let picker = Command::Setting(name, None);
        assert_eq!(by_shortcut(name).unwrap().scope, Scope::App);
        assert_eq!(shortcut_command(name), Some(picker.clone()));
        assert_eq!(shortcut_for(&picker), Some(name));
        assert!(opens_list(&picker));
        assert!(crate::keybind::Keymap::default().hint(&picker).is_none());
        for key in ["theme", "cell_foreground", "cell_background"] {
            let id = format!("{name}={key}");
            let explicit = Command::Setting(name, Some(serde_json::json!(key)));
            assert!(!opens_list(&explicit));
            assert!(crate::keybind::Keymap::default().hint(&explicit).is_none());
            assert_eq!(shortcut_command(&id), Some(explicit));
            assert_eq!(shortcut_argument(&id), Some("value"));
            assert_eq!(shortcut_action(&id), Some((name, Some(serde_json::json!({"value": key})))));
        }
    }
}

/// Switch Host opens a list now, so the root list names it once rather
/// than repeating every host as a row of its own.
#[::core::prelude::v1::test]
fn the_root_list_does_not_repeat_each_host() {
    let settings = crate::settings::Settings {
        remote_hosts: vec![
            crate::settings::RemoteHost {
                id: "studio".to_owned(),
                name: "Studio".to_owned(),
                address: "https://studio:8443".to_owned(),
                icon: crate::settings::HostIcon::Server,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
            crate::settings::RemoteHost {
                id: "lab".to_owned(),
                name: "Lab".to_owned(),
                address: "https://lab.ts.net".to_owned(),
                icon: crate::settings::HostIcon::Cloud,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
        ],
        ..crate::settings::Settings::default()
    };
    let items = commands(&crate::keybind::Keymap::default(), &settings);
    let switch_host = Action::Run(Command::Host(crate::host_picker::HostVerb::Switch, None));
    assert!(items.iter().any(|i| i.action == switch_host), "Switch Host stays");
    assert!(opens_list(&Command::Host(crate::host_picker::HostVerb::Switch, None)));
    assert!(
        !items.iter().any(|i| i.title.starts_with("Switch to Host: ") || i.title == "Switch to This Computer"),
        "no host is its own root row"
    );
}

#[::core::prelude::v1::test]
fn titles_are_unique() {
    let mut titles: Vec<String> = commands(&crate::keybind::Keymap::default(), &crate::settings::Settings::default())
        .into_iter()
        .map(|i| i.title)
        .collect();
    let n = titles.len();
    titles.sort();
    titles.dedup();
    assert_eq!(titles.len(), n);
}

/// The keystroke a hint such as "Ctrl+Shift+PgUp" names, as GPUI
/// delivers it: a shifted symbol arrives without shift.
fn stroke(hint: &str) -> Keystroke {
    let mut m = Modifiers::default();
    // The key itself follows the last `+`, which a `Ctrl++` still leaves.
    let (mods, key) = hint.rsplit_once('+').unwrap_or(("", hint));
    for part in mods.split('+').filter(|p| !p.is_empty()) {
        match part {
            "Ctrl" => m.control = true,
            "Alt" => m.alt = true,
            "Shift" => m.shift = true,
            _ => {}
        }
    }
    let key = match key {
        "PgUp" => "pageup".to_owned(),
        "PgDn" => "pagedown".to_owned(),
        "⏎" => "enter".to_owned(),
        "←" => "left".to_owned(),
        "→" => "right".to_owned(),
        "↑" => "up".to_owned(),
        "↓" => "down".to_owned(),
        "'" if m.shift => {
            m.shift = false;
            "\"".to_owned()
        }
        "," if m.shift => {
            m.shift = false;
            "<".to_owned()
        }
        k => k.to_lowercase(),
    };
    Keystroke { modifiers: m, key, key_char: None }
}

#[::core::prelude::v1::test]
fn every_hint_is_the_key_that_runs_its_row() {
    let mut seen: Vec<String> = Vec::new();
    for item in commands(&crate::keybind::Keymap::default(), &crate::settings::Settings::default()) {
        let Some(keys) = item.keys.clone() else { continue };
        assert!(!seen.contains(&keys), "{keys} shown on two rows");
        seen.push(keys.clone());
        let cmd = item.action.shortcut_command().unwrap_or_else(|| panic!("{} runs no command", item.title));
        assert_eq!(
            crate::workspace::shortcut(&stroke(&keys), &crate::keybind::Keymap::default()).as_ref(),
            Some(cmd),
            "{} shows {keys}",
            item.title
        );
    }
}

#[::core::prelude::v1::test]
fn rows_that_open_a_list_are_the_beta_chevron_rows() {
    let chevrons: Vec<String> = commands(&crate::keybind::Keymap::default(), &crate::settings::Settings::default())
        .into_iter()
        .filter(|i| i.action.opens_step())
        .map(|i| i.title)
        .collect();
    for beta in ["Change Session…", "Rename Session", "Rename Tab", "Go to Directory…", "Change Theme"] {
        assert!(chevrons.iter().any(|t| t == beta), "{beta} has no chevron");
    }
}

#[::core::prelude::v1::test]
fn enter_mode_opens_a_list_only_from_the_palette() {
    let items = commands(&crate::keybind::Keymap::default(), &crate::settings::Settings::default());
    let row = items.iter().find(|i| i.group == Group::Keys).unwrap();
    assert_eq!(row.title, "Enter Mode…");
    assert_eq!(row.action, Action::OpenStep(Mode::Modes));
    assert!(row.action.opens_step());
    assert_eq!(row.keys, None);
    let entry = by_shortcut(MODE_ENTER).unwrap();
    assert_eq!(entry.name, Some(MODE_ENTER));
    assert_eq!(entry.title, row.title);
    assert_eq!(entry.declared_title(), "Enter Mode");
    assert_eq!(entry.palette_step, Some(Mode::Modes));
    assert_eq!(shortcut_command(MODE_ENTER), None);
    assert!(matches!(entry.run, Run::EnterMode));
}

#[::core::prelude::v1::test]
fn every_registry_entry_has_an_explicit_remote_scope() {
    for entry in entries() {
        assert_ne!(entry.scope, Scope::Unclassified, "{} has no Remote Control policy", entry.title);
        if entry.name.is_none() {
            assert_eq!(entry.scope, Scope::LocalOnly, "{} has no remote action name", entry.title);
        }
    }
}

/// `pane.split` with a direction runs the `pane.split.*` entry's command,
/// so it must check what that entry would.
#[::core::prelude::v1::test]
fn a_direction_has_the_scope_of_the_entries_it_runs() {
    for e in entries().iter().filter(|e| matches!(e.run, Run::Direction)) {
        let prefix = format!("{}.", e.name.unwrap());
        let runs: Vec<&Entry> =
            entries().iter().filter(|o| o.name.is_some_and(|n| n.starts_with(prefix.as_str()))).collect();
        assert!(!runs.is_empty(), "{prefix}");
        for o in runs {
            assert_eq!(o.scope, e.scope, "{:?}", o.name);
        }
    }
}

/// Every row, in order, as the default keymap shows them. Developer Mode
/// reveals its experimental row, so the list holds with it on.
#[::core::prelude::v1::test]
fn palette_rows_are_unchanged() {
    let expected: &[&str] = &[
        "Change Session…",
        "Rename Session",
        "Rename Tab",
        "Switch Host",
        "Add Remote Host…",
        "Connect Host…",
        "Disconnect Host…",
        "Remove Host…",
        "Forward Port…",
        "Close Port Forward…",
        "New Session",
        "New Session on Host…",
        "New Tab",
        "Go to Directory…",
        "Go to Anything…",
        "New Window",
        "Move Tab to New Window",
        "Move Tab to Previous Session",
        "Move Tab to Next Session",
        "Move Tab to Session…",
        "Float Tab",
        "Show Previous Tab",
        "Show Next Tab",
        "Move Tab Backward",
        "Move Tab Forward",
        "Move Session Up",
        "Move Session Down",
        "Mute Tab",
        "Mark as Unread",
        "Close Tab",
        "Close Other Tabs",
        "Previous Session",
        "Next Session",
        "Refresh Sessions",
        "Collapse Session",
        "Expand Session",
        "Collapse Other Sessions",
        "Close Session",
        "Undo Close",
        "Close Window",
        "Enter Full Screen",
        "About Rex",
        "Install Update and Relaunch",
        "Relaunch when Idle",
        "Rex Help",
        "Quit Rex",
        "Split Pane Left",
        "Split Pane Right",
        "Split Pane Up",
        "Split Pane Down",
        "Split Pane Best Fit",
        "Float Pane",
        "New Floating Pane",
        "Minimize Floating Window",
        "Minimize Floating Windows",
        "Zoom Pane",
        "Focus Pane Left",
        "Focus Pane Right",
        "Focus Pane Up",
        "Focus Pane Down",
        "Focus Previous Pane",
        "Focus Next Pane",
        "Move Pane Left",
        "Move Pane Right",
        "Move Pane Up",
        "Move Pane Down",
        "Move Pane to Tab…",
        "Move Pane to New Tab",
        "Balance Splits",
        "Close Pane",
        "Close Other Panes",
        "Navigate Back",
        "Navigate Forward",
        "Find…",
        "Find Next",
        "Find Previous",
        "Jump to Previous Prompt",
        "Jump to Next Prompt",
        "Scroll Page Up",
        "Scroll Page Down",
        "Scroll to Top",
        "Scroll to Bottom",
        "Insert Path…",
        "Insert File…",
        "Upload to Pane Folder…",
        "Download from Pane…",
        "Rename Pane",
        "Show Program Resume",
        "Copy Block ID",
        "Paste into Pane",
        "Copy from Pane",
        "Select All in Pane",
        "Enter Copy Mode",
        "Clear Terminal",
        "Reset Terminal",
        "Enter Mode…",
        "Change Theme",
        "Migrate theme from Ghostty config",
        "Import Theme File…",
        "Tint with theme",
        "Change Window Opacity",
        "More Opaque Window",
        "More Translucent Window",
        "Change Startup Command",
        "Change New Session Default Folder",
        "Change Terminal Font",
        "Change Terminal Font Size",
        "Increase Font Size",
        "Decrease Font Size",
        "Reset Font Size",
        "Change Padding Fill",
        "Selection Foreground",
        "Selection Background",
        "Set copy on selection",
        "Disable Rounded Selection Corners",
        "Change Character Spacing in Pixels",
        "Enable Terminal Font Ligatures",
        "Change Bold Weight",
        "Change Bold and Italic Style",
        "Change Cursor Style",
        "Enable Force Cursor Style",
        "Change Cursor Blink Interval",
        "Disable Cursor Shaders",
        "Comfortable Pane Style",
        "Compact Pane Style",
        "Enable Autobalance Splits",
        "Enable Focus Follows Mouse",
        "Hide Border on Active Pane",
        "Change Active Pane Highlight Color",
        "Change Active Pane Highlight Opacity",
        "Change Active Pane Highlight Animation",
        "Show Glow Around Active Pane",
        "Tabs Above",
        "Tabs on the Left",
        "Tabs on the Right",
        "Tabs Below",
        "Switch to Vertical Tabs",
        "Disable Text Contrast Correction",
        "Always Show Pane Headers",
        "Show Pane Headers on Hover",
        "Hide Pane Headers",
        "Show Pane Shadows",
        "Change Progress in Panes",
        "Show Tab Numbers",
        "Enable Tabs Fill Available Space",
        "Change Confirm Before Closing",
        "Change Closing Last Tab",
        "Change Toolbar Behavior",
        "Change Tab Icon Count",
        "Change Tab Icon Color",
        "Change Shell Icon Theme",
        "Hide Each Process in Tabs",
        "Show Back and Forward Buttons",
        "Change Sidebar Text Size",
        "Disable Preserve Width When Resizing Sidebar",
        "Change Sidebar Swipe Gesture",
        "Disable Trackpad Gestures",
        "Change Animation Style",
        "Disable Reopen Last Session on Launch",
        "Exclude Pane Header from Program Colors",
        "Change Inactive Pane Fade",
        "Change Inactive Pane Fade Amount",
        "Change Content Opacity",
        "Change Surface Opacity",
        "Disable Fade Panes for Inactive Windows",
        "Move Minimized Floating Windows",
        "Change Light Theme",
        "Change Dark Theme",
        "Disable Extended Light Theme Palette",
        "Disable Extended Dark Theme Palette",
        "Change Terminal Font Style",
        "Change Terminal Font Weight",
        "Change Character Spacing",
        "Change Fallback Fonts",
        "Change Line Height",
        "Change Horizontal Padding",
        "Change Vertical Padding",
        "Enable Force Theme Palette for Text",
        "Change Bold Text Colors",
        "Hide Key Sequence Hints",
        "Enable Smooth Scrolling",
        "Enable Touchpad Momentum",
        "Disable Smooth Terminal Resizing",
        "Disable Animation on Copy",
        "Change Links That Open Apps",
        "Change Link Handling",
        "Disable Right-Click Menu in Mouse Programs",
        "Hide Recently Used Paths",
        "Disable Prefer Generated Titles",
        "Change Notification Position",
        "Hide Activity in Tabs",
        "Hide System Notifications",
        "Disable Dock Icon Badge",
        "Disable Activity Sounds",
        "Change Activity Sound Volume",
        "Include Idle Processes in Activity",
        "Stop Animating Blocked Tabs",
        "Change Working Status",
        "Change Blocked Status",
        "Change Error Status",
        "Change Done Status",
        "Disable Terminal Notifications",
        "Change SSH Agent",
        "Change SSH Agent Socket",
        "Change Terminal Anchoring",
        "Enable New Quick Switcher",
        "Disable Developer Mode",
        "Toggle Sidebar",
        "Show Activity",
        "Show Activity by Session",
        "Show Activity by Priority",
        "Focus Tab Filter",
        "Focus Toolbar Tabs",
        "Reveal Toolbar",
        "Reveal Pane Header",
        "Auto Color Scheme",
        "Light Color Scheme",
        "Dark Color Scheme",
        "Change Icon Style",
        "Switch Appearance Mode",
        "Pair Device with QR Code…",
        "Settings",
        "Change Shortcut",
        "Rex Diagnostics",
        "Open Onboarding Session",
        "Copy Version Info",
        "Copy Debug Info",
        "Install Rex for Agents",
        "Restart Server…",
        "Copy Config File Path",
        "Reload Config",
        "Show Tab in Its Own Window",
        "Restore to This Window",
        SHOW_PANE_WINDOW,
        "Toggle Quick Terminal",
    ];
    let settings = crate::settings::Settings {
        developer_mode: true,
        ligatures: false,
        cursor_trail: true,
        autobalance_splits: false,
        highlight_active_pane: true,
        smooth_scrolling: false,
        scroll_momentum: false,
        include_idle_processes: false,
        ..crate::settings::Settings::default()
    };
    let items = commands(&crate::keybind::Keymap::default(), &settings);
    let mut expected = expected.to_vec();
    for &(id, old_title, new_title) in LINUX_TITLE_OVERRIDES {
        let index = expected.iter().position(|title| *title == old_title).unwrap();
        let entry = entries().iter().find(|e| e.name == Some(id)).unwrap();
        assert_eq!(entry.scope, Scope::App, "{id}");
        let group = if id == "client.diagnostics" { Group::Keys } else { Group::Commands };
        assert_eq!(items[index].group, group, "{id}");
        assert_eq!(items[index].action, Action::Run(entry.command().unwrap()), "{id}");
        expected[index] = new_title;
    }
    let titles: Vec<_> = items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles, expected);
}

#[::core::prelude::v1::test]
fn close_port_forward_has_its_own_unbound_shortcut() {
    let id = "client.host.close_port_forward";
    let entry = by_shortcut(id).unwrap();
    assert_eq!(entry.name, Some(id));
    assert!(entry.row && !entry.repeats);
    assert_eq!(shortcut_command(id), Some(Command::ClosePortForward));
    let shortcut = crate::settings::default_shortcuts().into_iter().find(|e| e.id == id).unwrap();
    assert!(shortcut.default_keys.is_empty());
}

#[::core::prelude::v1::test]
fn move_tab_session_picker_has_an_optional_nonrepeating_shortcut() {
    let id = "client.tab.move_to_session";
    let entry = by_shortcut(id).unwrap();
    assert_eq!(entry.name, Some(id));
    assert_eq!(entry.scope, Scope::Session);
    assert!(entry.row && !entry.repeats);
    assert_eq!(shortcut_command(id), Some(Command::MoveTabToChosenSession));
    let shortcut = crate::settings::default_shortcuts().into_iter().find(|e| e.id == id).unwrap();
    assert!(shortcut.default_keys.is_empty());
}

#[::core::prelude::v1::test]
fn relaunch_when_idle_is_local_and_has_no_default_chord() {
    let id = "client.update.accept_when_idle";
    let entry = by_shortcut(id).unwrap();
    assert_eq!(entry.name, Some(id));
    assert_eq!(entry.scope, Scope::LocalOnly);
    assert!(entry.row && !entry.repeats);
    assert_eq!(shortcut_command(id), Some(Command::RelaunchWhenIdle));
    let shortcut = crate::settings::default_shortcuts().into_iter().find(|e| e.id == id).unwrap();
    assert!(shortcut.default_keys.is_empty());
}

#[::core::prelude::v1::test]
fn install_and_relaunch_is_local_and_has_no_default_chord() {
    let id = "client.update.install";
    let entry = by_shortcut(id).unwrap();
    assert_eq!(entry.name, Some(id));
    assert_eq!(entry.scope, Scope::LocalOnly);
    assert!(entry.row && !entry.repeats);
    assert_eq!(shortcut_command(id), Some(Command::InstallAndRelaunch));
    let shortcut = crate::settings::default_shortcuts().into_iter().find(|e| e.id == id).unwrap();
    assert!(shortcut.default_keys.is_empty());
}

#[::core::prelude::v1::test]
fn quick_terminal_palette_and_shortcut_share_a_local_nonrepeating_command() {
    let cmd = Command::ToggleQuickTerminal;
    let entry = by_shortcut(QUICK_TERMINAL_ACTION).unwrap();
    assert_eq!(entry.name, Some(QUICK_TERMINAL_ACTION));
    assert_eq!(entry.title, "Toggle Quick Terminal");
    assert_eq!(entry.category, Some("App"));
    assert_eq!(
        entry.keywords,
        Some("quick terminal quake dropdown drop down hotkey window global summon toggle_quick_terminal")
    );
    assert_eq!(entry.scope, Scope::LocalOnly);
    assert!(entry.row);
    assert!(!entry.repeats);
    assert!(!repeats(&cmd));
    assert!(!opens_list(&cmd));
    assert_eq!(shortcut_command(QUICK_TERMINAL_ACTION), Some(cmd.clone()));
    assert_eq!(shortcut_for(&cmd), Some(QUICK_TERMINAL_ACTION));
    assert_eq!(shortcut_action(QUICK_TERMINAL_ACTION), Some((QUICK_TERMINAL_ACTION, None)));

    let settings = crate::settings::Settings::default();
    let keys = crate::keybind::Keymap::new(&settings.shortcuts);
    assert!(keys.hint(&cmd).is_none());
    let rows = commands(&keys, &settings);
    let row = rows.iter().find(|row| row.title == "Toggle Quick Terminal").unwrap();
    assert_eq!(row.action, Action::Run(cmd));
    assert_eq!(row.keywords, entry.keywords.unwrap());
    assert!(row.keys.is_none());
}

#[::core::prelude::v1::test]
fn quick_terminal_accepts_a_user_shortcut_without_a_default_key() {
    let mut settings = crate::settings::Settings::default();
    let shortcut = settings.shortcuts.iter_mut().find(|s| s.id == QUICK_TERMINAL_ACTION).unwrap();
    assert_eq!(shortcut.group, "App");
    assert_eq!(shortcut.label(), "Toggle Quick Terminal");
    assert!(shortcut.default_keys.is_empty());
    assert!(shortcut.effective_keys().is_empty());
    assert!(shortcut.custom_keys.is_none());
    shortcut.custom_keys = Some(vec!["Ctrl+Alt+F12".to_owned()]);

    let cmd = Command::ToggleQuickTerminal;
    let keys = crate::keybind::Keymap::new(&settings.shortcuts);
    assert_eq!(crate::workspace::shortcut(&stroke("Ctrl+Alt+F12"), &keys), Some(cmd.clone()));
    let row = commands(&keys, &settings).into_iter().find(|row| row.action == Action::Run(cmd.clone())).unwrap();
    assert_eq!(row.title, "Toggle Quick Terminal");
    assert_eq!(row.keys.as_deref(), Some("Ctrl+Alt+F12"));
}

#[::core::prelude::v1::test]
fn repeat_metadata_matches_commands() {
    assert!(repeats(&Command::NextTab));
    assert!(!repeats(&Command::NewTab));
}

#[::core::prelude::v1::test]
fn developer_mode_reveals_the_experimental_rows() {
    let titles = |developer_mode| {
        let settings = crate::settings::Settings { developer_mode, ..crate::settings::Settings::default() };
        let rows: Vec<String> =
            commands(&crate::keybind::Keymap::default(), &settings).into_iter().map(|i| i.title).collect();
        rows
    };
    let off = titles(false);
    let on = titles(true);
    assert!(!off.iter().any(|t| t == "Change Terminal Anchoring"), "an experimental row is listed while off");
    assert!(on.iter().any(|t| t == "Change Terminal Anchoring"));
    assert!(!off.iter().any(|t| t == "Enable New Quick Switcher"));
    assert!(on.iter().any(|t| t == "Enable New Quick Switcher"));
    assert_eq!(off.len() + 2, on.len());
    // The switch that turns it on stays listed either way.
    assert!(off.iter().any(|t| t == "Enable Developer Mode"));
    assert!(on.iter().any(|t| t == "Disable Developer Mode"));
}
