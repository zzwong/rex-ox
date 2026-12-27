//! Every setting as an action, under the Rex Mac app's name where it has one,
//! so the palette lists it and a key binding, a client script or another client
//! can change it. A setting is one line of `DECLS`, and one in the order of
//! `commands::registry`; its registry entry, palette rows, argument schema
//! and second palette step all come from that line, and the change goes
//! through the same save and live update as the Settings window's.
//!
//! A number and the sidebar text size also take `increase`, `decrease` and
//! `reset`, stepping as their Settings control does. The status activities
//! take the Mac's per-status arguments, so one call sets each part. Without
//! a value, an action flips a switch, cycles a fixed choice, or asks for input.

use crate::{
    commands::{Entry, Run, Scope},
    settings::{
        ActivityKind, BLINK_INTERVAL, BLINK_STEP, BlinkSpeed, CHARACTER_SPACING_PCT, CHARACTER_SPACING_PX,
        CharacterSpacingUnit, DEFAULT_PANE_FADE_AMOUNT, EnumSetting, FONT_SIZE_STEP, FONT_SIZES, FONT_WEIGHTS, Fade,
        HIGHLIGHT_OPACITY, HIGHLIGHT_OPACITY_STEP, HighlightColor, INACTIVE_OPACITY_MAX, INACTIVE_OPACITY_STEP,
        LINE_HEIGHT_PCT, LINE_HEIGHT_STEP, OPACITY, PADDING, PADDING_STEP, PANE_FADE_AMOUNT, SOUND_VOLUME_STEP,
        Settings, TAB_ICON_LIMIT, parse_new_session_default_folder,
    },
    shell_command::parse_startup_command,
};

mod apply;
mod picker;
mod schema;
#[cfg(test)]
mod tests;

use apply::{set_terminal_font_style, set_theme};
use picker::current_font_style;

pub(crate) use apply::builtin_font_style;
pub use apply::{AgentStep, agent_step};
pub use picker::{DEVELOPER_ONLY_FIELDS, row_asks, row_shown};
pub use schema::parse_font_fallbacks;

pub const CONFIRM_CLOSE: &str = "client.setting.interface.undo_close.confirm";
pub const LAST_TAB_CLOSING_ACTION: &str = "client.setting.interface.tab_closing.last_tab";
pub const STARTUP_COMMAND_ACTION: &str = "client.setting.terminal.shell.command";
pub(crate) const NEW_SESSION_DEFAULT_FOLDER_ACTION: &str = "client.setting.terminal.new_sessions.default_folder";
/// Font style, which also takes a face the terminal font installs.
pub const FONT_STYLE_ACTION: &str = "client.setting.terminal.typography.style";
pub(crate) const BOLD_WEIGHT_ACTION: &str = "client.setting.terminal.advanced_fonts.bold_weight";
/// Links That Open Apps, which only the window's own controls may change.
pub const CUSTOM_SCHEMES_ACTION: &str = "client.setting.terminal.links.custom_schemes";
pub const FALLBACK_FONTS: &str = "client.setting.terminal.advanced_fonts.fallback_fonts";
pub const SSH_AGENT: &str = "client.setting.remote_hosts.ssh.agent";
pub const SSH_AGENT_SOCKET: &str = "client.setting.remote_hosts.ssh.custom_path";

const PANE_FADE: &str = "client.setting.interface.active_panes.fade";
const FADE_AMOUNT: &str = "client.setting.interface.active_panes.fade_amount";

const CHARACTER_SPACING: &str = "client.setting.terminal.advanced_fonts.character_spacing";
const CHARACTER_SPACING_PX_ACTION: &str = "client.setting.terminal.advanced_fonts.character_spacing_px";

/// The SSH Agent action's keys, in the Mac palette's order.
const SSH_AGENT_KEYS: &[&str] =
    &["system", "secretive", "1password", "bitwarden", "yubikey_agent", "gpg_agent", "custom"];

const VISIBILITY_VALUES: &[(&str, &str)] = &[("always_show", "always"), ("on_hover", "hover"), ("hidden", "hidden")];

pub struct Decl {
    pub name: &'static str,
    /// The title that `client.keymap` declares.
    pub title: &'static str,
    pub keywords: Option<&'static str>,
    pub category: Option<&'static str>,
    /// The palette row's title where it isn't the Mac's.
    row: Option<&'static str>,
    /// The `Settings` field it changes, naming the whole rule for a nested action.
    pub field: &'static str,
    pub kind: Kind,
    /// How its palette rows read where `Decl::rows` can't work it out
    /// from the title.
    shown: Option<Shown>,
    /// Whether the palette lists a row for it. False where another step
    /// covers the action, as Cursor Blink Interval's presets do for
    /// Cursor Blink Speed; the action itself still exists.
    listed: bool,
}

/// How a setting's palette rows read. Each says what Enter does.
#[derive(Clone, Copy)]
enum Shown {
    /// A switch: the row while it is off, which Enter turns on, and the
    /// row while it is on.
    Switch(&'static str, &'static str),
    /// "Change" and this, with the value and a chevron.
    Change(&'static str),
    /// One row per value, by key, each setting it in one step.
    Options(&'static [(&'static str, &'static str)]),
    /// A switch or choice whose palette row opens a step. A toggle binding
    /// without a value still flips it.
    Ask(&'static str),
}

pub enum Kind {
    Toggle {
        get: fn(&Settings) -> bool,
        set: fn(&mut Settings, bool),
    },
    Choice(Choice),
    Number(Number),
    /// One of the four status activities: its switches, sound and badge.
    Status {
        kind: ActivityKind,
    },
    /// Free text. Empty puts the setting back to what `empty` names.
    Text {
        get: fn(&Settings) -> String,
        set: fn(&mut Settings, &str),
        empty: &'static str,
    },
    /// Validated text whose contents are not repeated in rows or feedback.
    ValidatedText {
        is_set: fn(&Settings) -> bool,
        set: fn(&mut Settings, &str) -> Result<(), String>,
        empty: &'static str,
        filled: &'static str,
        set_title: &'static str,
        /// The action requires `value`; the palette can still open the editor without it.
        required: bool,
    },
    /// An ordered list of names, replaced as a whole.
    TextList(TextList),
}

pub struct Choice {
    /// Every value, by key and label.
    values: fn() -> Vec<(String, String)>,
    /// The values split under "Monospaced Fonts" and "Other Fonts" in the palette.
    grouped: bool,
    /// The values are the same on every machine, so a row can name one
    /// without reading the disk.
    fixed: bool,
    /// The value may also name an installed face of the terminal font, which
    /// only a run can look up.
    faces: bool,
    /// The argument's keys where the rows depend on what is installed, so the
    /// schema can still name them all.
    key_list: Option<&'static [&'static str]>,
    /// Mac argument spellings paired with local keys, in the Mac's order.
    /// Empty when the local keys already match the Mac's or are Linux-only.
    mac_values: &'static [(&'static str, &'static str)],
    get: fn(&Settings) -> String,
    /// False for a key it doesn't take.
    set: fn(&mut Settings, &str) -> bool,
    /// Moves by a signed number of stops in the Settings control.
    step: Option<fn(&mut Settings, i64)>,
    /// Maps a number of points to the nearest key, for a choice whose Setting
    /// control also takes a number.
    nearest: Option<fn(f64) -> String>,
}

pub struct TextList {
    get: fn(&Settings) -> Vec<String>,
    set: fn(&mut Settings, Vec<String>),
}

pub struct Number {
    min: f64,
    max: f64,
    whole: bool,
    /// How far the Settings control moves one step; zero for a number whose
    /// action has no steps.
    step: f64,
    unit: &'static str,
    get: fn(&Settings) -> f64,
    set: fn(&mut Settings, f64),
    /// Restores every field the setting owns, which for the blink interval
    /// includes the speed that decides whether the interval applies.
    reset: fn(&mut Settings),
    /// Common values, listed as rows above what is typed.
    presets: &'static [Preset],
}

/// A common value a number offers as a row above what is typed.
#[derive(Clone, Copy)]
pub struct Preset {
    /// The value the setting reads at this row.
    value: f64,
    /// The row's name, such as "Normal".
    label: &'static str,
    /// What the row says at its end, such as "500 ms", where the name
    /// isn't the value itself.
    tail: Option<&'static str>,
    /// The action the row runs, when it isn't this setting's own value: the
    /// blink Off preset turns blinking off rather than setting an interval.
    sets: Option<(&'static str, &'static str)>,
}

fn weight_presets() -> Vec<(String, String)> {
    FONT_WEIGHTS.step_by(100).map(|n| (n.to_string(), n.to_string())).collect()
}

macro_rules! toggle {
    ($name:literal, $title:literal, $field:ident) => {
        Decl {
            name: $name,
            title: $title,
            keywords: None,
            category: None,
            row: None,
            shown: None,
            field: stringify!($field),
            listed: true,
            kind: Kind::Toggle { get: |s| s.$field, set: |s, on| s.$field = on },
        }
    };
}

/// A setting held as a whole number, from `min` to `max`, that offers
/// common values and steps as its Settings control does.
macro_rules! preset_number {
    ($name:literal, $title:literal, $field:ident, $min:expr, $max:expr, $unit:literal, $step:expr, $presets:expr) => {
        Decl {
            name: $name,
            title: $title,
            keywords: None,
            category: None,
            row: None,
            shown: None,
            field: stringify!($field),
            listed: true,
            kind: Kind::Number(Number {
                min: $min as f64,
                max: $max as f64,
                whole: true,
                step: $step as f64,
                unit: $unit,
                get: |s| f64::from(s.$field),
                set: |s, v| s.$field = v as _,
                reset: |s| s.$field = Settings::default().$field,
                presets: $presets,
            }),
        }
    };
}

/// A setting whose type is an `EnumSetting`.
macro_rules! choice {
    ($name:expr, $title:expr, $field:ident) => {
        choice!($name, $title, $field, &[])
    };
    ($name:expr, $title:expr, $field:ident, $mac_values:expr) => {
        Decl {
            name: $name,
            title: $title,
            keywords: None,
            category: None,
            row: None,
            shown: None,
            field: stringify!($field),
            listed: true,
            kind: Kind::Choice(Choice {
                values: || values_of(|s: &Settings| s.$field),
                grouped: false,
                fixed: true,
                faces: false,
                key_list: None,
                mac_values: $mac_values,
                get: |s| s.$field.value_key().to_owned(),
                set: |s, key| set_key(&mut s.$field, key),
                step: None,
                nearest: None,
            }),
        }
    };
}

/// A choice the Settings control moves through in order, one value at a time.
macro_rules! stepped_choice {
    ($name:literal, $title:literal, $field:ident, $nearest:expr) => {
        Decl {
            name: $name,
            title: $title,
            keywords: None,
            category: None,
            row: None,
            shown: None,
            field: stringify!($field),
            listed: true,
            kind: Kind::Choice(Choice {
                values: || values_of(|s: &Settings| s.$field),
                grouped: false,
                fixed: true,
                faces: false,
                key_list: None,
                mac_values: &[],
                get: |s| s.$field.value_key().to_owned(),
                set: |s, key| set_key(&mut s.$field, key),
                step: Some(|s, by| s.$field = s.$field.stepped(by)),
                nearest: Some($nearest),
            }),
        }
    };
}

/// A whole number whose Settings control steps, with the action's own
/// `increase`, `decrease` and `reset`.
macro_rules! stepped_number {
    ($name:literal, $title:literal, $field:ident, $min:expr, $max:expr, $unit:literal, $step:expr) => {
        Decl {
            name: $name,
            title: $title,
            keywords: None,
            category: None,
            row: None,
            shown: None,
            field: stringify!($field),
            listed: true,
            kind: Kind::Number(Number {
                min: $min as f64,
                max: $max as f64,
                whole: true,
                step: $step as f64,
                unit: $unit,
                get: |s| f64::from(s.$field),
                set: |s, v| s.$field = v as _,
                reset: |s| s.$field = Settings::default().$field,
                presets: &[],
            }),
        }
    };
}

/// One of the Mac's four status activity actions, with its switches, sound
/// and badge.
macro_rules! status {
    ($name:literal, $title:literal, $field:ident, $kind:expr) => {
        Decl {
            name: $name,
            title: $title,
            keywords: None,
            category: None,
            row: None,
            shown: None,
            field: stringify!($field),
            listed: true,
            kind: Kind::Status { kind: $kind },
        }
    };
}

fn strongest_pane_fade(s: &Settings) -> u8 {
    let amount = 100 - s.inactive_content_opacity.min(s.inactive_surface_opacity);
    // Turning fade back on must show a visible change even when both parts are opaque.
    if amount == 0 { DEFAULT_PANE_FADE_AMOUNT } else { amount }
}

fn values_of<T: EnumSetting>(_: impl Fn(&Settings) -> T) -> Vec<(String, String)> {
    T::values().iter().map(|v| (v.value_key().to_owned(), v.value_label().to_owned())).collect()
}

fn set_key<T: EnumSetting>(slot: &mut T, key: &str) -> bool {
    let Some(v) = T::values().iter().find(|v| v.value_key() == key) else { return false };
    *slot = *v;
    true
}

/// An action the palette leaves out of its rows, because another step
/// covers it. Key bindings and other clients can still run it.
const fn unlisted(decl: Decl) -> Decl {
    Decl { listed: false, ..decl }
}

/// The Mac app's Cursor Blink Interval presets. Off stops blinking; the
/// others set the interval to a common speed.
const BLINK_PRESETS: &[Preset] = &[
    Preset {
        value: 0.0,
        label: "Off",
        tail: Some("0 ms"),
        sets: Some(("client.setting.terminal.cursor.blink", "off")),
    },
    Preset { value: 250.0, label: "Fast", tail: Some("250 ms"), sets: None },
    Preset { value: 500.0, label: "Normal", tail: Some("500 ms"), sets: None },
    Preset { value: 750.0, label: "Slow", tail: Some("750 ms"), sets: None },
];

/// The Mac app's Sound Volume presets. The values over 100% ask the player
/// for gain above unity, which both of `notify`'s players take.
const VOLUME_PRESETS: &[Preset] = &[
    Preset { value: 12.0, label: "12%", tail: None, sets: None },
    Preset { value: 18.0, label: "18%", tail: None, sets: None },
    Preset { value: 25.0, label: "25%", tail: None, sets: None },
    Preset { value: 35.0, label: "35%", tail: None, sets: None },
    Preset { value: 50.0, label: "50%", tail: None, sets: None },
    Preset { value: 71.0, label: "71%", tail: None, sets: None },
    Preset { value: 100.0, label: "100%", tail: None, sets: None },
    Preset { value: 141.0, label: "141%", tail: None, sets: None },
    Preset { value: 200.0, label: "200%", tail: None, sets: None },
];

const ICON_COUNT_PRESETS: &[Preset] = &[
    Preset { value: 0.0, label: "0", tail: None, sets: None },
    Preset { value: 1.0, label: "1", tail: None, sets: None },
    Preset { value: 2.0, label: "2", tail: None, sets: None },
    Preset { value: 3.0, label: "3", tail: None, sets: None },
    Preset { value: 4.0, label: "4", tail: None, sets: None },
    Preset { value: 5.0, label: "5", tail: None, sets: None },
];

/// A switch whose rows aren't "Enable" and "Disable", or "Show" and
/// "Hide", and its title: the row while it is off, then while it is on.
const fn switch(decl: Decl, off: &'static str, on: &'static str) -> Decl {
    Decl { shown: Some(Shown::Switch(off, on)), ..decl }
}

/// A row reading "Change" and `what` rather than the title.
const fn change(decl: Decl, what: &'static str) -> Decl {
    Decl { shown: Some(Shown::Change(what)), ..decl }
}

/// A choice small enough for a row per value, by key.
const fn options(decl: Decl, rows: &'static [(&'static str, &'static str)]) -> Decl {
    Decl { shown: Some(Shown::Options(rows)), ..decl }
}

const fn ask(decl: Decl, row: &'static str) -> Decl {
    Decl { shown: Some(Shown::Ask(row)), ..decl }
}

pub(crate) const MINIMIZED_FLOAT_CORNER_ACTION: &str = "client.setting.interface.panes.minimized_float_corner";
const MINIMIZED_FLOAT_CORNER_TITLE: &str = "Move Minimized Floating Windows";

/// Every setting that has an action. A name the Mac app uses is the Mac's;
/// the few settings only this client has are named in the same scheme, by
/// where they sit in Settings.
pub static DECLS: &[Decl] = &[
    choice!("client.setting.notifications.overview.position", "Notification Position", notification_position)
        .with_search_metadata(
            "Settings",
            "in-app notifications placement banner location anchor top bottom left center right setting preference",
        ),
    toggle!("client.setting.notifications.activity.tab_activity", "Show Activity in Tabs", show_activity_in_tabs)
        .with_search_metadata(
            "Settings",
            "program status tab indicators working dots progress pie needs attention badge agent setting preference",
        ),
    switch(
        toggle!(
            "client.setting.notifications.activity.idle_in_activity",
            "Include Idle Processes in Activity",
            include_idle_processes
        ),
        "Include Idle Processes in Activity",
        "Exclude Idle Processes from Activity",
    )
    .with_search_metadata("Settings", "idle processes agents ready activity filter popup keep show setting preference"),
    toggle!(
        "client.setting.notifications.activity.system_notifications",
        "Show System Notifications",
        show_system_notifications
    )
    .with_search_metadata(
        "Settings",
        "program agent background notifications notify when done blocked macos setting preference",
    ),
    switch(
        toggle!("client.setting.notifications.activity.dock_badge", "Badge Dock Icon", dock_badge),
        "Enable Dock Icon Badge",
        "Disable Dock Icon Badge",
    )
    .with_search_metadata("Settings", "dock badge count app icon unread red badge program activity setting preference"),
    switch(
        toggle!("client.setting.notifications.activity.sounds", "Play Activity Sounds", play_sounds),
        "Enable Activity Sounds",
        "Disable Activity Sounds",
    )
    .with_search_metadata(
        "Settings",
        "sound audio chime alert beep bell mute silence program finished blocked error setting preference",
    ),
    preset_number!(
        "client.setting.notifications.activity.sound_volume",
        "Activity Sound Volume",
        sound_volume,
        0,
        200,
        "%",
        SOUND_VOLUME_STEP,
        VOLUME_PRESETS
    )
    .with_search_metadata("Settings", "volume loudness louder quieter sound level alert gain boost setting preference"),
    toggle!(
        "client.setting.notifications.activity.each_process",
        "Show Each Process in Tabs",
        show_each_process_in_tabs
    ),
    switch(
        toggle!("client.setting.notifications.activity.animate_blocked", "Animate Blocked Tabs", animate_blocked_tabs),
        "Animate Blocked Tabs",
        "Stop Animating Blocked Tabs",
    ),
    ask(
        status!(
            "client.setting.notifications.activity.status_working",
            "Working Status Activity",
            working_rule,
            ActivityKind::Working
        ),
        "Change Working Status",
    )
    .with_search_metadata(
        "Settings",
        "working status busy progress running spinner program activity enable disable setting preference",
    ),
    ask(
        status!(
            "client.setting.notifications.activity.status_blocked",
            "Blocked Status Activity",
            blocked_rule,
            ActivityKind::Blocked
        ),
        "Change Blocked Status",
    )
    .with_search_metadata(
        "Settings",
        "blocked status waiting question permission approval program activity enable disable setting preference",
    ),
    ask(
        status!(
            "client.setting.notifications.activity.status_error",
            "Error Status Activity",
            error_rule,
            ActivityKind::Error
        ),
        "Change Error Status",
    )
    .with_search_metadata("Settings", "error status failed failure program activity enable disable setting preference"),
    ask(
        status!(
            "client.setting.notifications.activity.status_done",
            "Done Status Activity",
            done_rule,
            ActivityKind::Done
        ),
        "Change Done Status",
    )
    .with_search_metadata(
        "Settings",
        "done status finished complete success program activity enable disable setting preference",
    ),
    toggle!(
        "client.setting.notifications.macos.terminal_notifications",
        "Terminal Notifications",
        terminal_notifications
    )
    .with_search_metadata(
        "Settings",
        "osc 9 osc 777 desktop notification notify-send native programs escape sequence setting preference",
    ),
    options(
        choice!("client.setting.interface.appearance.scheme", "Color Scheme", color_scheme),
        &[("auto", "Auto Color Scheme"), ("light", "Light Color Scheme"), ("dark", "Dark Color Scheme")],
    )
    .with_search_metadata(
        "Settings",
        "appearance light dark auto automatic system night mode colour setting preference",
    ),
    switch(
        toggle!("client.setting.interface.appearance.tint", "Tint with Theme", tint_with_theme),
        "Tint with theme",
        "Tint with theme",
    )
    .with_search_metadata(
        "Settings",
        "tint theme colors colours palette themed blend use theme interface surfaces setting preference",
    ),
    choice!("client.setting.interface.appearance.icon_style", "Icon Style", icon_style),
    options(
        choice!(
            "client.setting.interface.toolbar.layout",
            "Toolbar Layout",
            toolbar_layout,
            &[("above", "above"), ("left", "left"), ("right", "right")]
        ),
        &[
            ("above", "Tabs Above"),
            ("left", "Tabs on the Left"),
            ("right", "Tabs on the Right"),
            ("below", "Tabs Below"),
        ],
    )
    .with_search_metadata(
        "Settings",
        "tab style placement horizontal vertical tabs sidebar position above left right side setting preference",
    ),
    choice!(
        "client.setting.interface.toolbar.auto_hide_toolbar",
        "Toolbar Behavior",
        toolbar_behavior,
        VISIBILITY_VALUES
    )
    .with_search_metadata(
        "Settings",
        "always show on hover hidden auto-hide autohide toolbar tab bar title row reveal minimal setting preference",
    ),
    switch(
        toggle!("client.setting.interface.tabs.numbers", "Tab Numbers", show_tab_numbers),
        "Show Tab Numbers",
        "Hide Tab Numbers",
    ).with_search_metadata("Settings", "tab position index shortcut go to tab toolbar sidebar"),
    toggle!("client.setting.interface.tab_behavior.fill", "Tabs Fill Available Space", tabs_fill_space)
        .with_search_metadata(
            "Settings",
            "tab width stretch expand full equal width horizontal tabs bar setting preference",
        ),
    choice!(CONFIRM_CLOSE, "Confirm Before Closing", close_policy).with_search_metadata(
        "Settings",
        "confirm before closing ask before closing close confirmation warn prompt are you sure running program close tab close pane close session never automatic always setting preference",
    ),
    choice!(LAST_TAB_CLOSING_ACTION, "Closing Last Tab", last_tab_closing).with_search_metadata(
        "Settings",
        "closing last tab when the last tab closes final tab empty session keep session open close destroy end session exit setting preference",
    ),
    change(choice!("client.setting.interface.tabs.color", "Use Color for Tab Icons", tab_icon_color), "Tab Icon Color")
        .with_search_metadata(
            "Settings",
            "colour monochrome grayscale tab icons always never active panes tabs setting preference",
        ),
    choice!(
        "client.setting.interface.tabs.shell_icon_theme",
        "Shell Icon Theme",
        shell_icon_theme,
        &[("default", "default"), ("theme", "theme"), ("theme_accent", "accent")]
    )
    .with_search_metadata(
        "Settings",
        "shell colors colours terminal icon palette default use theme accent glyph setting preference",
    ),
    preset_number!(
        "client.setting.interface.tabs.count",
        "Tab Icon Count",
        show_tab_icons,
        0,
        TAB_ICON_LIMIT,
        "",
        1,
        ICON_COUNT_PRESETS
    )
    .with_search_metadata(
        "Settings",
        "show tab icons count number how many pane icons stack none hide setting preference",
    ),
    options(
        choice!("client.setting.interface.panes.density", "Pane Style", pane_style),
        &[("comfortable", "Comfortable Pane Style"), ("compact", "Compact Pane Style")],
    )
    .with_search_metadata("Settings", "compact comfortable pane density padding gaps spacing setting preference"),
    options(
        choice!("client.setting.interface.panes.headers", "Pane Header Behavior", pane_headers, VISIBILITY_VALUES),
        &[
            ("always", "Always Show Pane Headers"),
            ("hover", "Show Pane Headers on Hover"),
            ("hidden", "Hide Pane Headers"),
        ],
    )
    .with_search_metadata(
        "Settings",
        "pane headers titles show hide always on hover hidden never floating setting preference",
    ),
    switch(
        toggle!("client.setting.interface.panes.shadows", "Pane Shadows", pane_shadows),
        "Show Pane Shadows",
        "Hide Pane Shadows",
    ),
    change(
        choice!("client.setting.interface.panes.progress", "Show Progress in Panes", pane_progress),
        "Progress in Panes",
    ),
    switch(
        toggle!(
            "client.setting.interface.active_panes.active_border",
            "Highlight Active Pane Edges",
            highlight_active_pane
        ),
        "Show Border on Active Pane",
        "Hide Border on Active Pane",
    )
    .with_search_metadata(
        "Settings",
        "border outline focus ring active focused pane highlight edge indicator setting preference",
    ),
    Decl {
        name: "client.setting.interface.active_panes.active_border_color",
        title: "Active Pane Highlight Color",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "highlight_color",
        kind: Kind::Choice(Choice {
            values: || HighlightColor::ALL.iter().map(|c| (c.key(), c.label().to_owned())).collect(),
            grouped: false,
            fixed: true,
            faces: false,
            key_list: None,
            mac_values: &[
                ("accent", "accent"),
                ("red", "red"),
                ("blue", "light_blue"),
                ("green", "green"),
                ("yellow", "amber"),
                ("cyan", "cyan"),
                ("magenta", "purple"),
                ("text", "terminal_text"),
            ],
            get: |s| s.highlight_color.key(),
            set: |s, key| {
                HighlightColor::parse(key).is_some_and(|c| {
                    s.highlight_color = c;
                    true
                })
            },
            step: None,
            nearest: None,
        }),
    }
    .with_search_metadata(
        "Settings",
        concat!(
            "accent theme terminal text foreground border color focus ring swatch palette ",
            "red blue green yellow cyan magenta setting preference",
        ),
    ),
    stepped_number!(
        "client.setting.interface.active_panes.active_border_opacity",
        "Active Pane Highlight Opacity",
        highlight_opacity,
        *HIGHLIGHT_OPACITY.start(),
        *HIGHLIGHT_OPACITY.end(),
        "%",
        HIGHLIGHT_OPACITY_STEP
    )
    .with_search_metadata(
        "Settings",
        "opacity transparency alpha faint subtle strength border focus ring highlight setting preference",
    ),
    change(
        choice!(
            "client.setting.interface.active_panes.active_border_animation",
            "Animate Active Pane Highlight",
            highlight_animation,
            &[("fade", "fade"), ("move", "fade"), ("off", "off")]
        ),
        "Active Pane Highlight Animation",
    )
    .with_search_metadata(
        "Settings",
        "fade move crossfade glide slide animation transition border focus instant off setting preference",
    ),
    switch(
        toggle!("client.setting.interface.active_panes.glow", "Glow Around Active Pane", active_pane_glow),
        "Show Glow Around Active Pane",
        "Hide Glow Around Active Pane",
    ),
    change(
        Decl {
            name: PANE_FADE,
            title: "Fade Inactive Panes",
            keywords: None,
            category: None,
            row: None,
            shown: None,
            field: "inactive_content_opacity",
            listed: true,
            kind: Kind::Choice(Choice {
                values: || values_of(|_| Fade::default()),
                grouped: false,
                fixed: true,
                faces: false,
                key_list: None,
                mac_values: &[("off", "off"), ("surface", "surface"), ("content", "content"), ("both", "surface_content")],
                get: |s| Fade::from_opacities(s.inactive_content_opacity, s.inactive_surface_opacity).key().to_owned(),
                set: |s, key| {
                    let mut mode = Fade::default();
                    if !set_key(&mut mode, key) {
                        return false;
                    }
                    (s.inactive_content_opacity, s.inactive_surface_opacity) = mode.opacities(strongest_pane_fade(s));
                    true
                },
                step: None,
                nearest: None,
            }),
        },
        "Inactive Pane Fade",
    )
    .with_search_metadata(
        "Settings",
        "dim opacity unfocused inactive surface content both neither off setting preference",
    ),
    change(
        Decl {
            name: FADE_AMOUNT,
            title: "Inactive Pane Fade Amount",
            keywords: None,
            category: None,
            row: None,
            shown: None,
            field: "inactive_content_opacity",
            listed: true,
            kind: Kind::Number(Number {
                min: *PANE_FADE_AMOUNT.start() as f64,
                max: *PANE_FADE_AMOUNT.end() as f64,
                whole: true,
                step: 0.0,
                unit: "%",
                get: |s| f64::from(strongest_pane_fade(s)),
                set: |s, amount| {
                    let mode = Fade::from_opacities(s.inactive_content_opacity, s.inactive_surface_opacity);
                    (s.inactive_content_opacity, s.inactive_surface_opacity) = mode.opacities(amount as u8);
                },
                reset: |_| {},
                presets: &[],
            }),
        },
        "Inactive Pane Fade Amount",
    ),
    stepped_number!(
        "client.setting.interface.inactive_panes.content_opacity",
        "Content Opacity",
        inactive_content_opacity,
        0,
        INACTIVE_OPACITY_MAX,
        "%",
        INACTIVE_OPACITY_STEP
    ),
    stepped_number!(
        "client.setting.interface.inactive_panes.surface_opacity",
        "Surface Opacity",
        inactive_surface_opacity,
        0,
        INACTIVE_OPACITY_MAX,
        "%",
        INACTIVE_OPACITY_STEP
    ),
    toggle!(
        "client.setting.interface.active_panes.inactive_window",
        "Fade Panes for Inactive Windows",
        fade_inactive_windows
    )
    .with_search_metadata(
        "Settings",
        "window inactive focus background window switch apps deactivation dim content setting preference",
    ),
    ask(
        choice!(MINIMIZED_FLOAT_CORNER_ACTION, MINIMIZED_FLOAT_CORNER_TITLE, minimized_float_corner),
        MINIMIZED_FLOAT_CORNER_TITLE,
    ),
    toggle!("client.setting.interface.splits_focus.autobalance", "Autobalance Splits", autobalance_splits)
        .with_search_metadata(
            "Settings",
            "balance panes equalize even equal size new close split resize divider setting preference",
        ),
    toggle!("client.setting.interface.splits_focus.focus_follows_mouse", "Focus Follows Mouse", focus_follows_mouse)
        .with_search_metadata(
            "Settings",
            "hover pointer cursor sloppy focus mouse active pane without clicking setting preference",
        ),
    stepped_choice!(
        "client.setting.interface.window.sidebar_text_size",
        "Sidebar Text Size",
        sidebar_text_size,
        |points| crate::settings::SidebarTextSize::nearest(points).key().to_owned()
    )
    .with_search_metadata(
        "Settings",
        "sidebar text size tab session title larger bigger row height follow system setting preference",
    ),
    toggle!(
        "client.setting.interface.window.window_width",
        "Preserve Width When Resizing Sidebar",
        preserve_window_width
    )
    .with_search_metadata(
        "Settings",
        "keep preserve window width fixed size show hide toggle collapse sidebar resize panes setting preference",
    ),
    choice!("client.setting.interface.window.sidebar_swipe", "Sidebar Swipe Gesture", sidebar_swipe)
        .with_search_metadata("Settings", "two fingers trackpad sidebar swipe alt-swipe option-swipe"),
    toggle!(
        "client.setting.interface.window.back_forward_buttons",
        "Show Back and Forward Buttons",
        show_back_forward_buttons
    ),
    change(
        stepped_number!(
            "client.setting.interface.pane_padding.horizontal",
            "Padding X",
            padding_x,
            *PADDING.start(),
            *PADDING.end(),
            " px",
            PADDING_STEP
        ),
        "Horizontal Padding",
    )
    .with_search_metadata(
        "Settings",
        "horizontal padding x left right side inset margin gutter terminal pane setting preference",
    ),
    change(
        stepped_number!(
            "client.setting.interface.pane_padding.vertical",
            "Padding Y",
            padding_y,
            *PADDING.start(),
            *PADDING.end(),
            " px",
            PADDING_STEP
        ),
        "Vertical Padding",
    )
    .with_search_metadata("Settings", "vertical padding y top bottom inset margin terminal pane setting preference"),
    change(
        choice!("client.setting.interface.pane_padding.color", "Fill Padding with Program Colors", pane_padding_color),
        "Padding Fill",
    )
    .with_search_metadata(
        "Settings",
        concat!(
            "padding color colour extend background edge cells window-padding-color ",
            "full screen tui editor setting preference",
        ),
    ),
    switch(
        toggle!(
            "client.setting.interface.pane_padding.program_background",
            "Include Pane Header in Program Colors",
            pane_padding_program_background
        ),
        "Include Pane Header in Program Colors",
        "Exclude Pane Header from Program Colors",
    )
    .with_search_metadata(
        "Settings",
        "match program backgrounds tint pane header color editor neovim vim blend setting preference",
    ),
    Decl {
        name: "client.setting.interface.window.opacity",
        title: "Window Opacity",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "opacity",
        kind: Kind::Number(Number {
            min: (*OPACITY.start() as f64 * 100.0).round(),
            max: (*OPACITY.end() as f64 * 100.0).round(),
            whole: true,
            step: 0.0,
            unit: "%",
            get: |s| (f64::from(s.opacity) * 100.0).round(),
            set: |s, v| s.opacity = (v / 100.0) as f32,
            reset: |s| s.opacity = Settings::default().opacity,
            presets: &[],
        }),
    },
    switch(
        toggle!("client.setting.interface.gestures.use_gestures", "Use Trackpad Gestures", trackpad_gestures),
        "Enable Trackpad Gestures",
        "Disable Trackpad Gestures",
    )
    .with_search_metadata("Settings", "trackpad touchpad pinch spread zoom restore pane setting preference"),
    unlisted(Decl {
        row: Some("Toggle Trackpad Gestures"),
        ..toggle!(
            "client.setting.interface.keyboard_trackpad.use_gestures",
            "Use Trackpad Gestures",
            trackpad_gestures
        )
    }),
    choice!("client.setting.interface.animation.style", "Animation Style", animation_style).with_search_metadata(
        "Settings",
        concat!(
            "snappy natural off spring bounce motion disable animations instant speed ",
            "pane split sidebar setting preference",
        ),
    ),
    toggle!(
        "client.setting.interface.launch.reopen_last_session",
        "Reopen Last Session on Launch",
        reopen_last_session
    ),
    switch(
        toggle!("client.setting.interface.launch.show_window", "Show Window on Launch", show_window_on_launch),
        "Enable Show Window on Launch",
        "Disable Show Window on Launch",
    )
        .with_search_metadata(
            "Settings",
            "show a window when Rex opens open workspace on startup launch in background hide setting preference",
        ),
    Decl {
        name: "client.setting.themes.light.palette",
        title: "Light Theme",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "theme_light",
        kind: Kind::Choice(Choice {
            values: || theme_values(false),
            grouped: false,
            fixed: false,
            faces: false,
            key_list: None,
            mac_values: &[],
            get: |s| s.themes().name(false).to_owned(),
            set: |s, name| set_theme(s, name, false),
            step: None,
            nearest: None,
        }),
    }
    .with_search_metadata("Settings", "light mode theme day bright colors colour scheme palette setting preference"),
    Decl {
        name: "client.setting.themes.dark.palette",
        title: "Dark Theme",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "theme_dark",
        kind: Kind::Choice(Choice {
            values: || theme_values(true),
            grouped: false,
            fixed: false,
            faces: false,
            key_list: None,
            mac_values: &[],
            get: |s| s.themes().name(true).to_owned(),
            set: |s, name| set_theme(s, name, true),
            step: None,
            nearest: None,
        }),
    }
    .with_search_metadata("Settings", "dark mode theme night dim colors colour scheme palette setting preference"),
    switch(
        toggle!(
            "client.setting.themes.light.extended_palette",
            "Use Extended Light Theme Palette",
            extended_palette_light
        ),
        "Enable Extended Light Theme Palette",
        "Disable Extended Light Theme Palette",
    )
    .with_search_metadata(
        "Settings",
        "extended palette colors colours 16 255 xterm standard color cube grayscale light mode setting preference",
    ),
    switch(
        toggle!(
            "client.setting.themes.dark.extended_palette",
            "Use Extended Dark Theme Palette",
            extended_palette_dark
        ),
        "Enable Extended Dark Theme Palette",
        "Disable Extended Dark Theme Palette",
    )
    .with_search_metadata(
        "Settings",
        "extended palette colors colours 16 255 xterm standard color cube grayscale dark mode setting preference",
    ),
    Decl {
        name: "client.setting.terminal.typography.font",
        title: "Terminal Font",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "font_family",
        kind: Kind::Choice(Choice {
            values: || {
                let mono = crate::settings_window::model::installed_mono_fonts();
                let all = crate::settings_window::model::installed_all_fonts();
                crate::settings_window::model::font_choice_values(&mono, &all)
            },
            grouped: true,
            fixed: false,
            faces: false,
            key_list: None,
            mac_values: &[],
            get: |s| s.font_family.clone().unwrap_or_else(|| crate::stage::FONT_FAMILY.to_owned()),
            // Any family: Settings takes one typed in, installed or not.
            set: |s, family| {
                let family = family.trim();
                s.font_family = (family != crate::stage::FONT_FAMILY).then(|| family.to_owned());
                // A face belongs to the family it was chosen from.
                s.font_face = None;
                !family.is_empty()
            },
            step: None,
            nearest: None,
        }),
    }
    .with_search_metadata("Settings", "font family typeface monospace menlo typography setting preference"),
    Decl {
        name: "client.setting.terminal.typography.size",
        title: "Terminal Font Size",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "font_size",
        kind: Kind::Number(Number {
            min: *FONT_SIZES.start() as f64,
            max: *FONT_SIZES.end() as f64,
            whole: false,
            step: FONT_SIZE_STEP as f64,
            unit: " pt",
            get: |s| f64::from(s.font_size.unwrap_or(crate::stage::FONT_SIZE)),
            set: |s, v| s.font_size = Some(v as f32).filter(|&v| v != crate::stage::FONT_SIZE),
            reset: |s| s.font_size = Settings::default().font_size,
            presets: &[],
        }),
    }
    .with_search_metadata(
        "Settings",
        "font size text size larger smaller points pt typography default setting preference",
    ),
    Decl {
        name: FONT_STYLE_ACTION,
        title: "Terminal Font Style",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "font_style",
        kind: Kind::Choice(Choice {
            values: || values_of(|s: &Settings| s.font_style),
            grouped: false,
            fixed: true,
            faces: true,
            key_list: None,
            mac_values: &[],
            get: current_font_style,
            set: set_terminal_font_style,
            step: None,
            nearest: None,
        }),
    }
    .with_search_metadata(
        "Settings",
        "font style face variant italic regular light medium semibold book setting preference",
    ),
    Decl {
        name: BOLD_WEIGHT_ACTION,
        title: "Bold Weight",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "bold_weight",
        kind: Kind::Choice(Choice {
            values: || std::iter::once(("auto".into(), "Automatic".into())).chain(weight_presets()).collect(),
            grouped: false,
            fixed: true,
            faces: false,
            key_list: None,
            mac_values: &[],
            get: |s| s.bold_weight.map_or_else(|| "auto".to_owned(), |n| n.to_string()),
            set: |s, key| {
                s.bold_weight = match key {
                    "auto" => None,
                    _ => match key.parse::<u16>().ok().filter(|n| FONT_WEIGHTS.contains(n)) {
                        Some(weight) => Some(weight),
                        None => return false,
                    },
                };
                true
            },
            step: None,
            nearest: None,
        }),
    }.with_search_metadata("Settings", "terminal bold italic font weight automatic"),
    Decl {
        name: "client.setting.terminal.typography.weight",
        title: "Terminal Font Weight",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "font_weight",
        // A choice rather than a typed number, so a key binding can name one
        // of the nine weights.
        kind: Kind::Choice(Choice {
            values: weight_presets,
            grouped: false,
            fixed: true,
            faces: false,
            key_list: None,
            mac_values: &[],
            get: |s| s.font_weight.to_string(),
            set: |s, key| {
                key.parse::<u16>().ok().filter(|n| FONT_WEIGHTS.contains(n)).is_some_and(|n| {
                    s.font_weight = n;
                    true
                })
            },
            step: None,
            nearest: None,
        }),
    },
    stepped_number!(
        "client.setting.terminal.typography.line_height",
        "Line Height",
        line_height_pct,
        *LINE_HEIGHT_PCT.start(),
        *LINE_HEIGHT_PCT.end(),
        "%",
        LINE_HEIGHT_STEP
    )
    .with_search_metadata(
        "Settings",
        "line height cell height spacing leading adjust-cell-height taller compact setting preference",
    ),
    Decl {
        name: "client.setting.terminal.advanced_fonts.character_spacing",
        title: "Character Spacing",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "character_spacing_pct",
        kind: Kind::Number(Number {
            min: (*CHARACTER_SPACING_PCT.start()) as f64,
            max: (*CHARACTER_SPACING_PCT.end()) as f64,
            whole: true,
            step: 0.0,
            unit: "%",
            get: |s| f64::from(s.character_spacing_pct),
            presets: &[],
            set: |s, v| {
                s.character_spacing_pct =
                    (v as i16).clamp(*CHARACTER_SPACING_PCT.start(), *CHARACTER_SPACING_PCT.end());
                s.character_spacing_unit = CharacterSpacingUnit::Percent;
            },
            reset: |s| {
                let d = Settings::default();
                s.character_spacing_pct = d.character_spacing_pct;
                s.character_spacing_unit = d.character_spacing_unit;
            },
        }),
    }
    .with_search_metadata(
        "Settings",
        "letter spacing kerning tracking cell width adjust-cell-width tighter wider pixels percent setting preference",
    ),
    Decl {
        name: "client.setting.terminal.advanced_fonts.character_spacing_px",
        title: "Character Spacing in Pixels",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "character_spacing_px",
        kind: Kind::Number(Number {
            min: (*CHARACTER_SPACING_PX.start()) as f64,
            max: (*CHARACTER_SPACING_PX.end()) as f64,
            whole: true,
            step: 0.0,
            unit: " px",
            get: |s| f64::from(s.character_spacing_px),
            presets: &[],
            set: |s, v| {
                s.character_spacing_px = (v as i16).clamp(*CHARACTER_SPACING_PX.start(), *CHARACTER_SPACING_PX.end());
                s.character_spacing_unit = CharacterSpacingUnit::Pixels;
            },
            reset: |s| {
                let d = Settings::default();
                s.character_spacing_px = d.character_spacing_px;
                s.character_spacing_unit = d.character_spacing_unit;
            },
        }),
    },
    switch(
        toggle!("client.setting.terminal.advanced_fonts.smoothing", "Font Smoothing", smoothing),
        "Enable Terminal Font Smoothing",
        "Disable Terminal Font Smoothing",
    )
    .with_search_metadata("Settings", "terminal text antialiasing aliased pixels font smoothing setting preference"),
    switch(
        toggle!("client.setting.terminal.advanced_fonts.ligatures", "Ligatures", ligatures),
        "Enable Terminal Font Ligatures",
        "Disable Terminal Font Ligatures",
    )
    .with_search_metadata(
        "Settings",
        "font features calt liga arrows operators fira code jetbrains mono setting preference",
    ),
    change(
        choice!(
            "client.setting.terminal.advanced_fonts.bold_italic",
            "Render Bold and Italic",
            render_bold_italic,
            &[("both", "both"), ("bold_only", "bold"), ("italic_only", "italic"), ("neither", "neither")]
        ),
        "Bold and Italic Style",
    )
    .with_search_metadata(
        "Settings",
        "font-style-bold font-style-italic disable bold italic upright both neither setting preference",
    ),
    switch(
        toggle!("client.setting.terminal.advanced_fonts.synthesize", "Force Bold and Italic Styles", synthesize),
        "Enable Force Bold and Italic Styles",
        "Disable Force Bold and Italic Styles",
    )
    .with_search_metadata("Settings", "terminal font synthesize faux bold italic missing styles setting preference"),
    Decl {
        name: FALLBACK_FONTS,
        title: "Fallback Fonts",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "font_fallbacks",
        kind: Kind::TextList(TextList {
            get: |s| s.font_fallbacks.clone(),
            set: |s, families| s.font_fallbacks = families,
        }),
    }
    .with_search_metadata(
        "Settings",
        "fallback font-family missing glyphs characters symbols icons nerd font cjk emoji order setting preference",
    ),
    switch(
        toggle!("client.setting.terminal.colors.contrast", "Improve Text Contrast", improve_text_contrast),
        "Enable Text Contrast Correction",
        "Disable Text Contrast Correction",
    )
    .with_search_metadata(
        "Settings",
        "minimum contrast legibility accessibility unreadable faint pale ansi truecolor setting preference",
    ),
    toggle!("client.setting.terminal.colors.palette", "Force Theme Palette for Text", force_theme_palette)
        .with_search_metadata(
            "Settings",
            "force theme colors colours remap match palette ansi rgb truecolor 256 extended setting preference",
        ),
    change(
        choice!("client.setting.terminal.colors.bold_bright", "Bold Text Uses Bright Colors", bold_bright),
        "Bold Text Colors",
    )
    .with_search_metadata(
        "Settings",
        "bold bright bold-is-bright bold-color colors colours ansi emphasis ghostty light dark setting preference",
    ),
    unlisted(choice!("client.setting.terminal.cursor.blink", "Cursor Blink Speed", blink_speed)).with_search_metadata(
        "Settings",
        "blink flashing steady slow fast normal off custom cursor caret setting preference",
    ),
    Decl {
        name: "client.setting.terminal.cursor.interval",
        title: "Cursor Blink Interval",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "blink_interval_ms",
        kind: Kind::Number(Number {
            min: *BLINK_INTERVAL.start() as f64,
            max: *BLINK_INTERVAL.end() as f64,
            whole: true,
            step: BLINK_STEP as f64,
            unit: " ms",
            // Off reads as no interval at all, as the Mac app's Off preset
            // says 0 ms. A named speed reads its own half period: the
            // interval field only applies at Custom, so reading it for every
            // other speed would tick a preset the cursor is not blinking at.
            get: |s| match s.blink_speed {
                BlinkSpeed::Off => 0.0,
                BlinkSpeed::Custom => f64::from(s.blink_interval_ms),
                speed => speed.half_period(0).map_or(0.0, |period| period.as_millis() as f64),
            },
            // The interval only applies at the Custom speed, which an
            // interval asked for by name chooses too.
            set: |s, v| {
                s.blink_interval_ms = v as u16;
                s.blink_speed = BlinkSpeed::Custom;
            },
            reset: |s| {
                let d = Settings::default();
                s.blink_interval_ms = d.blink_interval_ms;
                s.blink_speed = d.blink_speed;
            },
            presets: BLINK_PRESETS,
        }),
    }
    .with_search_metadata(
        "Settings",
        "blink interval speed duration frequency milliseconds ms custom cursor setting preference",
    ),
    choice!("client.setting.terminal.cursor.style", "Cursor Style", cursor_style)
        .with_search_metadata("Settings", "cursor shape beam caret block bar underline setting preference"),
    toggle!("client.setting.terminal.cursor.force", "Force Cursor Style", force_cursor_style)
        .with_search_metadata("Settings", "override application ignore cursor shape requests setting preference"),
    switch(
        toggle!("client.setting.terminal.cursor.shaders", "Cursor Shaders", cursor_trail),
        "Enable Cursor Shaders",
        "Disable Cursor Shaders",
    )
    .with_search_metadata(
        "Settings",
        "cursor trail effect animation smear glow ghostty shader custom-shader shadertoy setting preference",
    ),
    choice!("client.setting.terminal.cursor.shader", "Cursor Shader", cursor_shader).with_search_metadata(
        "Settings",
        "cursor shader trail style effect warp sweep comet blaze tapered rainbow gradient frozen setting preference",
    ),
    toggle!("client.setting.terminal.keyboard.sequence_hints", "Show Key Sequence Hints", show_key_hints)
        .with_search_metadata(
            "Settings",
            "which-key which key prefix leader chord key sequence popup overlay pill setting preference",
        ),
    switch(
        toggle!("client.setting.terminal.scrolling.smooth", "Smooth Scrolling", smooth_scrolling),
        "Enable Smooth Scrolling",
        "Disable Smooth Scrolling",
    )
    .with_search_metadata(
        "Settings",
        "smooth pixel precise fluid trackpad line by line scroll history setting preference",
    ),
    switch(
        toggle!("client.setting.terminal.scrolling.momentum", "Touchpad Momentum", scroll_momentum),
        "Enable Touchpad Momentum",
        "Disable Touchpad Momentum",
    )
    .with_search_metadata(
        "Settings",
        "inertia trackpad flick coast scroll history wayland x11 sidebar tabs list setting preference",
    ),
    switch(
        toggle!("client.setting.terminal.resizing.smooth", "Smooth Terminal Resizing", smooth_terminal_resizing),
        "Enable Smooth Terminal Resizing",
        "Disable Smooth Terminal Resizing",
    )
    .with_search_metadata(
        "Settings",
        "smooth resize reflow jitter glitch jump flicker live resize rewrap terminal pane setting preference",
    ),
    ask(
        choice!("client.setting.terminal.selection.foreground", "Selection Foreground", selection_foreground),
        "Selection Foreground",
    )
    .with_search_metadata("Settings", "selection foreground text color colour contrast setting preference"),
    ask(
        choice!("client.setting.terminal.selection.background", "Selection Background", selection_background),
        "Selection Background",
    )
    .with_search_metadata("Settings", "selection background highlight color colour fill setting preference"),
    ask(
        toggle!("client.setting.terminal.selection.copy_on_select", "Copy on Selection", copy_on_select),
        "Set copy on selection",
    )
    .with_search_metadata("Settings", "automatic copy clipboard selection mouse setting preference"),
    switch(
        toggle!("client.setting.terminal.selection.play_animation_on_copy", "Play Animation on Copy", copy_animation),
        "Enable Animation on Copy",
        "Disable Animation on Copy",
    )
    .with_search_metadata(
        "Settings",
        "shine highlight sheen glint pulse effect feedback motion copy selection setting preference",
    ),
    toggle!("client.setting.terminal.selection.corners", "Rounded Selection Corners", rounded_selection)
        .with_search_metadata("Settings", "selection radius rounding square corners setting preference"),
    choice!(
        "client.setting.terminal.links.custom_schemes",
        "Links That Open Apps",
        custom_schemes,
        &[("ask", "ask_first"), ("always", "always_open"), ("never", "never_open")]
    )
    .with_search_metadata(
        "Settings",
        concat!(
            "ask first before opening always never open confirm prompt allow block ",
            "custom scheme ssh vscode setting preference",
        ),
    ),
    toggle!("client.setting.terminal.mouse.right_click_menu", "Right-Click Menu in Mouse Programs", right_click_menu),
    choice!("client.setting.terminal.links.handling", "Link Handling", link_handling),
    toggle!("client.setting.terminal.path_browser.recent_paths", "Show Recently Used Paths", recent_paths)
        .with_search_metadata(
            "Settings",
            "recents recent files history mru frequent insert path browser setting preference",
        ),
    toggle!("client.setting.terminal.titles.prefer_generated", "Prefer Generated Titles", prefer_generated)
        .with_search_metadata(
            "Settings",
            "shell title generated program process name directory ignore shell titles tab pane setting preference",
        ),
    Decl {
        name: STARTUP_COMMAND_ACTION,
        title: "Startup Command",
        keywords: None,
        category: None,
        row: Some("Startup command"),
        shown: Some(Shown::Change("Startup Command")),
        listed: true,
        field: "startup_command",
        kind: Kind::ValidatedText {
            is_set: |settings| !settings.startup_command.is_empty(),
            set: |settings, command| {
                parse_startup_command(command).map_err(|err| err.to_string())?;
                settings.startup_command = command.trim().to_owned();
                Ok(())
            },
            empty: "Default login shell",
            filled: "Custom command",
            set_title: "Set Command",
            required: false,
        },
    }
    .with_search_metadata(
        "Settings",
        "shell zsh bash fish executable arguments launch startup login command setting preference",
    ),
    Decl {
        name: NEW_SESSION_DEFAULT_FOLDER_ACTION,
        title: "New Session Default Folder",
        keywords: None,
        category: None,
        row: Some("Default folder"),
        shown: Some(Shown::Change("New Session Default Folder")),
        listed: true,
        field: "new_session_default_folder",
        kind: Kind::ValidatedText {
            is_set: |settings| !settings.new_session_default_folder.is_empty(),
            set: |settings, folder| {
                settings.new_session_default_folder = parse_new_session_default_folder(folder)?.to_owned();
                Ok(())
            },
            empty: crate::settings::SERVER_DEFAULT_FOLDER_LABEL,
            filled: "Custom folder",
            set_title: "Set Folder",
            required: true,
        },
    }
    .with_search_metadata(
        "Settings",
        "new session working directory cwd folder directory path default home setting preference",
    ),
    Decl {
        name: SSH_AGENT,
        title: "SSH Agent",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "ssh_agent_socket",
        kind: Kind::Choice(Choice {
            values: || ssh_agent_values(),
            grouped: false,
            fixed: false,
            faces: false,
            key_list: Some(SSH_AGENT_KEYS),
            mac_values: &[],
            get: |s| ssh_agent_key(s),
            // The rest are chosen through their own paths: a named preset is
            // rechecked and committed by the workspace, and Custom opens its
            // editor rather than setting anything.
            set: |s, key| {
                key == "system" && {
                    s.ssh_agent_socket.clear();
                    true
                }
            },
            step: None,
            nearest: None,
        }),
    }
    .with_search_metadata(
        "Settings",
        concat!(
            "ssh agent keys SSH_AUTH_SOCK IdentityAgent system macOS Secretive ",
            "1Password Bitwarden yubikey gpg custom setting preference",
        ),
    ),
    Decl {
        name: SSH_AGENT_SOCKET,
        title: "SSH Agent Socket",
        keywords: None,
        category: None,
        row: None,
        shown: None,
        listed: true,
        field: "ssh_agent_socket",
        kind: Kind::Text {
            get: |s| s.ssh_agent_socket.clone(),
            set: |s, path| s.ssh_agent_socket = path.to_owned(),
            empty: "SSH_AUTH_SOCK",
        },
    }
    .with_search_metadata("Settings", "socket path SSH_AUTH_SOCK custom agent agent.sock setting preference"),
    choice!("client.setting.developer.experimental.terminal_anchor", "Terminal Anchoring", terminal_anchoring)
        .with_search_metadata(
            "Settings",
            "anchor terminal alignment grid gravity leftover row top bottom experimental setting preference",
        ),
    toggle!("client.setting.developer.experimental.new_quick_switcher", "New Quick Switcher", new_quick_switcher)
        .with_search_metadata(
            "Settings",
            "go to anything session view activity switcher jump navigate experimental setting preference",
        ),
    toggle!("client.setting.developer.mode.enabled", "Developer Mode", developer_mode)
        .with_search_metadata("Settings", "developer advanced development debugging enable tools setting preference"),
];

/// The live settings with no action, and why.
#[cfg(test)]
pub const NO_ACTION: &[(&str, &str)] = &[
    ("shortcuts", "Settings > Shortcuts binds them one by one"),
    ("quick_terminal_toolbar", "a local window preference for showing the Quick Terminal toolbar"),
    ("quick_terminal_width", "a local width preference for the next Quick Terminal window"),
    ("quick_terminal_height", "a local height preference for the next Quick Terminal window"),
    ("quick_terminal_host", "a local window preference for where the next Quick Terminal connects"),
    ("quick_terminal_close_on_blur", "a local window preference for hiding Quick Terminal on focus loss"),
    ("quick_terminal_open_on", "a local display preference for the next Quick Terminal window"),
    ("quick_terminal_pin_to", "a local edge placement preference for the next Quick Terminal window"),
    ("quick_terminal_style", "a local appearance override for Quick Terminal"),
    ("quick_terminal_pane_style", "a local pane spacing override for Quick Terminal"),
    ("quick_terminal_opacity", "a local window opacity override for Quick Terminal"),
    ("remote_hosts", "a list; the host actions add, remove, connect and disconnect hosts"),
    ("local_allow_script_questions", "a script must not grant permission to ask questions"),
    ("confirm_multiline_paste", "a script that can request a paste must not disable its confirmation"),
    ("longer_undo", "only local Settings can shorten the time to recover closed work"),
    ("check_for_updates_automatically", "turns release checks on or off"),
    ("direct_panes", "only local Settings can authorize guest pairing for terminal output"),
    ("download_updates_automatically", "only local Settings can authorize background downloads"),
    ("install_updates_automatically", "only local Settings can authorize unattended installation"),
    ("client_label", "the Mac app declares no action for its client label"),
    (
        "remote_control",
        "the Mac app declares none, and a binding in the server's init.lua shouldn't open this client to others",
    ),
    ("agents_name_sessions", "the Mac app declares no action for it"),
    ("preserve_sidebar_width", "fixed or proportional sidebar sizing on window resize is a Linux-only setting"),
    ("character_spacing_unit", "the Advanced Font Settings unit popup, and the two Character Spacing actions"),
    ("font_face", "the Font style action chooses one of the terminal font's own faces"),
    ("tailscale_sign_in_notifications", "the Mac app declares no action for this Settings switch"),
    ("tailscale_device_approval_notifications", "the Mac app declares no action for this Settings switch"),
    ("tailscale_failure_notifications", "the Mac app declares no action for this Settings switch"),
    ("cycle_visible_sessions", "only the local sidebar knows which sessions are visible"),
    ("vim_list_motions", "the Mac app declares no action for this Settings switch"),
];

fn theme_values(dark: bool) -> Vec<(String, String)> {
    let (light, darks, labels) = crate::settings_window::model::load_all_themes();
    let list = if dark { darks } else { light };
    list.into_iter().map(|t| (t.name.clone(), labels[&t.name].clone())).collect()
}

fn ssh_agent_key(s: &Settings) -> String {
    let path = s.ssh_agent_socket.trim();
    if path.is_empty() {
        "system".to_owned()
    } else {
        crate::known_agents::cached_key(path).unwrap_or("custom").to_owned()
    }
}

fn ssh_agent_values() -> Vec<(String, String)> {
    let mut values = vec![("system".to_owned(), crate::known_agents::agent_label("system").to_owned())];
    values.extend(crate::known_agents::cached_rows());
    values.push(("custom".to_owned(), crate::known_agents::agent_label("custom").to_owned()));
    values
}

/// The action that chooses the theme for Light or Dark Mode.
pub(crate) fn theme_action(dark: bool) -> &'static str {
    if dark { "client.setting.themes.dark.palette" } else { "client.setting.themes.light.palette" }
}

pub fn find(name: &str) -> Option<&'static Decl> {
    DECLS.iter().find(|d| d.name == name)
}

#[cfg(test)]
pub fn asks(name: &str) -> bool {
    find(name).is_some_and(Decl::asks)
}

impl Decl {
    const fn with_search_metadata(self, category: &'static str, keywords: &'static str) -> Self {
        Self { category: Some(category), keywords: Some(keywords), ..self }
    }

    pub fn activity_kind(&self) -> Option<ActivityKind> {
        match self.kind {
            Kind::Status { kind } => Some(kind),
            _ => None,
        }
    }

    pub fn entry(&'static self, scope: Scope) -> Entry {
        Entry {
            name: Some(self.name),
            title: self.row_title().to_owned(),
            declared_title: self.row.map(|_| self.title),
            keywords: self.keywords,
            category: self.category,
            run: Run::Setting,
            repeats: false,
            // Keep the ID for bindings that include an explicit value.
            shortcut: Some(self.name),
            row: self.listed,
            palette_step: None,
            scope,
            group: crate::palette::Group::Keys,
        }
    }
}
