//! The **Settings > Shortcuts** rows, their default keys, and reading saved keys.

use serde_json::Value;

use super::TerminalFontWeight;

pub(super) const FONT_WEIGHT_SETTING: &str = "client.setting.terminal.typography.weight";

/// The old numeric-weight shortcut key a saved numeric one replaces, such as
/// `…weight=700` for `…weight=bold`.
pub(super) fn legacy_weight_shortcut(id: &str) -> Option<String> {
    let number = id.strip_prefix(FONT_WEIGHT_SETTING)?.strip_prefix('=')?.parse::<u16>().ok()?;
    let weight = TerminalFontWeight::ALL.iter().copied().find(|weight| weight.number() == number)?;
    Some(format!("{FONT_WEIGHT_SETTING}={}", weight.key()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutEntry {
    /// The key in the settings file, unique among rows: the action's
    /// shortcut ID, or that ID and the value its argument takes, as
    /// `client.tab.goto=1`.
    pub id: String,
    pub group: &'static str,
    /// Every key that runs the action while the user hasn't changed them.
    pub default_keys: &'static [&'static str],
    /// The keys the user chose. `None` until they record one, then every key
    /// the action has, so an action can carry several. `Some` of nothing
    /// leaves it with none: the user cleared all of them.
    pub custom_keys: Option<Vec<String>>,
}

impl ShortcutEntry {
    /// The row's name: the palette row the ID binds. One name for one action,
    /// so a user who finds an action in the palette finds it here under the
    /// same words, and no list of names can drift from the registry.
    pub fn label(&self) -> &str {
        crate::commands::by_shortcut(&self.id).map_or(self.id.as_str(), |e| crate::commands::without_ellipsis(&e.title))
    }

    /// Every key that runs the action now, in the order they were recorded.
    pub fn effective_keys(&self) -> Vec<&str> {
        match &self.custom_keys {
            Some(keys) => keys.iter().map(String::as_str).collect(),
            None => self.default_keys.to_vec(),
        }
    }

    /// The first key, which the page's button and the palette's hint show.
    pub fn first_key(&self) -> Option<&str> {
        self.effective_keys().into_iter().next()
    }

    /// The keys the action's defaults give it, as the settings file spells
    /// them.
    pub fn defaults(&self) -> Vec<String> {
        self.default_keys.iter().map(|k| (*k).to_owned()).collect()
    }
}

/// The keys a saved shortcut entry holds: one key as a string, the form
/// older builds wrote, or a list for an action with several.
pub(super) fn read_shortcut_keys(value: &Value) -> Option<Vec<String>> {
    let keys = |keys: &[Value]| -> Vec<String> {
        keys.iter().filter_map(Value::as_str).filter(|k| !k.is_empty()).map(str::to_owned).collect()
    };
    match value {
        // An older build cleared a key by saving an empty string.
        Value::String(key) => Some(keys(&[Value::String(key.clone())])),
        Value::Array(keys_in) => Some(keys(keys_in)),
        _ => None,
    }
}

/// Settings > Shortcuts' groups and rows, in the Mac app's order: a group's
/// heading, then each row's shortcut ID and its default keys, if it has any.
/// The names come from the registry without palette punctuation.
/// An action that needs an argument has no default and the page shows the
/// Mac's note in place of a key. Rows only this client has sit where the
/// Mac's nearest row is.
type Spec = (&'static str, &'static [(&'static str, &'static [&'static str])]);

const SPECS: &[Spec] = &[
    ("Window", &[("app.window_new", &[]), ("app.window_close", &[]), ("app.fullscreen", &["F11"]), ("app.close", &[])]),
    (
        "App",
        &[
            ("app.leader", &["Ctrl+Shift+Space"]),
            ("app.palette", &["Ctrl+Shift+P"]),
            (crate::commands::QUICK_TERMINAL_ACTION, &[]),
            ("app.settings", &["Ctrl+Shift+,"]),
            ("client.diagnostics", &["Ctrl+Shift+Alt+D"]),
            ("client.onboarding", &[]),
            ("client.version.copy", &[]),
            ("client.debug.copy", &[]),
            ("client.pair_device", &[]),
            ("client.notice.dismiss", &["Ctrl+Alt+Shift+."]),
            ("client.shortcuts.edit", &[]),
            ("client.agents.setup", &[]),
            ("client.server.restart", &[]),
            ("client.about", &[]),
            (crate::commands::INSTALL_AND_RELAUNCH, &[]),
            (crate::commands::RELAUNCH_WHEN_IDLE, &[]),
            ("client.help", &[]),
            ("app.quit", &["Ctrl+Shift+Q"]),
        ],
    ),
    (
        "Session",
        &[
            ("session.new", &["Ctrl+Shift+N"]),
            ("session.new_on_host", &["Ctrl+Alt+Shift+N"]),
            ("app.sessions", &["Ctrl+Shift+K"]),
            ("session.select", &[]),
            ("session.next", &[]),
            ("session.previous", &[]),
            ("session.rename", &[]),
            ("session.close", &[]),
            ("session.undo_close", &["Ctrl+Alt+Shift+T", "Super+Shift+T"]),
            ("session.refresh", &["Ctrl+Shift+R"]),
            ("session.collapse", &[]),
            ("session.expand", &[]),
            ("session.collapse_others", &[]),
            ("session.move.up", &[]),
            ("session.move.down", &[]),
        ],
    ),
    (
        "Host",
        &[
            ("client.host.switch", &[]),
            ("client.host.add", &[]),
            ("client.host.remove", &[]),
            ("client.host.disconnect", &[]),
            ("client.host.connect", &[]),
            ("client.host.forward_port", &[]),
            ("client.host.close_port_forward", &[]),
        ],
    ),
    (
        "Tab",
        &[
            ("tab.new", &["Ctrl+Shift+T"]),
            ("tab.close", &[]),
            ("client.tab.close_others", &[]),
            ("tab.rename", &[]),
            ("tab.next", &["Ctrl+PgDn", "Ctrl+Shift+]"]),
            ("tab.prev", &["Ctrl+PgUp", "Ctrl+Shift+["]),
            ("client.tab.goto", &[]),
            // Go to Tab shows a place, so its values are its argument's.
            ("client.tab.goto=1", &["Ctrl+Shift+1"]),
            ("client.tab.goto=2", &["Ctrl+Shift+2"]),
            ("client.tab.goto=3", &["Ctrl+Shift+3"]),
            ("client.tab.goto=4", &["Ctrl+Shift+4"]),
            ("client.tab.goto=5", &["Ctrl+Shift+5"]),
            ("client.tab.goto=6", &["Ctrl+Shift+6"]),
            ("client.tab.goto=7", &["Ctrl+Shift+7"]),
            ("client.tab.goto=8", &["Ctrl+Shift+8"]),
            ("client.tab.goto=9", &["Ctrl+Shift+9"]),
            ("client.tab.move", &[]),
            ("client.tab.move.backward", &[]),
            ("client.tab.move.forward", &[]),
            ("client.tab.move_to_new_window", &[]),
            ("client.tab.move_to_previous_session", &[]),
            ("client.tab.move_to_next_session", &[]),
            ("client.tab.move_to_session", &[]),
            ("client.tab.float", &[]),
            ("client.tab.mute", &[]),
            ("tab.unread", &["Ctrl+Alt+Shift+U"]),
            ("client.tab.move_into_current", &[]),
            (crate::commands::SHOW_TAB_WINDOW_ACTION, &[]),
            (crate::commands::RESTORE_TAB_WINDOW_ACTION, &[]),
        ],
    ),
    (
        "Pane",
        &[
            ("pane.split", &[]),
            ("pane.split_left", &[]),
            ("pane.split_right", &["Ctrl+Shift+D"]),
            ("pane.split_up", &[]),
            ("pane.split_down", &["Ctrl+Shift+E"]),
            ("pane.split_auto", &[]),
            ("pane.focus", &[]),
            ("pane.focus_left", &["Ctrl+Shift+Left"]),
            ("pane.focus_right", &["Ctrl+Shift+Right"]),
            ("pane.focus_up", &["Ctrl+Shift+Up"]),
            ("pane.focus_down", &["Ctrl+Shift+Down"]),
            ("pane.focus_next", &["Ctrl+Alt+]"]),
            ("pane.focus_previous", &["Ctrl+Alt+["]),
            ("app.navigate_back", &["Ctrl+Shift+'"]),
            ("app.navigate_forward", &[]),
            ("pane.move", &[]),
            ("pane.move.left", &[]),
            ("pane.move.right", &[]),
            ("pane.move.up", &[]),
            ("pane.move.down", &[]),
            ("pane.resize", &[]),
            ("pane.float", &["Ctrl+Alt+Enter"]),
            ("pane.new_floating", &[]),
            ("pane.minimize_floating", &["Ctrl+Shift+M"]),
            ("pane.minimize_all_floating", &[]),
            (crate::commands::SHOW_PANE_WINDOW_ACTION, &[]),
            ("pane.zoom", &["Ctrl+Shift+Enter"]),
            ("pane.close", &["Ctrl+Shift+W"]),
            ("pane.close_others", &[]),
            ("pane.balance", &[]),
            ("pane.move_to_new_tab", &[]),
            ("pane.move_to_tab", &[]),
            ("session.go_to_directory", &["Ctrl+Shift+G"]),
            ("app.anything", &["Ctrl+Shift+O"]),
            ("pane.view_activity", &[]),
            ("pane.insert_path", &["Ctrl+Shift+I"]),
            ("pane.insert_file", &[]),
            ("pane.upload", &[]),
            ("pane.download", &[]),
            ("pane.copy_id", &[]),
            ("pane.show_program_resume", &[]),
            ("pane.rename", &[]),
            ("view.paste", &["Ctrl+Shift+V"]),
            ("view.copy", &["Ctrl+Shift+C"]),
            ("view.select_all", &["Ctrl+Shift+A"]),
            ("view.copy_mode", &[]),
            ("pane.prompt_prev", &["Ctrl+Shift+PgUp"]),
            ("pane.prompt_next", &["Ctrl+Shift+PgDn"]),
            ("client.scroll.page_up", &[]),
            ("client.scroll.page_down", &[]),
            ("client.scroll.top", &[]),
            ("client.scroll.bottom", &[]),
            ("pane.clear_terminal", &[]),
            ("pane.reset_terminal", &[]),
        ],
    ),
    ("Keys", &[("client.mode.enter", &[]), ("client.mode.exit", &[]), ("client.mode.exit_all", &[])]),
    ("Find", &[("find.open", &["Ctrl+Shift+F"]), ("find.next", &[]), ("find.previous", &[])]),
    (
        "View",
        &[
            ("view.zoom_in", &["Ctrl+=", "Ctrl+Shift+="]),
            ("view.zoom_out", &["Ctrl+-"]),
            ("view.zoom_reset", &["Ctrl+0"]),
            ("app.sidebar", &["Ctrl+Shift+B"]),
            ("app.activity", &["Ctrl+Shift+."]),
            ("client.sidebar.activity.by_session", &[]),
            ("client.sidebar.activity.by_priority", &[]),
            ("client.sidebar.filter.focus", &[]),
            ("client.toolbar.tabs.focus", &[]),
            ("view.toolbar_layout", &["Ctrl+Shift+S"]),
            ("client.toolbar.reveal", &[]),
            ("client.pane_header.reveal", &[]),
            ("app.themes", &[]),
            ("client.theme.migrate_ghostty", &[]),
            ("client.theme.import", &[]),
            ("client.appearance.switch_mode", &[]),
            ("view.more_opaque", &[]),
            ("view.more_translucent", &[]),
            ("client.config.copy_path", &[]),
            ("client.config.reload", &[]),
        ],
    ),
];

pub fn default_shortcuts() -> Vec<ShortcutEntry> {
    let rows = SPECS.iter().flat_map(|(group, rows)| {
        rows.iter().map(move |&(id, default_keys)| ShortcutEntry {
            id: id.to_owned(),
            group,
            default_keys,
            custom_keys: None,
        })
    });
    rows.chain(setting_shortcuts()).collect()
}

/// One row per setting action that can run without a value, under the
/// Mac's Settings group: a switch flips, and other actions open an editor.
///
/// A choice among values this build knows also lists one row per value
/// beneath it, so a key can set one value without opening anything.
fn setting_shortcuts() -> Vec<ShortcutEntry> {
    let mut out = Vec::new();
    for decl in crate::setting_actions::DECLS {
        if !decl.requires_text_argument() {
            out.push(ShortcutEntry {
                id: decl.name.to_owned(),
                group: "Settings",
                default_keys: &[],
                custom_keys: None,
            });
        }
        for value in decl.bindable_values() {
            out.push(ShortcutEntry {
                id: format!("{}={value}", decl.name),
                group: "Settings",
                default_keys: &[],
                custom_keys: None,
            });
        }
    }
    out
}
