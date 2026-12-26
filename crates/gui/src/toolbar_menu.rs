//! The menu a right click on empty toolbar space opens: the session and tab
//! actions the Mac app puts there, and the Customize View submenu of the
//! settings it reaches from its menu bar. Every row does what its palette
//! action does, so the toolbar needs no actions of its own.

use gpui_kit::{prelude::*, *};

use crate::{
    contextmenu::Entry,
    icons::IconName,
    keybind::Keymap,
    workspace::{Command, Workspace},
};

/// The settings Customize View changes, by the name their palette actions
/// use.
const COLOR_SCHEME: &str = "client.setting.interface.appearance.scheme";
const TOOLBAR_LAYOUT: &str = "client.setting.interface.toolbar.layout";
const PANE_STYLE: &str = "client.setting.interface.panes.density";
const PANE_HEADERS: &str = "client.setting.interface.panes.headers";

/// The toolbar menu's rows, with the keys the user's bindings give them.
pub fn menu(keys: &Keymap) -> Vec<Entry> {
    vec![
        Entry::item("New Tab", Command::NewTab).icon(crate::icons::NEW_TAB).hint(keys.hint(&Command::NewTab)),
        Entry::Separator,
        Entry::item("Rename Session…", Command::RenameSession)
            .icon(IconName::Pencil)
            .hint(keys.hint(&Command::RenameSession)),
        Entry::item("Close Session", Command::CloseSession)
            .icon(IconName::SquareTerminal)
            .hint(keys.hint(&Command::CloseSession)),
        Entry::Separator,
        Entry::item("New Session", Command::NewSession)
            .icon(crate::icons::NEW_SESSION)
            .hint(keys.hint(&Command::NewSession)),
        Entry::item("Add Remote Host…", Command::OpenAddHostStep).icon(IconName::Globe),
        Entry::Separator,
        Entry::submenu("Customize View", customize_view()).icon(IconName::SlidersHorizontal),
    ]
}

/// What Customize View holds. Each row opens the step its palette row opens.
/// The Mac app's Interface Style is a platform feature with no Linux
/// setting, so it has no row.
fn customize_view() -> Vec<Entry> {
    let setting = |label: &str, name: &'static str| Entry::item(label, Command::OpenSettingStep(name)).chevron();
    vec![
        Entry::item("Change Theme…", Command::ChooseTheme),
        setting("Color Scheme", COLOR_SCHEME),
        setting("Toolbar Layout", TOOLBAR_LAYOUT),
        setting("Pane Style", PANE_STYLE),
        setting("Pane Headers", PANE_HEADERS),
    ]
}

impl Workspace {
    /// Opens the toolbar menu where the pointer asked for it, in window
    /// coordinates.
    pub fn open_toolbar_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let rows = menu(&self.keys);
        self.open_context_menu(rows, None, at, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(rows: &[Entry]) -> Vec<String> {
        rows.iter()
            .filter_map(|e| match e {
                Entry::Item(i) => Some(i.label.to_string()),
                Entry::Separator => None,
            })
            .collect()
    }

    fn row<'a>(rows: &'a [Entry], label: &str) -> &'a crate::contextmenu::MenuItem {
        rows.iter()
            .find_map(|e| match e {
                Entry::Item(i) if i.label == label => Some(i),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no row {label}"))
    }

    #[::core::prelude::v1::test]
    fn the_menu_lists_the_actions_the_mac_puts_on_the_toolbar() {
        let keys = Keymap::default();
        let rows = menu(&keys);
        assert_eq!(
            labels(&rows),
            ["New Tab", "Rename Session…", "Close Session", "New Session", "Add Remote Host…", "Customize View"]
        );
        // Every row says what it does with an icon, and Customize View opens
        // a submenu.
        for e in &rows {
            let Entry::Item(i) = e else { continue };
            assert!(i.icon.is_some(), "{} has no icon", i.label);
        }
        assert_eq!(row(&rows, "Add Remote Host…").action, Some(Command::OpenAddHostStep));
        assert!(row(&rows, "Customize View").submenu.is_some());
        assert!(row(&rows, "Customize View").chevron);
    }

    #[::core::prelude::v1::test]
    fn the_menu_shows_the_keys_the_user_has_bound() {
        let keys = Keymap::default();
        let rows = menu(&keys);
        assert_eq!(row(&rows, "New Tab").hint.as_deref(), Some("Ctrl+Shift+T"));
        assert_eq!(row(&rows, "New Session").hint.as_deref(), Some("Ctrl+Shift+N"));
        // These ship unbound, and a tooltip or a menu says nothing then.
        assert_eq!(row(&rows, "Rename Session…").hint, None);
        assert_eq!(row(&rows, "Close Session").hint, None);

        let mut entries = crate::settings::default_shortcuts();
        entries.iter_mut().find(|e| e.id == "tab.new").unwrap().custom_keys = Some(vec!["Ctrl+Alt+7".to_owned()]);
        let rebound = menu(&Keymap::new(&entries));
        assert_eq!(row(&rebound, "New Tab").hint.as_deref(), Some("Ctrl+Alt+7"));
    }

    #[::core::prelude::v1::test]
    fn customize_view_holds_the_settings_rex_gui_has() {
        let rows = customize_view();
        assert_eq!(labels(&rows), ["Change Theme…", "Color Scheme", "Toolbar Layout", "Pane Style", "Pane Headers"]);
        assert_eq!(row(&rows, "Change Theme…").action, Some(Command::ChooseTheme));
        for (label, name) in [
            ("Color Scheme", COLOR_SCHEME),
            ("Toolbar Layout", TOOLBAR_LAYOUT),
            ("Pane Style", PANE_STYLE),
            ("Pane Headers", PANE_HEADERS),
        ] {
            assert_eq!(row(&rows, label).action, Some(Command::OpenSettingStep(name)), "{label}");
            assert!(row(&rows, label).chevron, "{label} opens the palette step");
        }
        // The Mac app's Interface Style is a platform feature, not a setting
        // this client has, so it gets no row rather than a greyed one.
        assert!(!labels(&rows).iter().any(|l| l == "Interface Style"));
    }
}
