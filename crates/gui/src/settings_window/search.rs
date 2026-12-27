//! Settings search: the rows every page offers, how a typed query ranks them,
//! and the page filter the results page narrows by.
//!
//! A result is one row of one page, so choosing it can open that page, scroll
//! to the row and mark it. The rows a page draws by hand are listed in
//! [`ROWS`]; the Shortcuts page's rows come from the registry, so they cannot
//! drift from the actions they bind.

use std::collections::BTreeMap;

use super::model::{ActivityKind, Page, Section};
use crate::settings::{LastTabClosing, ShortcutEntry, TabIconColor};

/// A searchable row: a control on a page, or the card a control sits in.
pub struct Row {
    pub page: Page,
    /// The sub-page or section heading above the row, after the page's name.
    pub crumb: Option<&'static str>,
    /// What the results page calls it.
    pub title: &'static str,
    /// The row's anchor, usually its visible label. Choosing the result
    /// scrolls to and marks the row with this anchor.
    pub mark: &'static str,
    pub detail: &'static str,
    /// Additional matches that do not change the displayed detail.
    keywords: &'static [&'static str],
}

impl Row {
    const fn with_keywords(mut self, keywords: &'static [&'static str]) -> Self {
        self.keywords = keywords;
        self
    }
}

const fn row(page: Page, crumb: Option<&'static str>, title: &'static str, detail: &'static str) -> Row {
    Row { page, crumb, title, mark: title, detail, keywords: &[] }
}

/// A row whose label reads poorly out of context, such as "Foreground".
const fn titled(
    page: Page,
    crumb: Option<&'static str>,
    title: &'static str,
    mark: &'static str,
    detail: &'static str,
) -> Row {
    Row { page, crumb, title, mark, detail, keywords: &[] }
}

pub(super) const AUTOMATIC_UPDATES_HELP: &str =
    "Checks GitHub for a newer stable release. You can also check in About Rex Ox.";
pub(super) const INSTALLS: &str = "Install updates automatically";
pub(super) const INSTALLS_HELP: &str = "Waits until all Rex Ox windows are hidden, then installs the update and reopens your windows. Your sessions keep running.";
pub(super) const DOWNLOADS: &str = "Download new updates when available";
pub(super) const DOWNLOADS_HELP: &str = "Checks about every four hours and downloads updates in the background.";
pub(super) const LAST_TAB_CLOSING_HELP: &str = "Choose what happens when you close the last tab or its program exits.";
pub(super) const TAB_ICON_COLOR_HELP: &str = "Show program logos in color. When color is off, use monochrome icons.";

const SERVER: Page = Page::Section(Section::Server);
const GENERAL: Page = Page::Section(Section::General);
const INTERFACE: Page = Page::Section(Section::Interface);
const THEMES: Page = Page::Section(Section::Themes);
const TERMINAL: Page = Page::Section(Section::Terminal);
const SHORTCUTS: Page = Page::Section(Section::Shortcuts);
const INTEGRATIONS: Page = Page::Section(Section::Integrations);
const NOTIFICATIONS: Page = Page::Section(Section::Notifications);
const REMOTE_HOSTS: Page = Page::Section(Section::RemoteHosts);
const DEVELOPER: Page = Page::Section(Section::Developer);

/// Every row of every page that is drawn by hand, in page order. A page that
/// is drawn from data is indexed from that data instead: the Shortcuts page
/// from the registry, the notification status pages from their four kinds.
///
/// `tests::every_rendered_row_is_indexed` reads the pages' sources and fails
/// when a page draws a row this list has no entry for, so a new control
/// cannot go missing from search.
pub const ROWS: &[Row] = &[
    row(SERVER, None, "Rex Server", "Whether the server runs, for how long, and its stop and details controls"),
    row(
        SERVER,
        Some("Server Version"),
        "Running",
        "Running and installed server versions, and compatibility with this app",
    ),
    row(SERVER, None, "Remote Address", "Copy the server's remote address when available, or pair another device"),
    row(SERVER, None, "Paired Devices", "Review devices waiting to pair and remove paired devices"),
    row(SERVER, Some("Tailscale"), "Tailscale", "Serve over Tailscale, sign in or out, the device's tailnet name"),
    row(SERVER, Some("Tailscale"), "Signed in to Tailscale", "The account and tailnet the server signed in to"),
    row(SERVER, Some("Tailscale"), "Serve over Tailscale", "Expose this local Rex server over your tailnet"),
    row(
        SERVER,
        Some("Tailscale"),
        "Limit access to your Tailscale account",
        "Only callers signed in as that account reach this server",
    ),
    row(SERVER, Some("Tailscale"), "DNS Name", "The MagicDNS name of this server on your tailnet"),
    row(SERVER, Some("Tailscale"), "HTTPS", "Whether the tailnet serves this server over HTTPS"),
    row(SERVER, Some("Tailscale"), "Tags", "The tailnet tags this device carries"),
    row(SERVER, Some("Tailscale"), "Device Name", "The MagicDNS hostname, with Rename"),
    row(GENERAL, Some("App Version"), "Version", "The version of Rex Ox running now"),
    row(GENERAL, Some("App Version"), "Updates", "About Rex Ox, how to update or check for a newer Linux release"),
    row(GENERAL, Some("App Version"), "Check for updates automatically", AUTOMATIC_UPDATES_HELP)
        .with_keywords(&["automatic updates"]),
    row(GENERAL, Some("App Version"), DOWNLOADS, DOWNLOADS_HELP).with_keywords(&["automatic downloads"]),
    row(GENERAL, Some("App Version"), INSTALLS, INSTALLS_HELP).with_keywords(&["automatic installation", "idle"]),
    row(GENERAL, Some("Client Info"), "Label", "The name other Rex apps see for this one"),
    row(GENERAL, Some("Client Info"), "Remote Control", "Let Rex and other clients perform actions in this app"),
    row(GENERAL, Some("Launch"), "Reopen the last session on launch", "Start on the host and session last on screen"),
    row(GENERAL, Some("Launch"), "Show window on launch", "Open a workspace at startup or launch in the background"),
    row(INTERFACE, Some("Appearance"), "Color scheme", "Auto, Light or Dark appearance"),
    row(
        INTERFACE,
        Some("Appearance"),
        "Tint with theme",
        "Apply the selected theme’s colors to interface surfaces, or use neutral window chrome",
    ),
    row(INTERFACE, Some("Appearance"), "Icon style", "Glass, flat or monochrome tiles in Settings and Diagnostics"),
    row(
        INTERFACE,
        Some("Toolbar"),
        "Toolbar layout",
        "Tabs above or below the panes, or a sidebar on the left side or the right side",
    ),
    row(INTERFACE, Some("Toolbar"), "Toolbar behavior", "Always show, show on hover or hidden"),
    row(INTERFACE, Some("Toolbar"), "Customize tabs", "Tabs fill space, tab icon count, icon color, shell icon theme")
        .with_keywords(&["closing tabs"]),
    row(
        INTERFACE,
        Some("Closing tabs"),
        "Confirm before closing",
        "Choose Never, Automatic or Always for tabs, panes and sessions",
    )
    .with_keywords(&["closing work", "ask if busy", "close pane", "close session", "undo close"]),
    row(INTERFACE, Some("Closing tabs"), "Time limit", "Choose Standard undo or Longer undo").with_keywords(&[
        "undo close",
        "duration",
        "restore",
    ]),
    row(INTERFACE, Some("Closing tabs"), "Closing last tab", LAST_TAB_CLOSING_HELP)
        .with_keywords(&[LastTabClosing::CloseSession.label(), LastTabClosing::KeepSession.label()]),
    titled(INTERFACE, Some("Panes"), "Pane style", "Panes: Pane style", "Comfortable or compact spacing"),
    row(INTERFACE, Some("Panes"), "Pane header behavior", "Always show, show on hover or hidden"),
    row(
        INTERFACE,
        Some("Panes"),
        "Customize panes",
        "Minimum size, highlight, fading, splits and focus, shadows, progress, opacity",
    ),
    row(INTERFACE, Some("Window"), "Sidebar text size", "System, 14 pt or 15 pt for sidebar titles and rows"),
    row(
        INTERFACE,
        Some("Window"),
        "Preserve width when resizing sidebar",
        "Keep the window width and resize panes when you show or hide the sidebar",
    ),
    row(
        INTERFACE,
        Some("Window"),
        "Keep sidebar width when resizing window",
        "Keep the sidebar's width in pixels, or its share of the window",
    ),
    row(
        INTERFACE,
        Some("Window"),
        "Show Back and Forward buttons",
        "Step through the panes you've focused, like a browser",
    ),
    row(
        INTERFACE,
        Some("Window"),
        "Use a gesture to toggle the sidebar",
        "Two-finger sideways swipe, Alt-swipe (Option-swipe), or off",
    ),
    row(
        INTERFACE,
        Some("Keyboard and trackpad"),
        "Cycle sessions across visible hosts",
        "Next Session and Previous Session follow the order in the open sidebar",
    ),
    row(
        INTERFACE,
        Some("Keyboard and trackpad"),
        "Vim motions in list search fields",
        "Ctrl+J and Ctrl+K move the highlight in the Command Palette, its pickers, Go to Anything, Change Session and the Activity filter",
    ),
    row(
        INTERFACE,
        Some("Keyboard and trackpad"),
        "Use trackpad gestures",
        "Swipe to toggle the sidebar, spread two fingers to zoom a pane, and pinch to restore it",
    ),
    row(INTERFACE, Some("Animation"), "Animation style", "Snappy, natural or no chrome motion"),
    row(INTERFACE, Some("Quick Terminal"), "Shortcut", "Global shortcut for Quick Terminal on GNOME Wayland"),
    row(INTERFACE, Some("Quick Terminal"), "Host", "This Computer or a remote host on the next open"),
    row(INTERFACE, Some("Quick Terminal"), "Close when focus is lost", "Hide the window without closing the session"),
    row(INTERFACE, Some("Quick Terminal Window"), "Open on", "Display containing mouse or Primary display · X11 only")
        .with_keywords(&["monitor", "pointer"]),
    row(INTERFACE, Some("Quick Terminal Window"), "Toolbar", "Always show, Show on hover or Hidden")
        .with_keywords(&["top edge", "drag", "commands"]),
    row(INTERFACE, Some("Quick Terminal Window"), "Pin to", "Off, Top, Bottom, Left or Right edge · X11 only")
        .with_keywords(&["window placement"]),
    row(INTERFACE, Some("Quick Terminal Window"), "Width", "Percentage of the available width on the next open")
        .with_keywords(&["size", "wide"]),
    row(INTERFACE, Some("Quick Terminal Window"), "Height", "Percentage of the available height on the next open")
        .with_keywords(&["size", "tall"]),
    row(
        INTERFACE,
        Some("Quick Terminal Window"),
        "Hide during screen sharing",
        "Window may be captured · Not on Linux yet",
    ),
    row(INTERFACE, Some("Quick Terminal Window"), "Style", "Inherit Color scheme, or choose Auto, Light or Dark"),
    row(
        INTERFACE,
        Some("Quick Terminal Window"),
        "Pane style",
        "Inherit pane spacing, or choose Comfortable or Compact",
    ),
    row(
        INTERFACE,
        Some("Quick Terminal Window"),
        "Transparency",
        "Inherit Window opacity, or choose 30% to 100% opacity",
    ),
    row(
        Page::Tabs,
        Some("Tab behavior"),
        "Show tab numbers",
        "Tab positions for Go to Tab shortcuts in the toolbar and sidebar",
    ),
    row(
        Page::Tabs,
        Some("Tab behavior"),
        "Tabs fill available space",
        "Stretch each tab across the toolbar's free space",
    ),
    row(Page::Tabs, Some("Tab icons"), "Show tab icons", "How many of a tab's pane icons show"),
    row(Page::Tabs, Some("Tab icons"), "Use color for tab icons", TAB_ICON_COLOR_HELP).with_keywords(&[
        TabIconColor::Always.label(),
        TabIconColor::ActivePanes.label(),
        TabIconColor::ActiveOnly.label(),
        TabIconColor::Never.label(),
    ]),
    row(Page::Tabs, Some("Tab icons"), "Shell icon theme", "Default, use the theme, or use the theme accent"),
    row(Page::Panes, Some("Padding"), "Minimum size", "The space between a pane's edges and its text, across and down"),
    row(
        Page::Panes,
        Some("Padding"),
        "Fill with program colors",
        "Extend terminal background colors into pane padding: Off, Automatic or Always",
    ),
    row(
        Page::Panes,
        Some("Padding"),
        "Include pane header",
        "Extend program colors into the header while filling pane padding",
    ),
    row(Page::Panes, Some("Active Pane"), "Highlight active pane edges", "Outline the focused pane, following focus"),
    row(Page::Panes, Some("Active Pane"), "Highlight color", "The color of the edge around the focused pane"),
    row(Page::Panes, Some("Active Pane"), "Highlight opacity", "How strongly the highlight draws"),
    row(
        Page::Panes,
        Some("Active Pane"),
        "Animate active pane highlight",
        "Fade the highlight to the newly focused pane or switch it at once",
    ),
    row(
        Page::Panes,
        Some("Active Pane"),
        "Glow around the active pane",
        "Light the space around the focused pane in the highlight color",
    ),
    row(Page::Panes, Some("Inactive Panes"), "Content opacity", "Opacity of text in unfocused panes"),
    row(Page::Panes, Some("Inactive Panes"), "Surface opacity", "Opacity of the background in unfocused panes"),
    row(
        Page::Panes,
        Some("Inactive Panes"),
        "Fade panes for inactive windows",
        "Fade the panes of a window that isn't in front",
    ),
    row(
        Page::Panes,
        Some("Splits & Focus"),
        "Autobalance splits",
        "Evenly resize a tab's panes when one opens or closes",
    ),
    row(
        Page::Panes,
        Some("Splits & Focus"),
        "Focus follows mouse",
        "Focus a pane by moving the pointer over it, without clicking",
    ),
    row(
        Page::Panes,
        Some("Floating Windows"),
        "Minimized floating windows",
        "The corner of a tab where minimized floating windows wait. Drag them to another corner to move them.",
    ),
    row(Page::Panes, Some("More"), "Pane shadows", "Tiled panes cast a soft shadow"),
    row(Page::Panes, Some("More"), "Show progress in panes", "A bar along the top of a pane while its program works"),
    row(Page::Panes, Some("More"), "Window opacity", "Translucent window chrome over your desktop"),
    row(THEMES, Some("Light Mode"), "Light Mode", "The light appearance's themes, with New Theme"),
    titled(
        THEMES,
        Some("Light Mode"),
        "Use extended theme palette",
        "Light Mode extended palette",
        "Use theme colors for terminal palette indices 16–255 in the light appearance",
    ),
    row(THEMES, Some("Dark Mode"), "Dark Mode", "The dark appearance's themes, with New Theme"),
    titled(
        THEMES,
        Some("Dark Mode"),
        "Use extended theme palette",
        "Dark Mode extended palette",
        "Use theme colors for terminal palette indices 16–255 in the dark appearance",
    ),
    row(
        THEMES,
        Some("Import Theme"),
        "Import a Ghostty or iTerm theme file",
        "Themes are matched to an appearance based on their background color.",
    ),
    row(
        TERMINAL,
        Some("Shell"),
        "Startup command",
        "Executable and arguments for new local terminals; default login shell",
    ),
    row(
        TERMINAL,
        Some("Typography"),
        "Terminal font",
        "The installed family the terminal draws, from a searchable list of monospaced and other fonts",
    ),
    row(TERMINAL, Some("Typography"), "Font style", "The installed face to draw, such as Regular or Bold Italic"),
    row(TERMINAL, Some("Typography"), "Font size", "Terminal text size in points"),
    titled(
        TERMINAL,
        Some("Typography"),
        "Font weight",
        "Weight",
        "The stroke weight, for a font with a variable weight axis",
    ),
    row(TERMINAL, Some("Typography"), "Line height", "Extra leading between lines, as a percentage"),
    row(
        TERMINAL,
        None,
        "Advanced font settings",
        "Preview, character spacing, ligatures, bold and italic, smoothing, fallback fonts",
    ),
    row(TERMINAL, Some("Colors"), "Improve text contrast", "Adjust unreadable text against its background"),
    row(TERMINAL, Some("Colors"), "Force theme palette for text", "Map text colors to the nearest theme color"),
    row(
        TERMINAL,
        Some("Colors"),
        "Bold text uses bright colors",
        "Draw bold text in the theme's bright ANSI colors always, or for light or dark themes",
    )
    .with_keywords(&["bold is bright", "bold color", "light themes", "dark themes"]),
    row(TERMINAL, Some("Cursor"), "Cursor style", "Block, bar or underline"),
    row(TERMINAL, Some("Cursor"), "Blink speed", "Off, slow, normal, fast or custom"),
    row(TERMINAL, Some("Cursor"), "Blink interval", "The time between cursor blinks at the custom speed"),
    row(TERMINAL, Some("Cursor"), "Force style", "Ignore application requests to change the cursor shape"),
    row(TERMINAL, Some("Cursor"), "Cursor shaders", "Show an effect when the cursor moves between cells"),
    row(
        TERMINAL,
        Some("Cursor"),
        "Shader",
        "Warp, Sweep, Comet, Blaze, Blaze (Tapered), Blaze (No Trail), Rainbow, Gradient or Frozen",
    )
    .with_keywords(&["cursor shader", "cursor effect", "cursor trail"]),
    row(TERMINAL, Some("Keyboard"), "Show key sequence hints", "Show the keys of a sequence as they arrive"),
    row(
        TERMINAL,
        Some("Scrolling"),
        "Smooth scrolling",
        "Scroll terminal history by pixels on a trackpad or other precise scrolling device",
    ),
    row(
        TERMINAL,
        Some("Scrolling"),
        "Touchpad momentum",
        "Coast after a two-finger flick in lists, the sidebar and terminal history",
    )
    .with_keywords(&["inertia", "trackpad"]),
    row(
        TERMINAL,
        Some("Resizing"),
        "Smooth terminal resizing",
        "Reflow text on the frame a pane changes size, without waiting for the server",
    ),
    row(TERMINAL, Some("Selection"), "Copy on selection", "Automatically copy selected terminal text to the clipboard"),
    row(
        TERMINAL,
        Some("Selection"),
        "Play animation on copy",
        "Show a sweep when you copy. With Copy on selection on, also show a confirmation on release",
    ),
    row(
        TERMINAL,
        Some("Selection"),
        "Confirm multi-line paste",
        "Ask before pasting line breaks or control characters other than a tab when bracketed paste is off",
    )
    .with_keywords(&["multiline", "newline"]),
    titled(TERMINAL, Some("Selection"), "Selection foreground", "Foreground", "Color source for selected text"),
    titled(TERMINAL, Some("Selection"), "Selection background", "Background", "Color source behind selected text"),
    row(TERMINAL, Some("Selection"), "Rounded corners", "Round the corners of terminal text selections"),
    row(
        TERMINAL,
        Some("Links"),
        "Links that open apps",
        "Ask first, always or never open links such as ssh:// that launch another app",
    ),
    titled(
        TERMINAL,
        Some("Links"),
        "Trusted links",
        "Links that open apps",
        "The links to apps you chose to always open, and removing them",
    ),
    row(TERMINAL, Some("Links"), "Link handling", "Choose which click opens links in terminal output"),
    row(
        TERMINAL,
        Some("Mouse"),
        "Right-click opens the menu in programs that use the mouse",
        "Shift+right-click sends the click to the program instead",
    ),
    row(
        TERMINAL,
        Some("Integrated Path Browser"),
        "Show recently used paths",
        "Insert Path types the path of a file or folder at the cursor, shared by every session on the same host",
    ),
    row(
        TERMINAL,
        Some("Titles"),
        "Prefer generated titles",
        "Show the running program and its directory instead of titles that shells set. Titles that programs set for themselves, and names you give tabs, still appear.",
    ),
    row(TERMINAL, Some("New Sessions"), "Default folder", "Choose the starting folder for a new session")
        .with_keywords(&["working directory", "cwd"]),
    row(Page::AdvancedFont, None, "Character spacing", "Extra space between characters, in pixels or as a percentage"),
    row(Page::AdvancedFont, None, "Ligatures", "Join characters like -> and != into single symbols"),
    row(Page::AdvancedFont, None, "Bold weight", "Automatic or a specific weight for bold and bold italic text"),
    row(Page::AdvancedFont, None, "Render bold and italic", "Draw bold and italic text, only one of them, or neither"),
    row(
        Page::AdvancedFont,
        None,
        "Force bold and italic styles",
        "Synthesize missing bold and italic styles for terminal text",
    ),
    row(Page::AdvancedFont, None, "Font smoothing", "Smooth the edges of terminal text")
        .with_keywords(&["antialiasing"]),
    row(
        Page::AdvancedFont,
        None,
        "Fallback fonts",
        "Fonts tried in order for characters the terminal font doesn't have",
    ),
    row(
        NOTIFICATIONS,
        Some("In-App Notifications"),
        "Notification position",
        "Where in-app notifications appear in the window",
    ),
    row(
        NOTIFICATIONS,
        Some("Program Activity"),
        "Show activity in tabs",
        "Status marks on the tabs of reporting programs",
    ),
    row(
        NOTIFICATIONS,
        Some("Program Activity"),
        "Show system notifications",
        "Allow Tailscale alerts and background program activity notifications",
    ),
    row(
        NOTIFICATIONS,
        Some("Program Activity"),
        "Badge Dock icon",
        "Show unseen activity on supported Linux docks. The launcher badge requires a Unity-compatible launcher.",
    ),
    row(NOTIFICATIONS, Some("Program Activity"), "Play sounds", "Play a sound when a program reports a status"),
    row(NOTIFICATIONS, Some("Program Activity"), "Sound volume", "How loud alert sounds play"),
    row(
        NOTIFICATIONS,
        Some("Program Activity"),
        "Include idle processes in activity",
        "Also list idle processes inside the Activity popover",
    ),
    row(
        NOTIFICATIONS,
        Some("Program Activity"),
        "Animate blocked tabs",
        "Alternate the tab title with the program's message",
    ),
    row(
        NOTIFICATIONS,
        Some("Program Activity"),
        "Show each process in tabs",
        "List each process on tab results in Go to Anything",
    ),
    row(
        NOTIFICATIONS,
        Some("System Notifications"),
        "Terminal notifications",
        "Notifications sent with OSC 9 or OSC 777",
    ),
    row(NOTIFICATIONS, Some("System Notifications"), "Tailscale sign-in", "Local Rex server sign-in alerts"),
    row(NOTIFICATIONS, Some("System Notifications"), "Tailscale device approval", "Local Rex server approval alerts"),
    row(NOTIFICATIONS, Some("System Notifications"), "Tailscale failures", "Local Rex server error alerts"),
    row(REMOTE_HOSTS, None, "Shared Home Hosts", "Hosts shared between machines, with Sync Now and its status"),
    row(REMOTE_HOSTS, None, "This Computer", "Allow script questions or allow remote control for each host"),
    row(REMOTE_HOSTS, None, "Add Remote Host", "Add a Rex server reached over the network, or by socket path"),
    row(REMOTE_HOSTS, None, "Direct terminal connections", "Receive terminal output from the pane host")
        .with_keywords(&["guest", "pairing", "relay", "remote pane", "route"]),
    row(REMOTE_HOSTS, Some("SSH"), "SSH agent", "Where ssh finds keys for ssh:// hosts"),
    row(REMOTE_HOSTS, Some("SSH"), "Agent socket", "The path to a custom agent's socket"),
    row(REMOTE_HOSTS, Some("SSH"), "Agent status", "Whether the agent answers, and with how many keys"),
    row(DEVELOPER, Some("Developer"), "Developer Mode", "Expose settings for development and debugging"),
    row(DEVELOPER, Some("Rex Installation"), "Rex CLI", "The rex binary this app runs, with its details"),
    row(DEVELOPER, Some("Rex Installation"), "Binary", "The path of the rex binary, with Copy"),
    row(DEVELOPER, Some("Rex Installation"), "Version", "The rex binary's version, with Copy"),
    row(DEVELOPER, Some("Rex Installation"), "API", "The rex binary's API revision, with Copy"),
    row(DEVELOPER, Some("Local API"), "Local API URL", "The local socket endpoint Rex listens on, with Copy"),
    row(
        DEVELOPER,
        Some("Web Client Origins"),
        "Web Client Origins",
        "Browser origins allowed to stream from Rex; not on Linux yet",
    ),
    row(
        DEVELOPER,
        Some("Experimental Features"),
        "Terminal anchoring",
        "Pin terminal text to the top of each pane, or to the bottom",
    ),
    row(
        DEVELOPER,
        Some("Experimental Features"),
        "New quick switcher",
        "One list of every session, block and reporting process",
    ),
    row(SHORTCUTS, Some("Global"), "Toggle Visibility", "Desktop shortcut to show or hide the last workspace"),
    row(
        INTEGRATIONS,
        Some("Coding Agents"),
        "Integrate with available agents",
        "Install a Rex skill and session hooks for supported agents",
    ),
    row(INTEGRATIONS, Some("Coding Agents"), "Details", "Each agent's status, with Refresh"),
    row(
        INTEGRATIONS,
        Some("Agent Behavior"),
        "Let agents name sessions",
        "Agents label the session after the task they're working on",
    ),
];

/// The rows every one of the four status pages has, in order.
const EVENT_ROWS: &[(&str, &str)] = &[
    ("Enable status", "Whether this status raises alerts at all"),
    ("Show activity in tabs", "Mark the tab of a program reporting this status"),
    ("Show system notifications", "Send a desktop notification for this status"),
    ("Badge Dock icon", "Count unseen tabs with this status toward the launcher badge"),
    ("Play sound", "A sound when a program reports this status"),
    ("Sound", "Which sound this status plays"),
];

/// A result: a row, the page it is on, and the words the results page shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub section: Section,
    pub page: Page,
    pub crumb: Option<&'static str>,
    pub title: String,
    pub detail: String,
    /// Keep the boundaries between alternatives: copy mode also uses spaces within a chord.
    pub bindings: Vec<String>,
    keywords: &'static [&'static str],
    /// The label of the row on `page` that choosing this result marks.
    pub mark: String,
}

impl Hit {
    /// The trail before the title: the page's name, then the sub-page or
    /// section the row sits under.
    pub fn breadcrumb(&self) -> String {
        match self.crumb {
            Some(crumb) => format!("{} › {crumb}", self.page.title()),
            None => self.page.title().to_owned(),
        }
    }
}

/// Every row search can find with the shortcuts `entries` holds.
pub fn all_hits(entries: &[ShortcutEntry]) -> Vec<Hit> {
    let mut out = Vec::with_capacity(ROWS.len() + entries.len() + 96);
    out.extend(ROWS.iter().map(|r| Hit {
        section: r.page.parent_section(),
        page: r.page,
        crumb: r.crumb,
        title: r.title.to_owned(),
        detail: r.detail.to_owned(),
        bindings: Vec::new(),
        keywords: r.keywords,
        mark: r.mark.to_owned(),
    }));
    for kind in ActivityKind::ALL {
        // The status's own row on Notifications opens its page, whose first
        // row is the one this result marks.
        out.push(Hit {
            section: Section::Notifications,
            page: Page::NotificationEvent(kind),
            crumb: Some(kind.label()),
            title: format!("{} alerts", kind.label()),
            detail: format!("How a program that {} is shown, and what it plays", kind_description(kind)),
            bindings: Vec::new(),
            keywords: &[],
            mark: "Enable status".to_owned(),
        });
        for &(title, detail) in EVENT_ROWS {
            out.push(Hit {
                section: Section::Notifications,
                page: Page::NotificationEvent(kind),
                crumb: None,
                title: title.to_owned(),
                detail: detail.to_owned(),
                bindings: Vec::new(),
                keywords: &[],
                mark: title.to_owned(),
            });
        }
    }
    out.extend(shortcut_hits(entries));
    out.extend(copy_mode_hits());
    out
}

/// The Shortcuts page's rows: every action the registry gives a shortcut ID,
/// under the name the palette uses, in its group.
fn shortcut_hits(entries: &[ShortcutEntry]) -> Vec<Hit> {
    entries
        .iter()
        .map(|entry| {
            // A row naming one value of its action's argument reads as the
            // page draws it, `index: 2`.
            let title = match crate::commands::split_shortcut_id(&entry.id) {
                (_, Some(value)) => {
                    format!("{}: {value}", crate::commands::shortcut_argument(&entry.id).unwrap_or("value"))
                }
                _ => entry.label().to_owned(),
            };
            let bindings: Vec<_> = entry
                .effective_keys()
                .into_iter()
                .map(|k| crate::keybind::Chord::parse(k).map_or_else(|| k.to_owned(), |c| c.to_string()))
                .collect();
            let detail = if bindings.is_empty() {
                if crate::commands::shortcut_argument(&entry.id).is_some() {
                    "Bound by an argument, from your configuration file".to_owned()
                } else {
                    "No key recorded".to_owned()
                }
            } else {
                bindings.join(" ")
            };
            Hit {
                section: Section::Shortcuts,
                page: SHORTCUTS,
                crumb: Some(entry.group),
                title,
                detail,
                bindings,
                keywords: &[],
                mark: shortcut_mark(entry),
            }
        })
        .collect()
}

pub(super) fn shortcut_mark(entry: &ShortcutEntry) -> String {
    format!("shortcut:{}", entry.id)
}

pub(super) fn copy_mode_mark(title: &str, argument: Option<&str>) -> String {
    format!("copy-mode:{title}:{}", argument.unwrap_or_default())
}

/// Copy mode's own keys, which its handler declares rather than the registry.
fn copy_mode_hits() -> Vec<Hit> {
    crate::copy_keys::rows()
        .into_iter()
        .map(|row| Hit {
            section: Section::Shortcuts,
            page: SHORTCUTS,
            crumb: Some("copy mode"),
            title: row.argument.clone().unwrap_or_else(|| row.title.to_owned()),
            detail: row.keys.join(" "),
            bindings: row.keys.iter().map(|key| crate::keycaps::spaced_chord(key)).collect(),
            keywords: &[],
            mark: copy_mode_mark(row.title, row.argument.as_deref()),
        })
        .collect()
}

const fn kind_description(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Working => "is busy or reports progress",
        ActivityKind::Blocked => "needs you to respond",
        ActivityKind::Error => "reports that something went wrong",
        ActivityKind::Done => "finishes a task",
    }
}

/// Where a query matched a row. Better matches sort first; a match in the
/// title always beats one in the description.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    /// The whole title.
    TitleExact,
    /// The title starts with the query.
    TitlePrefix,
    /// A word in the title starts with the query.
    TitleWordStart,
    /// The query is inside the title, in the middle of a word.
    TitleContains,
    /// A word in the description starts with the query.
    DetailWordStart,
    /// The query is inside the description, in the middle of a word.
    DetailContains,
}

/// How well `title` and `detail` match `query`, or `None` when neither holds
/// it. Only contiguous text matches: a query whose letters are scattered over
/// a description is not a match, which keeps "font" away from
/// "Notification position".
pub fn score(query: &str, title: &str, detail: &str) -> Option<Rank> {
    let query = normalize(query);
    if query.is_empty() {
        return None;
    }
    let title = normalize(title);
    if title == query {
        return Some(Rank::TitleExact);
    }
    if title.starts_with(&query) {
        return Some(Rank::TitlePrefix);
    }
    if starts_a_word(&title, &query) {
        return Some(Rank::TitleWordStart);
    }
    if title.contains(&query) {
        return Some(Rank::TitleContains);
    }
    let detail = normalize(detail);
    if starts_a_word(&detail, &query) {
        return Some(Rank::DetailWordStart);
    }
    if detail.contains(&query) {
        return Some(Rank::DetailContains);
    }
    None
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Whether `needle` appears in `haystack` at the start of one of its words.
fn starts_a_word(haystack: &str, needle: &str) -> bool {
    haystack
        .match_indices(needle)
        .any(|(at, _)| at == 0 || haystack[..at].chars().next_back().is_some_and(|c| !c.is_alphanumeric()))
}

/// How a row matches the section it sits under, such as "Typography" for the
/// font rows: below anything in the row's own words.
fn section_match(query: &str, crumb: Option<&'static str>) -> Option<Rank> {
    score(query, crumb?, "").map(|_| Rank::DetailContains)
}

/// The rows matching `query`, best first, narrowed to `filter`'s page when
/// one is set. Ties keep the pages' own order, so a page's rows stay
/// together.
pub fn results(query: &str, entries: &[ShortcutEntry], filter: Option<Section>) -> Vec<Hit> {
    let mut ranked: Vec<(Rank, usize, Hit)> = Vec::new();
    let normalized = normalize(query);
    let chord = normalized.replace(' ', "+");
    let quick_window = normalized
        .strip_prefix("quick terminal window ")
        .or_else(|| normalized.strip_prefix("quick terminal ").filter(|term| !"window".starts_with(term)));
    for (index, mut hit) in all_hits(entries).into_iter().enumerate() {
        if filter.is_some_and(|section| hit.section != section) {
            continue;
        }
        // Short labels such as Width also need to match a search for Quick Terminal width.
        let query = if hit.crumb == Some("Quick Terminal Window") { quick_window.unwrap_or(query) } else { query };
        let rank = score(query, &hit.title, &hit.detail)
            .or_else(|| hit.bindings.iter().filter_map(|key| score(query, "", key)).min())
            .or_else(|| hit.keywords.iter().filter_map(|label| score(query, "", label)).min())
            .or_else(|| section_match(query, hit.crumb));
        if let Some(rank) = rank {
            // The preview may only fit the first few bindings. Promote an exact
            // match in this result, keeping all other keys in their saved order.
            if let Some(index) = hit.bindings.iter().position(|key| key.eq_ignore_ascii_case(&chord)) {
                hit.bindings[..=index].rotate_right(1);
            }
            ranked.push((rank, index, hit));
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, _, hit)| hit).collect()
}

/// How many rows each page would find, for the sidebar to dim the pages a
/// query leaves empty.
pub fn page_counts(query: &str, entries: &[ShortcutEntry], downloads: bool) -> BTreeMap<Section, usize> {
    let mut counts = BTreeMap::new();
    for hit in results(query, entries, None) {
        if !downloads && matches!(hit.mark.as_str(), DOWNLOADS | INSTALLS) {
            continue;
        }
        *counts.entry(hit.section).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::default_shortcuts;

    fn titles(query: &str) -> Vec<String> {
        results(query, &default_shortcuts(), None).into_iter().map(|h| h.title).collect()
    }

    #[test]
    fn exact_chord_leads_only_the_matching_preview() {
        let mut entries = default_shortcuts();
        let keys = ["Ctrl+Alt+Shift+F10", "Ctrl+Alt+Shift+F11", "Ctrl+Alt+Shift+F12", "Ctrl+Alt+Shift+F9"];
        entries.iter_mut().find(|e| e.id == "tab.prev").unwrap().custom_keys = Some(keys.map(String::from).into());
        let preview = |query| {
            results(query, &entries, None).into_iter().find(|hit| hit.title == "Show Previous Tab").unwrap().bindings
        };
        assert_eq!(preview("ctrl+alt+shift+f9"), [keys[3], keys[0], keys[1], keys[2]]);
        assert_eq!(preview("Ctrl+Alt+Shift+F1"), keys);
        assert_eq!(preview("Show Previous Tab"), keys);
    }

    #[test]
    fn copy_mode_search_accepts_chords_and_spaced_keys() {
        for query in ["ctrl c", "ctrl+c"] {
            assert!(titles(query).iter().any(|title| title == "Exit Copy Mode"), "{query}");
        }
    }

    #[test]
    fn exact_matches_beat_prefixes_which_beat_the_rest_of_the_title() {
        assert_eq!(score("dark mode", "Dark Mode", ""), Some(Rank::TitleExact));
        assert_eq!(score("dark", "Dark Mode", ""), Some(Rank::TitlePrefix));
        assert_eq!(score("mode", "Dark Mode", ""), Some(Rank::TitleWordStart));
        assert_eq!(score("ark", "Dark Mode", ""), Some(Rank::TitleContains));
        assert_eq!(score("troff", "Dark Mode", ""), None);
    }

    #[test]
    fn a_title_match_beats_a_match_in_the_description() {
        let title = score("pane", "Pane style", "");
        let detail = score("pane", "Minimum size", "The space between a pane's edges and its text");
        assert_eq!(title, Some(Rank::TitlePrefix));
        assert_eq!(detail, Some(Rank::DetailWordStart));
        assert!(title < detail);
        assert_eq!(
            score("tween", "Minimum size", "The space between a pane's edges and its text"),
            Some(Rank::DetailContains)
        );
    }

    #[test]
    fn a_scattered_match_in_a_description_is_not_a_result() {
        // Every letter of "font" is in "Notification position"'s description,
        // in order, and none of them runs together.
        assert_eq!(score("font", "Notification position", "Where in-app notifications appear in the window"), None);
        assert_eq!(
            score("font", "Fade panes for inactive windows", "Fade the panes of a window that isn't in front"),
            None
        );
        let found = titles("font");
        assert!(!found.iter().any(|t| t == "Notification position"), "{found:?}");
        assert!(!found.iter().any(|t| t == "Fade panes for inactive windows"), "{found:?}");
    }

    #[test]
    fn the_font_rows_come_first_for_font() {
        let found = titles("font");
        assert_eq!(found.iter().take(3).cloned().collect::<Vec<_>>(), ["Font style", "Font size", "Font weight"]);
        assert!(found.iter().any(|t| t == "Terminal font"), "{found:?}");
        assert!(found.iter().any(|t| t == "Fallback fonts"), "{found:?}");
        assert!(!found.iter().any(|t| t == "Line height"), "line height has no font in it: {found:?}");
    }

    #[test]
    fn a_section_finds_the_rows_under_it() {
        let found = titles("typography");
        assert!(found.iter().any(|t| t == "Font size"), "{found:?}");
        assert!(found.iter().all(|t| !t.contains("Notification")), "{found:?}");
    }

    #[test]
    fn searching_for_automatic_updates_marks_the_app_version_switch() {
        let entries = default_shortcuts();
        for query in ["check for updates", "automatic updates"] {
            let hits = results(query, &entries, Some(Section::General));
            let hit = hits.first().expect("the automatic update checks switch");
            assert_eq!(hit.page, GENERAL);
            assert_eq!(hit.breadcrumb(), "General › App Version");
            assert_eq!(hit.mark, "Check for updates automatically");
        }
    }

    #[test]
    fn label_search_describes_shared_label_and_marks_the_general_field() {
        let hits = results("Label", &default_shortcuts(), None);
        let hit = hits.iter().find(|hit| hit.page == GENERAL && hit.title == "Label").expect("the Label setting");
        assert_eq!(hit.breadcrumb(), "General › Client Info");
        assert_eq!(hit.mark, "Label");
        assert_eq!(hit.detail, "The name other Rex apps see for this one");
    }

    #[test]
    fn setting_descriptions_name_the_app_the_way_its_windows_do() {
        for row in ROWS {
            assert!(!row.detail.contains("rex-gui"), "{}: {}", row.title, row.detail);
        }
    }

    #[test]
    fn searching_for_monochrome_icons_finds_tab_icon_color_help() {
        let hits = results("monochrome icons", &default_shortcuts(), None);
        let hit = hits.iter().find(|hit| hit.mark == "Use color for tab icons").expect("the color setting");
        assert_eq!(hit.page, Page::Tabs);
        assert_eq!(hit.breadcrumb(), "Tabs › Tab icons");
        assert_eq!(hit.detail, TAB_ICON_COLOR_HELP);
    }

    #[test]
    fn searching_for_tab_icon_color_options_finds_the_setting() {
        let entries = default_shortcuts();
        for query in TabIconColor::ALL.iter().map(|option| option.label()).chain(["active tabs"]) {
            let hits = results(query, &entries, None);
            let hit = hits.iter().find(|hit| hit.mark == "Use color for tab icons").unwrap_or_else(|| {
                panic!("no tab icon color setting for {query:?}");
            });
            assert_eq!(hit.page, Page::Tabs);
            assert_eq!(hit.detail, TAB_ICON_COLOR_HELP);
        }
    }

    #[test]
    fn generated_titles_search_opens_the_terminal_titles_section() {
        let entries = default_shortcuts();
        let found = results("prefer generated", &entries, None);
        let hit = found.first().expect("the setting");
        assert_eq!(hit.page, TERMINAL);
        assert_eq!(hit.breadcrumb(), "Terminal › Titles");
        assert_eq!(hit.mark, "Prefer generated titles");
    }

    #[test]
    fn searching_for_the_installed_version_marks_running() {
        let entries = default_shortcuts();
        for query in ["running", "installed", "server version"] {
            let hits = results(query, &entries, Some(Section::Server));
            assert_eq!(hits.len(), 1, "{query}");
            assert_eq!(hits[0].title, "Running");
            assert_eq!(hits[0].mark, "Running");
            assert_eq!(hits[0].breadcrumb(), "Server › Server Version");
        }
    }

    #[test]
    fn cursor_effect_names_lead_to_the_shader_picker() {
        let entries = default_shortcuts();
        for shader in crate::settings::CursorShader::ALL {
            let hits = results(shader.label(), &entries, Some(Section::Terminal));
            let hit = hits.first().expect("the cursor shader picker");
            assert_eq!(hit.mark, "Shader");
            assert_eq!(hit.breadcrumb(), "Terminal › Cursor");
        }
    }

    #[test]
    fn searching_for_smooth_scrolling_opens_the_terminal_scrolling_control() {
        let entries = default_shortcuts();
        let hits = results("smooth scrolling", &entries, None);
        let hit = hits.first().expect("the scrolling switch");
        assert_eq!(hit.page, TERMINAL);
        assert_eq!(hit.breadcrumb(), "Terminal › Scrolling");
        assert_eq!(hit.mark, "Smooth scrolling");
        assert!(results("terminal history", &entries, Some(Section::Terminal)).iter().any(|h| h == hit));
    }

    #[test]
    fn paste_guard_search_finds_the_terminal_switch() {
        let entries = default_shortcuts();
        for query in ["multi-line paste", "multiline", "control characters", "bracketed paste"] {
            let hits = results(query, &entries, None);
            assert!(hits.iter().any(|h| h.page == TERMINAL && h.mark == "Confirm multi-line paste"), "{query}");
        }
    }

    #[test]
    fn searching_for_smooth_resizing_opens_the_terminal_resizing_control() {
        let entries = default_shortcuts();
        let hits = results("smooth terminal resizing", &entries, None);
        let hit = hits.first().expect("the resizing switch");
        assert_eq!(hit.page, TERMINAL);
        assert_eq!(hit.breadcrumb(), "Terminal › Resizing");
        assert_eq!(hit.mark, "Smooth terminal resizing");
        assert!(results("reflow", &entries, Some(Section::Terminal)).iter().any(|h| h == hit));
    }

    #[test]
    fn searching_for_startup_command_finds_the_terminal_shell_control() {
        let entries = default_shortcuts();
        for query in ["startup command", "shell", "login shell"] {
            let found = results(query, &entries, None);
            assert!(found.iter().any(|hit| hit.page == TERMINAL && hit.mark == "Startup command"), "{query}");
        }
    }

    #[test]
    fn searching_for_default_folder_finds_the_terminal_new_sessions_control() {
        let entries = default_shortcuts();
        for query in ["default folder", "working directory", "cwd"] {
            let hits = results(query, &entries, None);
            let hit = hits.iter().find(|hit| hit.mark == "Default folder").expect(query);
            assert_eq!(hit.page, TERMINAL);
            assert_eq!(hit.breadcrumb(), "Terminal › New Sessions");
        }
    }

    #[test]
    fn searching_for_program_colors_finds_both_padding_controls() {
        let found = results("program colors", &default_shortcuts(), None);
        for label in ["Fill with program colors", "Include pane header"] {
            let hit = found.iter().find(|h| h.page == Page::Panes && h.title == label).unwrap();
            assert_eq!(hit.breadcrumb(), "Panes › Padding");
            assert_eq!(hit.mark, label);
        }
    }

    #[test]
    fn searching_for_badge_dock_icon_finds_the_global_and_four_status_switches() {
        let entries = default_shortcuts();
        let expected: Vec<_> =
            [NOTIFICATIONS].into_iter().chain(ActivityKind::ALL.map(Page::NotificationEvent)).collect();
        for query in ["badge dock icon", "launcher badge"] {
            let hits = results(query, &entries, Some(Section::Notifications));
            let pages: Vec<_> = hits.iter().filter(|hit| hit.mark == "Badge Dock icon").map(|hit| hit.page).collect();
            assert_eq!(pages, expected, "{query}");
        }
    }

    #[test]
    fn searching_for_selection_colors_marks_each_terminal_popup() {
        let entries = default_shortcuts();
        let labels = labels_on(TERMINAL);
        for (title, mark) in [("Selection foreground", "Foreground"), ("Selection background", "Background")] {
            let hits = results(title, &entries, Some(Section::Terminal));
            let hit = hits.first().expect("the selection color control");
            assert_eq!(hit.page, TERMINAL);
            assert_eq!(hit.title, title);
            assert_eq!(hit.breadcrumb(), "Terminal › Selection");
            assert_eq!(hit.mark, mark);
            assert_eq!(labels.iter().filter(|label| *label == mark).count(), 1);
        }
    }

    #[test]
    fn searching_for_iterm_finds_the_import_control() {
        let entries = default_shortcuts();
        let found = results("iterm", &entries, Some(Section::Themes));
        assert!(found.iter().any(|hit| hit.mark == "Import a Ghostty or iTerm theme file"));
    }

    #[test]
    fn extended_palette_search_finds_one_anchor_per_mode() {
        let entries = default_shortcuts();
        let hits = results("use extended theme palette", &entries, Some(Section::Themes));
        assert_eq!(hits.len(), 2);
        let labels = labels_on(THEMES);
        for (crumb, mark) in
            [("Light Mode", "Light Mode extended palette"), ("Dark Mode", "Dark Mode extended palette")]
        {
            let hit = hits.iter().find(|hit| hit.crumb == Some(crumb)).unwrap();
            assert_eq!(hit.page, THEMES);
            assert_eq!(hit.title, "Use extended theme palette");
            assert_eq!(hit.mark, mark);
            assert_eq!(labels.iter().filter(|label| *label == mark).count(), 1);
        }
    }

    #[test]
    fn tint_search_finds_the_appearance_switch_and_its_anchor() {
        let entries = default_shortcuts();
        for query in ["tint", "neutral", "chrome"] {
            let hit = results(query, &entries, None)
                .into_iter()
                .find(|hit| hit.page == INTERFACE && hit.title == "Tint with theme")
                .unwrap_or_else(|| panic!("{query} missed the tint switch"));
            assert_eq!(hit.mark, "Tint with theme");
            assert_eq!(hit.breadcrumb(), "Interface › Appearance");
        }
        assert!(labels_on(INTERFACE).iter().any(|label| label == "Tint with theme"));
    }

    #[test]
    fn a_shortcut_is_found_by_its_name_and_reads_its_group() {
        let entries = default_shortcuts();
        let found = results("Split Pane Right", &entries, None);
        let hit = found.first().expect("the action");
        assert_eq!(hit.title, "Split Pane Right");
        assert_eq!(hit.page, Page::Section(Section::Shortcuts));
        assert_eq!(hit.crumb, Some("Pane"));
        assert_eq!(hit.breadcrumb(), "Shortcuts › Pane");
        let entry = entries.iter().find(|entry| entry.label() == hit.title).expect("shortcut entry");
        assert_eq!(hit.mark, shortcut_mark(entry));
    }

    #[test]
    fn every_shortcut_row_is_a_result() {
        let entries = default_shortcuts();
        let hits = all_hits(&entries);
        for entry in &entries {
            let mark = shortcut_mark(entry);
            assert!(
                hits.iter().any(|h| h.page == Page::Section(Section::Shortcuts) && h.mark == mark),
                "{} has no result",
                entry.label()
            );
        }
    }

    #[test]
    fn the_filter_keeps_one_page() {
        let entries = default_shortcuts();
        let all = results("font", &entries, None);
        assert!(all.iter().any(|h| h.section == Section::Shortcuts), "shortcuts hold font actions");
        assert!(all.iter().any(|h| h.section == Section::Terminal));
        let only_terminal = results("font", &entries, Some(Section::Terminal));
        assert!(!only_terminal.is_empty());
        assert!(only_terminal.iter().all(|h| h.section == Section::Terminal));
        assert!(only_terminal.len() < all.len());
        let counts = page_counts("font", &entries, true);
        assert_eq!(counts.get(&Section::Terminal), Some(&only_terminal.len()));
        assert_eq!(counts.get(&Section::Interface), None);
    }

    #[test]
    fn the_queries_the_audit_named_find_their_rows() {
        let entries = default_shortcuts();
        let first = |query: &str| results(query, &entries, None).into_iter().next();
        assert_eq!(first("fade").map(|h| h.page), Some(Page::Panes));
        assert_eq!(first("tailscale").map(|h| h.section), Some(Section::Server));
        assert!(results("opacity", &entries, None).iter().any(|h| h.page == Page::Panes));
        assert!(results("origin", &entries, None).iter().any(|h| h.title == "Web Client Origins"));
        assert!(
            results("working", &entries, None).iter().any(|h| h.page == Page::NotificationEvent(ActivityKind::Working))
        );
        assert!(results("osc 9", &entries, None).iter().any(|h| h.section == Section::Notifications));
        assert!(results("reopen", &entries, None).iter().any(|h| h.section == Section::General));
        for (query, title) in [
            ("focus follows", "Focus follows mouse"),
            ("autobalance", "Autobalance splits"),
            ("sidebar text", "Sidebar text size"),
            ("toggle the sidebar", "Use a gesture to toggle the sidebar"),
            ("trackpad", "Use trackpad gestures"),
            ("vim", "Vim motions in list search fields"),
            ("inactive windows", "Fade panes for inactive windows"),
            ("content opacity", "Content opacity"),
            ("surface opacity", "Surface opacity"),
            ("blink interval", "Blink interval"),
            ("recently used", "Show recently used paths"),
            ("animate blocked", "Animate blocked tabs"),
            ("quick switcher", "New quick switcher"),
            ("font size", "Font size"),
            ("line height", "Line height"),
            ("fallback fonts", "Fallback fonts"),
            ("font style", "Font style"),
            ("links that open apps", "Links that open apps"),
            ("trusted links", "Trusted links"),
            ("link handling", "Link handling"),
        ] {
            assert_eq!(first(query).map(|h| h.title), Some(title.to_owned()), "{query} missed {title}");
        }
        assert!(results("ssh", &entries, None).iter().any(|h| h.section == Section::RemoteHosts));
        // The trusted links have no row of their own while there are none, so
        // the result marks the policy above them, which is always drawn.
        let trusted = first("trusted links").unwrap();
        assert_eq!((trusted.page, trusted.mark.as_str()), (TERMINAL, "Links that open apps"));
        for removed in ["glass style", "option key", "update channel", "quick look"] {
            assert!(results(removed, &entries, None).is_empty(), "removed macOS item {removed} appeared in search");
        }
        for query in ["below", "right side"] {
            assert!(
                results(query, &entries, None).iter().any(|h| h.title == "Toolbar layout"),
                "{query} missed the layout"
            );
        }
        assert!(results("   ", &entries, None).is_empty());
    }

    #[test]
    fn searching_for_minimized_floating_windows_opens_the_setting_on_panes() {
        let hits = results("minimized floating windows", &default_shortcuts(), None);
        let hit = hits.first().expect("the corner setting");
        assert_eq!(hit.section, Section::Interface);
        assert_eq!(hit.page, Page::Panes);
        assert_eq!(hit.breadcrumb(), "Panes › Floating Windows");
        assert_eq!(hit.title, "Minimized floating windows");
        assert_eq!(hit.mark, "Minimized floating windows");
    }

    #[test]
    fn searching_for_last_tab_closing_marks_the_interface_row() {
        let entries = default_shortcuts();
        for query in ["closing last tab", "keep session"] {
            let hits = results(query, &entries, Some(Section::Interface));
            let hit = hits.first().expect("the last-tab setting");
            assert_eq!(hit.page, INTERFACE);
            assert_eq!(hit.breadcrumb(), "Interface › Closing tabs");
            assert_eq!(hit.mark, "Closing last tab");
        }
    }

    #[test]
    fn searching_for_closing_includes_customize_tabs() {
        let hits = results("closing", &default_shortcuts(), Some(Section::Interface));
        assert!(hits.iter().any(|hit| hit.page == INTERFACE && hit.mark == "Customize tabs"));
    }

    #[test]
    fn an_empty_query_finds_nothing() {
        let entries = default_shortcuts();
        assert!(results("   ", &entries, None).is_empty());
        assert!(page_counts("", &entries, true).is_empty());
    }

    /// Rows whose label the page builds when it draws: a status's name and the
    /// Tailscale row's two names, which the source spells inside an `if`.
    const LABELLED_AT_RENDER: &[(Page, &str)] = &[(SERVER, "Tailscale"), (SERVER, "Signed in to Tailscale")];

    #[test]
    fn a_choice_marks_a_row_its_page_draws() {
        let entries = default_shortcuts();
        let mut missing = Vec::new();
        // Reading a page scans its source and, for Shortcuts, rebuilds the keymap.
        for hits in all_hits(&entries).chunk_by(|a, b| a.page == b.page) {
            let labels = labels_on(hits[0].page);
            for hit in hits {
                if !labels.is_empty()
                    && !labels.contains(&hit.mark)
                    && !LABELLED_AT_RENDER.contains(&(hit.page, hit.mark.as_str()))
                {
                    missing.push(format!("{:?} offers {:?}, which its page doesn't draw", hit.page, hit.mark));
                }
            }
        }
        assert!(missing.is_empty(), "{}", missing.join("\n"));
    }

    /// The row labels each page's source draws through the marked helpers, and
    /// the source of every page, keyed by the page it draws.
    fn page_sources() -> Vec<(&'static str, &'static str, &'static [Page])> {
        const ALL_KINDS: [Page; 4] = [
            Page::NotificationEvent(ActivityKind::Working),
            Page::NotificationEvent(ActivityKind::Blocked),
            Page::NotificationEvent(ActivityKind::Error),
            Page::NotificationEvent(ActivityKind::Done),
        ];
        vec![
            ("interface_page.rs", "render_interface_page", &[INTERFACE]),
            ("interface_page.rs", "quick_terminal_sections", &[INTERFACE]),
            ("tabs_page.rs", "render_tabs_subpage", &[Page::Tabs]),
            ("panes_page.rs", "render_panes_subpage", &[Page::Panes]),
            ("themes_page.rs", "render_themes_page", &[THEMES]),
            ("terminal_page.rs", "render_terminal_page", &[TERMINAL]),
            ("terminal_page.rs", "startup_command_section", &[TERMINAL]),
            ("terminal_page.rs", "new_sessions_section", &[TERMINAL]),
            ("advanced_font_page.rs", "render_advanced_font_subpage", &[Page::AdvancedFont]),
            ("advanced_font_page.rs", "text_style_rows", &[Page::AdvancedFont]),
            ("pages_more.rs", "padding_section", &[Page::Panes]),
            ("pages_more.rs", "inactive_window_row", &[Page::Panes]),
            ("pages_more.rs", "blink_interval_row", &[TERMINAL]),
            ("pages_more.rs", "selection_and_paths_sections", &[TERMINAL]),
            ("pages_more.rs", "animate_blocked_row", &[NOTIFICATIONS]),
            ("shortcuts_page.rs", "render_shortcuts_page", &[SHORTCUTS]),
            ("integrations_page.rs", "render_integrations_page", &[INTEGRATIONS]),
            ("notifications_page.rs", "render_notifications_page", &[NOTIFICATIONS]),
            ("notifications_page.rs", "render_notification_event_subpage", &ALL_KINDS),
            ("remote_hosts_page.rs", "render_home_sync_card", &[REMOTE_HOSTS]),
            ("remote_hosts_page.rs", "render_remote_hosts_page", &[REMOTE_HOSTS]),
            ("remote_hosts_page.rs", "render_this_computer_permissions", &[REMOTE_HOSTS]),
            ("remote_hosts_page.rs", "direct_panes_row", &[REMOTE_HOSTS]),
            ("remote_hosts_page.rs", "render_ssh_card", &[REMOTE_HOSTS]),
            ("developer_page.rs", "render_developer_page", &[DEVELOPER]),
            ("server_page.rs", "render_server_page", &[SERVER]),
            ("general_page.rs", "render_general_page", &[GENERAL]),
        ]
    }

    #[test]
    fn quick_terminal_search_marks_only_visible_rows_and_identifies_disabled_controls() {
        let hits = results("Quick Terminal", &default_shortcuts(), Some(Section::Interface));
        let rows: Vec<_> = hits.iter().map(|hit| hit.title.as_str()).collect();
        assert_eq!(
            rows,
            [
                "Shortcut",
                "Host",
                "Close when focus is lost",
                "Open on",
                "Toolbar",
                "Pin to",
                "Width",
                "Height",
                "Hide during screen sharing",
                "Style",
                "Pane style",
                "Transparency"
            ]
        );
        let shortcut = results("global shortcut", &default_shortcuts(), Some(Section::Interface));
        assert!(shortcut.iter().any(|hit| hit.title == "Shortcut" && hit.crumb == Some("Quick Terminal")));
        assert_eq!(super::super::kit::disabled_subtitle(None), "Not on Linux yet");
        let body = function_body("interface_page.rs", "quick_terminal_sections");
        let disabled: Vec<_> = body.split(".disabled_row(").skip(1).filter_map(first_literal).collect();
        let labels = labels_on(INTERFACE);
        for hit in &hits {
            let unavailable = hit.title == "Hide during screen sharing";
            assert_eq!(disabled.contains(&hit.mark), unavailable, "{}", hit.title);
            assert_eq!(hit.detail.contains("Not on Linux yet"), unavailable, "{}", hit.title);
            assert_eq!(labels.iter().filter(|label| **label == hit.mark).count(), 1);
        }
        for title in ["Width", "Height", "Toolbar"] {
            let matches = results(&format!("quick terminal {title}"), &default_shortcuts(), None);
            assert_eq!(matches[0].title, title);
            assert_eq!(matches[0].crumb, Some("Quick Terminal Window"));
        }
    }

    #[test]
    fn quick_terminal_placement_search_names_the_choices_and_platform_limit() {
        for (query, mark) in [("primary display", "Open on"), ("monitor", "Open on"), ("right edge", "Pin to")] {
            let hits = results(query, &default_shortcuts(), Some(Section::Interface));
            let hit = hits.iter().find(|hit| hit.mark == mark).unwrap();
            assert_eq!(hit.crumb, Some("Quick Terminal Window"));
            assert!(hit.detail.contains("X11 only"));
        }
    }

    #[test]
    fn quick_terminal_host_caption_explains_offline_fallback() {
        let body = function_body("interface_page.rs", "quick_terminal_sections");
        let host = body
            .split(".row(")
            .skip(1)
            .find(|row| first_literal(row).as_deref() == Some("Host"))
            .expect("the Quick Terminal Host row");
        assert_eq!(host.split(',').nth(1).map(str::trim), Some(r#"Some("Falls back to This Computer when offline.")"#));
    }

    #[test]
    fn every_rendered_row_is_indexed() {
        let entries = default_shortcuts();
        let hits = all_hits(&entries);
        let mut drawn = 0;
        for (file, function, pages) in page_sources() {
            let labels = drawn_labels(file, function);
            if labels.is_empty() {
                // Only the Shortcuts page draws every row it lists from data.
                assert_eq!(pages, &[SHORTCUTS], "{file}:{function} draws no rows this test reads");
                continue;
            }
            for label in labels {
                drawn += 1;
                for page in pages {
                    // Installed is supplemental and not always drawn; search marks Running instead.
                    if *page == SERVER && label == "Installed" {
                        continue;
                    }
                    assert!(
                        hits.iter().any(|h| h.page == *page && h.mark == label),
                        "{file}:{function} draws {label:?} on {page:?}, which search has no entry for"
                    );
                }
            }
        }
        // The reader above finds rows through the pages' call syntax. If a
        // refactor hides them from it, this test passes while checking
        // nothing, so hold it to the rows the pages draw today.
        assert!(drawn >= 100, "only {drawn} rows were read from the pages");
    }

    #[test]
    fn pages_draw_no_rows_without_the_marked_helpers() {
        for (file, function, _) in page_sources() {
            let body = function_body(file, function);
            for (at, line) in body.lines().enumerate() {
                for raw in ["kit::row(", "kit::row_with_leading(", "kit::disabled_row(", "kit::disclosure_row("] {
                    assert!(!line.contains(raw), "{file}:{function}:{} draws {raw} instead", at + 1);
                }
            }
        }
    }

    /// The row labels `page` draws, from the sources of its renderers.
    fn labels_on(page: Page) -> Vec<String> {
        let mut out = Vec::new();
        if page == SHORTCUTS {
            // Shortcuts mixes literal row labels with rows drawn from keymap data.
            out.extend(default_shortcuts().iter().map(shortcut_mark));
            out.extend(crate::copy_keys::rows().into_iter().map(|r| copy_mode_mark(r.title, r.argument.as_deref())));
        }
        for (file, function, pages) in page_sources() {
            if pages.contains(&page) {
                out.extend(drawn_labels(file, function));
            }
        }
        out
    }

    fn read_page(file: &str) -> &'static str {
        match file {
            "interface_page.rs" => include_str!("interface_page.rs"),
            "tabs_page.rs" => include_str!("tabs_page.rs"),
            "panes_page.rs" => include_str!("panes_page.rs"),
            "themes_page.rs" => include_str!("themes_page.rs"),
            "terminal_page.rs" => include_str!("terminal_page.rs"),
            "advanced_font_page.rs" => include_str!("advanced_font_page.rs"),
            "pages_more.rs" => include_str!("pages_more.rs"),
            "shortcuts_page.rs" => include_str!("shortcuts_page.rs"),
            "integrations_page.rs" => include_str!("integrations_page.rs"),
            "notifications_page.rs" => include_str!("notifications_page.rs"),
            "remote_hosts_page.rs" => include_str!("remote_hosts_page.rs"),
            "developer_page.rs" => include_str!("developer_page.rs"),
            "server_page.rs" => include_str!("server_page.rs"),
            "general_page.rs" => include_str!("general_page.rs"),
            other => panic!("no source for {other}"),
        }
    }

    /// One function's source: from its signature to the next one at the same
    /// indentation.
    fn function_body(file: &str, function: &str) -> &'static str {
        let source = read_page(file);
        let signature = format!("    fn {function}(");
        let start = source
            .find(&signature)
            .or_else(|| source.find(&format!("    pub fn {function}(")))
            .unwrap_or_else(|| panic!("{file} has no {function}"));
        let rest = &source[start + 1..];
        let end = rest
            .match_indices("\n    fn ")
            .chain(rest.match_indices("\n    pub fn "))
            .map(|(at, _)| at)
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    /// Every label the function passes to the marked row helpers, in order.
    fn drawn_labels(file: &str, function: &str) -> Vec<String> {
        let body = function_body(file, function);
        let mut labels = Vec::new();
        // The call's own name, so a call split across lines after `self` or
        // `win` still counts.
        for open in [
            ".row(",
            ".row_with_search_mark(",
            ".marked(",
            ".row_with_leading(",
            ".disclosure_row(",
            ".disabled_row(",
            ".control_cell(",
            "switch_row(",
            "copy_row(",
        ] {
            let mut rest = body;
            while let Some(at) = rest.find(open) {
                rest = &rest[at + open.len()..];
                if let Some(label) = first_literal(rest) {
                    labels.push(label);
                }
            }
        }
        labels
    }

    /// The label at the start of a call's arguments, which `text` holds just
    /// past its opening parenthesis. A label built from a value, such as a
    /// shortcut's name, has none.
    fn first_literal(text: &str) -> Option<String> {
        let text = text.trim_start();
        let text = text.strip_prefix("self,").map_or(text, str::trim_start);
        let text = text.strip_prefix('"')?;
        let end = text.find('"')?;
        Some(text[..end].to_owned())
    }
}
