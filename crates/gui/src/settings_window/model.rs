//! Pure state, navigation history, and JSON helpers for the Settings
//! window. Kept GPUI-free so every invariant can be tested
//! without a windowing backend.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, SystemTime},
};

use rex_core::{
    control::{self, API_MIN_REVISION, API_REVISION, ProbeError},
    server,
    session::{DeviceId, PairingStatus},
    ssh::{SshError, SshProblem},
};

use super::server_binary::InstalledBinary;
pub use crate::settings::{
    ActivityKind, AnimationStyle, BlinkSpeed, ColorScheme, CustomSchemes, DEFAULT_ORIGIN, HeaderMode, LinkHandling,
    NotificationPosition, PaneStyle, SoundChoice, TerminalCursorStyle,
};
use crate::{
    server_start,
    theme::Theme,
    themes::{self, MAX_THEME_FILE_BYTES, read_theme_file},
};

/// Top-level categories shown in the Settings sidebar, in the Mac app's five groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Server,
    General,
    Interface,
    Themes,
    Terminal,
    Shortcuts,
    Integrations,
    Notifications,
    RemoteHosts,
    Developer,
}

impl Section {
    pub const ALL: [Self; 10] = [
        Self::Server,
        Self::General,
        Self::RemoteHosts,
        Self::Interface,
        Self::Themes,
        Self::Terminal,
        Self::Shortcuts,
        Self::Integrations,
        Self::Notifications,
        Self::Developer,
    ];

    pub const fn group(self) -> u8 {
        match self {
            Self::Server => 0,
            Self::General | Self::RemoteHosts => 1,
            Self::Interface | Self::Themes => 2,
            Self::Terminal | Self::Shortcuts | Self::Integrations | Self::Notifications => 3,
            Self::Developer => 4,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Server => "Server",
            Self::General => "General",
            Self::Interface => "Interface",
            Self::Themes => "Themes",
            Self::Terminal => "Terminal",
            Self::Shortcuts => "Shortcuts",
            Self::Integrations => "Integrations",
            Self::Notifications => "Notifications",
            Self::RemoteHosts => "Remote Hosts",
            Self::Developer => "Developer",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::General => "general",
            Self::Interface => "interface",
            Self::Themes => "themes",
            Self::Terminal => "terminal",
            Self::Shortcuts => "shortcuts",
            Self::Integrations => "integrations",
            Self::Notifications => "notifications",
            Self::RemoteHosts => "remote-hosts",
            Self::Developer => "developer",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let norm = s.trim().to_ascii_lowercase().replace('_', "-");
        Self::ALL.into_iter().find(|sec| sec.slug() == norm || sec.label().to_ascii_lowercase() == norm)
    }

    pub const fn icon_bg(self) -> u32 {
        match self {
            Self::Server => 0xe05d44,
            Self::General => 0x3b82f6,
            Self::Interface => 0x3b4252,
            Self::Themes => 0x0a84ff,
            Self::Terminal => 0x192718,
            Self::Shortcuts => 0x5c6370,
            Self::Integrations => 0x9b59b6,
            Self::Notifications => 0xff5b32,
            Self::RemoteHosts => 0xaf52de,
            Self::Developer => 0x64748b,
        }
    }

    pub const fn glyph(self) -> crate::glyphs::Glyph {
        use crate::glyphs::Glyph;
        match self {
            Self::Server => Glyph::Server,
            Self::General => Glyph::Laptop,
            Self::Interface => Glyph::Window,
            Self::Themes => Glyph::Palette,
            Self::Terminal => Glyph::Terminal,
            Self::Shortcuts => Glyph::Command,
            Self::Integrations => Glyph::Plug,
            Self::Notifications => Glyph::Bell,
            Self::RemoteHosts => Glyph::Globe,
            Self::Developer => Glyph::Wrench,
        }
    }
}

/// Any top-level category page or pushed detail sub-page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Section(Section),
    Tabs,
    Panes,
    AdvancedFont,
    NotificationEvent(ActivityKind),
}

impl Page {
    pub const fn parent_section(self) -> Section {
        match self {
            Self::Section(s) => s,
            Self::Tabs | Self::Panes => Section::Interface,
            Self::AdvancedFont => Section::Terminal,
            Self::NotificationEvent(_) => Section::Notifications,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Section(s) => s.label(),
            Self::Tabs => "Tabs",
            Self::Panes => "Panes",
            Self::AdvancedFont => "Advanced Font Settings",
            Self::NotificationEvent(kind) => kind.label(),
        }
    }
}

/// Actions against the connected local server that require explicit confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerAction {
    Start,
    Stop,
    TailscaleEnable,
    TailscaleDisable,
    TailscaleSetLimitAccess { limit_to_account: bool },
    TailscaleLogin,
    TailscaleLogout,
    TailscaleRename,
}

/// Identity, change time and contents of a theme path at the moment it was
/// selected. The change time alone misses a second write inside one clock
/// tick of the filesystem's timestamps, so the contents are compared too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeFileVersion {
    device: u64,
    inode: u64,
    change_time: (i64, i64),
    regular: bool,
    contents: Option<u64>,
}

impl ThemeFileVersion {
    pub fn at(path: &Path) -> std::io::Result<Option<Self>> {
        match path.symlink_metadata() {
            Ok(m) => Ok(Some(Self {
                device: m.dev(),
                inode: m.ino(),
                change_time: (m.ctime(), m.ctime_nsec()),
                regular: m.is_file(),
                contents: m.is_file().then(|| fingerprint(path)).flatten(),
            })),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub fn matches_regular(self, path: &Path) -> bool {
        self.regular && Self::at(path).is_ok_and(|current| current == Some(self))
    }
}

/// A hash of a theme file's bytes. Theme files are a few kilobytes; anything
/// past the save limit is not a theme this window wrote, so it is left unhashed.
fn fingerprint(path: &Path) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    use std::io::Read;

    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(2 << 20).read_to_end(&mut bytes).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(hasher.finish())
}

/// Modal sheets presented over the Settings window.
///
/// Hosts are named by id: a background sync can reorder the list while a
/// sheet is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Modal {
    ThemeEditor,
    ImportTheme {
        requested: bool,
    },
    ConfirmDeleteTheme {
        name: String,
        version: ThemeFileVersion,
    },
    /// The remote host's form, `None` for a new host.
    Host {
        editing: Option<String>,
    },
    /// Confirmation dialog before pausing a remote host that currently has open windows.
    ConfirmPauseHost {
        id: String,
        active_windows: usize,
        started_via_cli: bool,
    },
    /// Confirmation dialog before removing a remote host.
    ConfirmRemoveHost {
        id: String,
    },
    /// Confirmation dialog before running a state-changing server RPC.
    ConfirmServer(ServerAction),
    /// Confirmation dialog before removing a paired device.
    ConfirmRemoveDevice {
        id: DeviceId,
        name: Option<String>,
        endpoint: String,
    },
    /// The QR code another device scans to reach this server.
    Pair,
    /// Confirmation before every recorded shortcut goes back to its default.
    ConfirmResetShortcuts,
    DefaultFolder,
}

/// Live connection state of a configured remote host shown in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteHostStatus {
    Connected,
    Connecting,
    Reconnecting,
    /// An attached workspace has given up connecting.
    Unavailable,
    Unchecked,
    Paused,
    /// Disconnected by hand from this page: nothing is dialled until it is
    /// reconnected or chosen.
    Disconnected,
    Ready {
        sessions: usize,
    },
    Offline(String),
    BareHostOffline {
        message: String,
        can_retry: bool,
    },
    InvalidAddress(rex_core::server::AddressRefusal),
}

impl RemoteHostStatus {
    pub(super) fn failure_detail(&self) -> Option<&str> {
        match self {
            Self::BareHostOffline { message, .. } => Some(message),
            _ => None,
        }
    }

    pub fn badge(&self) -> (String, crate::integrations::RollupTone) {
        use crate::integrations::RollupTone;
        match self {
            Self::Connected => ("Connected".to_owned(), RollupTone::Ok),
            Self::Connecting => ("Connecting…".to_owned(), RollupTone::Warn),
            Self::Reconnecting => ("Reconnecting…".to_owned(), RollupTone::Warn),
            Self::Unavailable | Self::BareHostOffline { .. } => ("Offline".to_owned(), RollupTone::Error),
            Self::Unchecked => ("Not checked".to_owned(), RollupTone::Muted),
            Self::Paused => ("Paused".to_owned(), RollupTone::Muted),
            Self::Disconnected => ("Disconnected".to_owned(), RollupTone::Muted),
            Self::Ready { sessions: 1 } => ("Ready · 1 session".to_owned(), RollupTone::Ok),
            Self::Ready { sessions } => (format!("Ready · {sessions} sessions"), RollupTone::Ok),
            Self::Offline(err) => (format!("Offline · {err}"), RollupTone::Error),
            Self::InvalidAddress(_) => ("Invalid address".to_owned(), RollupTone::Error),
        }
    }
}

/// What a remote host's row can do, from its menu or its one inline button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAction {
    Edit,
    Pause,
    Resume,
    Retry,
    Reconnect,
    Disconnect,
    CopyAddress,
    MoveUp,
    MoveDown,
    Remove,
}

impl HostAction {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Edit => "Edit…",
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Retry => "Retry",
            Self::Reconnect => "Reconnect",
            Self::Disconnect => "Disconnect",
            Self::CopyAddress => "Copy Address",
            Self::MoveUp => "Move Up",
            Self::MoveDown => "Move Down",
            Self::Remove => "Remove…",
        }
    }

    /// Destroys something, so its menu row is drawn as a warning.
    pub const fn destroys(self) -> bool {
        matches!(self, Self::Remove)
    }
}

/// The menu for the host at `index` of `count`: separators as `None`, and
/// whether each row can run. Retry is offered only to an offline host: a
/// paused one isn't probed at all.
pub fn host_menu(
    index: usize,
    count: usize,
    paused: bool,
    disconnected: bool,
    status: &RemoteHostStatus,
) -> Vec<Option<(HostAction, bool)>> {
    if matches!(status, RemoteHostStatus::InvalidAddress(_)) {
        return vec![Some((HostAction::Edit, true)), None, Some((HostAction::Remove, true))];
    }
    let mut rows =
        vec![Some((HostAction::Edit, true)), Some((if paused { HostAction::Resume } else { HostAction::Pause }, true))];
    if can_retry(paused, status) {
        rows.push(Some((HostAction::Retry, true)));
    }
    // A paused host has to be resumed before it can be dialled, so neither
    // row applies to one.
    rows.extend([
        None,
        Some((HostAction::Reconnect, !paused && disconnected)),
        Some((HostAction::Disconnect, !paused && !disconnected)),
        None,
        Some((HostAction::CopyAddress, true)),
        None,
        Some((HostAction::MoveUp, index > 0)),
        Some((HostAction::MoveDown, index + 1 < count)),
        None,
        Some((HostAction::Remove, true)),
    ]);
    rows
}

/// Where a host's row comes from, which decides whom removing it reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOrigin {
    /// Kept in this computer's settings only.
    Local,
    /// From the shared host list on the home server.
    Shared,
    /// From the shared list, declared in the home server's init.lua.
    InitLua,
}

impl HostOrigin {
    pub const fn of(home_synced: bool, declared_in_init_lua: bool) -> Self {
        match (home_synced, declared_in_init_lua) {
            (false, _) => Self::Local,
            (true, false) => Self::Shared,
            (true, true) => Self::InitLua,
        }
    }
}

/// What the Remove confirmation says happens to a host from `origin`.
pub const fn remove_host_detail(origin: HostOrigin) -> &'static str {
    match origin {
        HostOrigin::Local => {
            "It is removed from this computer only. The server it points to isn't changed, and you can add it again later."
        }
        HostOrigin::Shared => {
            "It comes from the shared host list, so it is removed for every computer that follows that list, not only this one."
        }
        HostOrigin::InitLua => {
            "It is declared in init.lua on the home server, so it is hidden for every computer that follows the shared host list. init.lua isn't changed."
        }
    }
}

/// The one action a row shows outside its menu: only for a host that needs
/// attention, and only the action that gives it.
pub fn host_inline_action(paused: bool, status: &RemoteHostStatus) -> Option<HostAction> {
    if matches!(status, RemoteHostStatus::InvalidAddress(_)) {
        Some(HostAction::Edit)
    } else if paused {
        Some(HostAction::Resume)
    } else if can_retry(paused, status) {
        Some(HostAction::Retry)
    } else {
        None
    }
}

fn can_retry(paused: bool, status: &RemoteHostStatus) -> bool {
    !paused
        && matches!(status, RemoteHostStatus::Offline(_) | RemoteHostStatus::BareHostOffline { can_retry: true, .. })
}

/// What kind of address a host is reached at, which decides what the page
/// calls it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAddressKind {
    /// A host and port, or a URL.
    Network,
    /// An ssh:// login.
    Ssh,
    /// A socket path on this computer.
    Socket,
}

pub fn address_kind(address: &str) -> HostAddressKind {
    let a = address.trim();
    if a.starts_with("ssh://") {
        HostAddressKind::Ssh
    } else if a.starts_with("unix://") || a.starts_with('/') || a.starts_with('.') {
        HostAddressKind::Socket
    } else {
        HostAddressKind::Network
    }
}

/// A socket address's path, as the row and the sheet show it.
fn socket_path(address: &str) -> &str {
    address.trim().strip_prefix("unix://").unwrap_or(address.trim())
}

/// A host row's second line, worded for the kind of address: a socket's path
/// without its scheme, an ssh:// address's login, or the address as typed.
pub fn host_row_caption(address: &str) -> String {
    let a = address.trim();
    let a = a.strip_suffix('/').filter(|rest| !rest.is_empty()).unwrap_or(a);
    match address_kind(a) {
        HostAddressKind::Socket => socket_path(a).to_owned(),
        HostAddressKind::Ssh => a.strip_prefix("ssh://").unwrap_or(a).to_owned(),
        HostAddressKind::Network => a.to_owned(),
    }
}

pub(super) const BARE_HOST_HELP: &str = "A name without a scheme or port is tried over HTTPS on port 443, then 7297. On a tailnet, plain HTTP on port 7297 is tried last.";

pub(super) fn host_resolution_caption(address: &str) -> Option<&'static str> {
    use rex_core::server::{BareHostFallback, resolved_fallback, unencrypted_remote_port};
    if let Some(fallback) = resolved_fallback(address) {
        return Some(match fallback {
            BareHostFallback::Https => "HTTPS, port 7297",
            BareHostFallback::Http { .. } => "HTTP, port 7297 · not encrypted by Rex",
        });
    }
    unencrypted_remote_port(address).map(|_| "Not encrypted")
}

/// What the host sheet says under its title, for the address typed so far.
pub fn host_sheet_subtitle(address: &str) -> &'static str {
    match address_kind(address) {
        HostAddressKind::Socket => {
            "This app reaches this host over a socket path on this computer. Switching to it reopens the window on its sessions."
        }
        HostAddressKind::Ssh => {
            "This app reaches this host through an SSH login. Switching to it reopens the window on its sessions."
        }
        HostAddressKind::Network => {
            "This app reaches this host over the network. Switching to it reopens the window on its sessions."
        }
    }
}

/// Counts non-paused open workspace windows using `address`,
/// and reports whether any of them were launched with `-S`.
pub fn active_windows_for_host<'a>(
    windows: impl IntoIterator<Item = (&'a str, bool, bool)>,
    address: &str,
) -> (usize, bool) {
    let mut count = 0usize;
    let mut any_cli = false;
    for (srv, paused, started_via_cli) in windows {
        if !paused && rex_core::server::same_server(srv, address) {
            count += 1;
            any_cli |= started_via_cli;
        }
    }
    (count, any_cli)
}

#[cfg(test)]
mod remote_host_model_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn bare_host_status_keeps_the_full_failure_detail_beside_the_offline_badge() {
        let detail = "host.example.test did not answer over HTTPS on port 443 or 7297, or over HTTP on port 7297.";
        for can_retry in [false, true] {
            let status = RemoteHostStatus::BareHostOffline { message: detail.into(), can_retry };
            assert_eq!(status.badge().0, "Offline");
            assert_eq!(status.failure_detail(), Some(detail));
            assert_eq!(host_inline_action(false, &status), can_retry.then_some(HostAction::Retry));
        }
    }

    #[test]
    fn active_windows_for_host_counts_non_paused_matching_windows_and_cli_flag() {
        let windows = [
            ("http://studio:8443", false, false),
            ("http://studio:8443/", false, true),
            ("http://studio:8443", true, true),
            ("http://lab:8443", false, false),
        ];
        assert_eq!(active_windows_for_host(windows, "http://studio:8443"), (2, true));
        assert_eq!(active_windows_for_host(windows, "http://lab:8443"), (1, false));
        assert_eq!(active_windows_for_host(windows, "http://other:8443"), (0, false));
    }

    #[::core::prelude::v1::test]
    fn remote_host_status_badges_match_expected_labels() {
        use crate::integrations::RollupTone;
        assert_eq!(RemoteHostStatus::Connected.badge(), ("Connected".into(), RollupTone::Ok));
        assert_eq!(RemoteHostStatus::Connecting.badge(), ("Connecting…".into(), RollupTone::Warn));
        assert_eq!(RemoteHostStatus::Paused.badge(), ("Paused".into(), RollupTone::Muted));
        assert_eq!(RemoteHostStatus::Disconnected.badge(), ("Disconnected".into(), RollupTone::Muted));
        assert_eq!(RemoteHostStatus::Ready { sessions: 0 }.badge(), ("Ready · 0 sessions".into(), RollupTone::Ok));
        assert_eq!(RemoteHostStatus::Ready { sessions: 1 }.badge(), ("Ready · 1 session".into(), RollupTone::Ok));
        assert_eq!(RemoteHostStatus::Ready { sessions: 3 }.badge(), ("Ready · 3 sessions".into(), RollupTone::Ok));
        assert_eq!(
            RemoteHostStatus::Offline("Connection refused".into()).badge(),
            ("Offline · Connection refused".into(), RollupTone::Error)
        );
    }

    #[::core::prelude::v1::test]
    fn a_middle_host_disables_reconnect_and_omits_retry() {
        use HostAction::*;
        assert_eq!(
            host_menu(1, 3, false, false, &RemoteHostStatus::Ready { sessions: 2 }),
            [
                Some((Edit, true)),
                Some((Pause, true)),
                None,
                Some((Reconnect, false)),
                Some((Disconnect, true)),
                None,
                Some((CopyAddress, true)),
                None,
                Some((MoveUp, true)),
                Some((MoveDown, true)),
                None,
                Some((Remove, true)),
            ]
        );
        assert_eq!(host_inline_action(false, &RemoteHostStatus::Ready { sessions: 2 }), None);
        assert_eq!(host_inline_action(false, &RemoteHostStatus::Connecting), None);
    }

    #[::core::prelude::v1::test]
    fn moves_are_greyed_at_the_ends_of_the_list() {
        let enabled =
            |i, n, action| host_menu(i, n, false, false, &RemoteHostStatus::Connected).contains(&Some((action, true)));
        assert!(!enabled(0, 3, HostAction::MoveUp) && enabled(0, 3, HostAction::MoveDown));
        assert!(enabled(2, 3, HostAction::MoveUp) && !enabled(2, 3, HostAction::MoveDown));
        assert!(!enabled(0, 1, HostAction::MoveUp) && !enabled(0, 1, HostAction::MoveDown));
    }

    #[::core::prelude::v1::test]
    fn an_offline_host_offers_retry_inline_and_in_its_menu() {
        let offline = RemoteHostStatus::Offline("Host unreachable".into());
        let rows = host_menu(0, 2, false, false, &offline);
        assert_eq!(
            &rows[..3],
            [Some((HostAction::Edit, true)), Some((HostAction::Pause, true)), Some((HostAction::Retry, true))]
        );
        assert_eq!(host_inline_action(false, &offline), Some(HostAction::Retry));
        assert!(rows.contains(&Some((HostAction::Reconnect, false))));
    }

    #[::core::prelude::v1::test]
    fn a_paused_host_offers_resume_and_never_retry() {
        for status in [RemoteHostStatus::Paused, RemoteHostStatus::Offline("Timed out".into())] {
            let rows = host_menu(0, 2, true, false, &status);
            assert!(rows.contains(&Some((HostAction::Resume, true))));
            assert!(!rows.iter().flatten().any(|(a, _)| matches!(a, HostAction::Pause | HostAction::Retry)));
            assert_eq!(host_inline_action(true, &status), Some(HostAction::Resume));
        }
    }

    #[::core::prelude::v1::test]
    fn removing_says_whom_it_reaches() {
        assert_eq!(HostOrigin::of(false, false), HostOrigin::Local);
        assert_eq!(HostOrigin::of(false, true), HostOrigin::Local);
        assert_eq!(HostOrigin::of(true, false), HostOrigin::Shared);
        assert_eq!(HostOrigin::of(true, true), HostOrigin::InitLua);
        let local = remove_host_detail(HostOrigin::Local);
        assert!(local.contains("this computer only") && !local.contains("every computer"));
        let shared = remove_host_detail(HostOrigin::Shared);
        assert!(shared.contains("every computer that follows"));
        let declared = remove_host_detail(HostOrigin::InitLua);
        assert!(declared.contains("every computer that follows") && declared.contains("init.lua isn't changed"));
    }

    #[::core::prelude::v1::test]
    fn remove_comes_last_and_is_the_one_destructive_row() {
        let rows = host_menu(0, 1, false, false, &RemoteHostStatus::Connected);
        assert_eq!(rows.last(), Some(&Some((HostAction::Remove, true))));
        assert_eq!(rows.iter().flatten().filter(|(a, _)| a.destroys()).count(), 1);
    }

    #[::core::prelude::v1::test]
    fn a_disconnected_host_offers_reconnect_and_not_disconnect() {
        use HostAction::*;
        let rows = host_menu(0, 2, false, true, &RemoteHostStatus::Disconnected);
        assert!(rows.contains(&Some((Reconnect, true))));
        // Disconnect stays in the menu, greyed, as the moves do at the ends.
        assert!(rows.contains(&Some((Disconnect, false))));
        assert!(!rows.contains(&Some((Disconnect, true))));
        for disconnected in [false, true] {
            let paused = host_menu(0, 2, true, disconnected, &RemoteHostStatus::Paused);
            assert!(!paused.iter().flatten().any(|(a, on)| *on && matches!(a, Reconnect | Disconnect)));
        }
    }

    #[::core::prelude::v1::test]
    fn a_rows_caption_is_worded_for_the_kind_of_address() {
        assert_eq!(host_row_caption("rex.tail1234.ts.net:8443"), "rex.tail1234.ts.net:8443");
        assert_eq!(host_row_caption("https://studio.local/"), "https://studio.local");
        assert_eq!(host_row_caption("ssh://you@studio.local:7297"), "you@studio.local:7297");
        assert_eq!(host_row_caption("unix:///var/tmp/lab/rex-run/server.sock"), "/var/tmp/lab/rex-run/server.sock");
        assert_eq!(host_row_caption("/var/tmp/lab/rex-run/server.sock"), "/var/tmp/lab/rex-run/server.sock");
    }

    #[::core::prelude::v1::test]
    fn the_sheet_names_the_way_it_reaches_the_kind_of_address() {
        assert_eq!(address_kind("rex.tail1234.ts.net:8443"), HostAddressKind::Network);
        assert_eq!(address_kind("ssh://you@studio"), HostAddressKind::Ssh);
        assert_eq!(address_kind("unix:///run/user/1000/rex/server.sock"), HostAddressKind::Socket);
        for (address, opening) in [
            ("rex.tail1234.ts.net:8443", "This app reaches this host over the network."),
            ("ssh://you@studio", "This app reaches this host through an SSH login."),
            (
                "unix:///run/user/1000/rex/server.sock",
                "This app reaches this host over a socket path on this computer.",
            ),
        ] {
            assert_eq!(
                host_sheet_subtitle(address),
                format!("{opening} Switching to it reopens the window on its sessions."),
                "{address}"
            );
        }
    }
}

/// Linear Back/Forward navigation stack for pages and sub-pages.
#[derive(Clone, Debug)]
pub struct NavHistory {
    entries: Vec<Page>,
    index: usize,
}

impl NavHistory {
    pub fn new(initial: Page) -> Self {
        Self { entries: vec![initial], index: 0 }
    }

    pub fn current(&self) -> Page {
        self.entries[self.index]
    }

    pub fn can_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    pub fn push(&mut self, page: Page) {
        if self.current() == page {
            return;
        }
        self.entries.truncate(self.index + 1);
        self.entries.push(page);
        self.index += 1;
    }

    pub fn back(&mut self) -> Option<Page> {
        if !self.can_back() {
            return None;
        }
        self.index -= 1;
        Some(self.current())
    }

    pub fn forward(&mut self) -> Option<Page> {
        if !self.can_forward() {
            return None;
        }
        self.index += 1;
        Some(self.current())
    }
}

/// The page the Settings window showed last in this run of rex-gui. Kept in
/// memory only: the first open of a run starts on General.
static LAST_PAGE: std::sync::Mutex<Option<Page>> = std::sync::Mutex::new(None);

pub fn remember_page(page: Page) {
    *LAST_PAGE.lock().unwrap_or_else(|e| e.into_inner()) = Some(page);
}

pub fn last_page() -> Option<Page> {
    *LAST_PAGE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where invoking Settings lands. `None` leaves an open window where it is;
/// a new window opens on the requested page, then the last one shown, then
/// General.
pub fn page_on_invoke(requested: Option<Section>, already_open: bool, last: Option<Page>) -> Option<Page> {
    if already_open {
        requested.map(Page::Section)
    } else {
        Some(requested.map(Page::Section).or(last).unwrap_or(Page::Section(Section::General)))
    }
}

/// The highlight's color, opacity, animation and glow rows show only while
/// the highlight itself does, as on the Mac's page.
pub fn highlight_rows_shown(s: &crate::settings::Settings) -> bool {
    s.highlight_active_pane
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerLiveInfo {
    pub status: rex_core::session::ServerStatus,
    pub version: Option<rex_core::session::ServerVersion>,
    pub negotiated_revision: Option<u64>,
    pub whoami: Option<rex_core::session::ServerWhoami>,
    pub(super) installed: Option<InstalledBinary>,
    pub pairing: Option<PairingStatus>,
}

impl ServerLiveInfo {
    pub(super) fn running_version(&self) -> Option<&str> {
        self.version.as_ref().map(|v| v.rex_version.trim()).filter(|v| !v.is_empty())
    }

    pub(super) fn installed_row(&self) -> Option<(&Path, &str)> {
        let installed = self.installed.as_ref()?;
        let label = installed.version.distinct_label(self.running_version())?;
        Some((&installed.path, label))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerCheckFailure {
    NoListener,
    /// An SSH forward worked but no Rex server answered through it.
    NoServer,
    AccessDenied,
    TimedOut,
    Incompatible(Option<u64>),
    Unverified,
}

impl ServerCheckFailure {
    pub fn from_error(err: &anyhow::Error) -> Self {
        if err.downcast_ref::<rex_core::ssh::NoServer>().is_some() {
            return Self::NoServer;
        }
        if matches!(server::unix_connect_error_kind(err), Some(ErrorKind::NotFound | ErrorKind::ConnectionRefused)) {
            return Self::NoListener;
        }
        match control::classify_probe_error(err) {
            ProbeError::AuthRequired => Self::AccessDenied,
            ProbeError::TimedOut => Self::TimedOut,
            ProbeError::Incompatible => Self::Incompatible(control::unqualified_server_revision(err)),
            _ => Self::Unverified,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ServerLiveLoad {
    Unchecked,
    Loading,
    Ready(Box<ServerLiveInfo>),
    Unavailable { reason: ServerCheckFailure, message: String },
}

impl ServerLiveLoad {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unchecked => "Not checked",
            Self::Loading => "Checking…",
            Self::Ready(_) => "Running",
            Self::Unavailable { reason, .. } => match reason {
                ServerCheckFailure::NoListener => "No listener",
                ServerCheckFailure::NoServer => "No server",
                ServerCheckFailure::AccessDenied => "Access denied",
                ServerCheckFailure::TimedOut => "Timed out",
                ServerCheckFailure::Incompatible(_) => "Incompatible server",
                ServerCheckFailure::Unverified => "Status unknown",
            },
        }
    }

    pub fn from_error(err: &anyhow::Error) -> Self {
        if let Some(ssh) = err.downcast_ref::<SshError>()
            && matches!(ssh.problem, SshProblem::ChangedHostKey | SshProblem::RevokedHostKey)
        {
            return Self::Unavailable { reason: ServerCheckFailure::Unverified, message: ssh.to_string() };
        }
        if let Some(none) = err.downcast_ref::<rex_core::ssh::NoServer>() {
            // Settings > Server is where this shows, so it doesn't send the
            // user there; Start Server's own note follows it.
            let message = if none.at_default_socket() {
                format!("No Rex server answered at its default socket on {}.", none.host())
            } else {
                none.to_string()
            };
            return Self::Unavailable { reason: ServerCheckFailure::NoServer, message };
        }
        let reason = ServerCheckFailure::from_error(err);
        let message = control::handshake_failure_detail(err).unwrap_or_else(|| match reason {
            ServerCheckFailure::NoListener => "No listener answered at this Unix socket.".into(),
            ServerCheckFailure::AccessDenied => "Could not read server status with the current permissions.".into(),
            ServerCheckFailure::TimedOut => "The endpoint did not answer the status check in time.".into(),
            _ => match control::classify_probe_error(err) {
                ProbeError::Unavailable | ProbeError::ConnectionRefused => {
                    "Could not verify Rex server status at this endpoint.".into()
                }
                error => format!("Could not verify Rex server status. {}", error.label()),
            },
        });
        Self::Unavailable { reason, message }
    }

    pub fn compatibility(&self) -> ServerCompatibility {
        match self {
            Self::Ready(info) => match info.negotiated_revision {
                Some(rev) if (FULL_FEATURE_REVISION..=API_REVISION).contains(&rev) => ServerCompatibility::Full,
                Some(rev) if (API_MIN_REVISION..FULL_FEATURE_REVISION).contains(&rev) => {
                    ServerCompatibility::Limited(rev)
                }
                Some(rev) if rev < API_MIN_REVISION => ServerCompatibility::Unqualified(rev),
                _ => ServerCompatibility::Unknown,
            },
            Self::Unavailable { reason: ServerCheckFailure::Incompatible(Some(rev)), .. }
                if *rev < API_MIN_REVISION =>
            {
                ServerCompatibility::Unqualified(*rev)
            }
            _ => ServerCompatibility::Unknown,
        }
    }
}

/// Apart from the r33 replacement of the Undo Close argument, which both forms
/// cover, neither client uses anything added after this revision. Stable Rex
/// 1.0.1 at r31 is as capable as a server that negotiates the newest offer.
const FULL_FEATURE_REVISION: u64 = 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerCompatibility {
    Full,
    Limited(u64),
    Unqualified(u64),
    Unknown,
}

impl ServerCompatibility {
    pub fn label(self) -> String {
        match self {
            Self::Full => "Fully compatible with the current app version".to_owned(),
            Self::Limited(rev) => format!("Compatible with fewer features (API r{rev})"),
            Self::Unqualified(rev) => {
                format!("Not qualified (server API r{rev}; requires r{API_MIN_REVISION} or newer)")
            }
            Self::Unknown => "Compatibility unknown".to_owned(),
        }
    }
}

/// What **Start Server** offers after the last status check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartOffer {
    Unavailable(server_start::Unavailable),
    Ready {
        plan: server_start::Plan,
        /// `server_start::Flight::finished()` when the status check that led
        /// to this offer began.
        flights: u64,
    },
    /// `rex server start` is running.
    Launching,
    /// The launcher exited; waiting for the server it started to answer.
    Confirming,
    /// A start that did not end with its own server answering. Only **Refresh**
    /// is offered until a status check finds no listener again.
    Failed,
}

impl StartOffer {
    pub const DEFAULT: Self = Self::Unavailable(server_start::Unavailable::NotStopped);
}

/// The machine policy's pairing entry, as the status reply reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingPolicy {
    pub allowed: bool,
    pub reason: Option<String>,
}

impl PairingPolicy {
    pub fn parse(reply: &serde_json::Value) -> Option<Self> {
        let pairing = reply.get("device_policy")?.get("pairing")?;
        let allowed = pairing.get("allowed")?.as_bool()?;
        let reason = pairing
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Some(Self { allowed, reason })
    }

    pub fn turns_off_pairing(&self) -> bool {
        !self.allowed
    }

    pub fn footnote(&self) -> &str {
        self.reason.as_deref().unwrap_or("Your device policy turns off pairing.")
    }
}

/// The last ready pairing section, kept on screen while a status check runs.
#[derive(Clone, Debug)]
pub struct RetainedPairing {
    pub pairing: Option<PairingStatus>,
    pub policy: Option<PairingPolicy>,
}

#[derive(Clone, Debug)]
pub struct ServerPageState {
    pub load: ServerLiveLoad,
    pub busy: Option<&'static str>,
    pub op_seq: u64,
    pub tailscale_events: u64,
    pub last_error: Option<String>,
    pub start: StartOffer,
    pub pairing_policy: Option<PairingPolicy>,
    pub retained_pairing: Option<RetainedPairing>,
    pub unconfirmed_pairing_removals: Vec<DeviceId>,
    pub pairing_notice: Option<(&'static str, u64)>,
}

impl ServerPageState {
    pub fn new() -> Self {
        Self {
            load: ServerLiveLoad::Unchecked,
            busy: None,
            op_seq: 0,
            tailscale_events: 0,
            last_error: None,
            start: StartOffer::DEFAULT,
            pairing_policy: None,
            retained_pairing: None,
            unconfirmed_pairing_removals: Vec::new(),
            pairing_notice: None,
        }
    }

    pub fn ready_info(&self) -> Option<&ServerLiveInfo> {
        match &self.load {
            ServerLiveLoad::Ready(info) => Some(info),
            _ => None,
        }
    }
}

pub fn format_server_uptime(started_at: &str, now: SystemTime) -> String {
    let Some(elapsed) = crate::activity::parse_rfc3339(started_at).and_then(|start| now.duration_since(start).ok())
    else {
        return "Running".to_owned();
    };
    let secs = elapsed.as_secs();
    match secs {
        0..60 => format!("Running for {secs}s"),
        60..3_600 => format!("Running for {}m", secs / 60),
        3_600..86_400 => format!("Running for {}h {}m", secs / 3_600, secs / 60 % 60),
        _ => format!("Running for {}d {}h {}m", secs / 86_400, secs / 3_600 % 24, secs / 60 % 60),
    }
}

pub fn next_server_uptime_update(started_at: SystemTime, now: SystemTime) -> Duration {
    match now.duration_since(started_at) {
        Ok(elapsed) => {
            let secs = elapsed.as_secs();
            let step = if secs < 60 { 1 } else { 60 };
            Duration::from_secs(step - secs % step) - Duration::from_nanos(elapsed.subsec_nanos().into())
        }
        Err(ahead) => ahead.duration().min(Duration::from_secs(60)),
    }
}

pub fn stop_server_target(endpoint: &str, session_count: Option<u64>) -> String {
    let path = endpoint.strip_prefix("unix://").unwrap_or(endpoint);
    match session_count {
        Some(1) => format!("{path} · 1 active session"),
        Some(count) => format!("{path} · {count} active sessions"),
        None => format!("{path} · Session count unavailable"),
    }
}

/// The **Start Server** confirmation for an SSH host.
pub fn ssh_start_message(host: &str, socket: &str) -> String {
    format!("Start a Rex server on {host} at {socket}. Nothing already at that path will be replaced.")
}

/// Title, primary button label, danger/primary style, and explanation of the mutation.
pub fn server_confirm_copy(action: ServerAction, endpoint: &str) -> (&'static str, &'static str, bool, String) {
    match action {
        ServerAction::Start => (
            "Start the Rex Server?",
            "Start",
            false,
            format!(
                "Start a Rex server at {}. Nothing already at that path will be replaced.",
                endpoint.strip_prefix("unix://").unwrap_or(endpoint)
            ),
        ),
        ServerAction::Stop => (
            "Stop the Rex Server?",
            "Stop",
            true,
            "All processes running on Rex will be stopped. Anything you have running in your sessions will be lost."
                .to_owned(),
        ),
        ServerAction::TailscaleEnable => (
            "Enable Tailscale?",
            "Enable Tailscale",
            false,
            format!("Start built-in Tailscale on {endpoint} so devices on your tailnet can reach this Rex server."),
        ),
        ServerAction::TailscaleDisable => (
            "Disable Tailscale?",
            "Disable Tailscale",
            true,
            format!(
                "Turn off built-in Tailscale on {endpoint}? Active tailnet connections will close; sessions and your Tailscale sign-in stay intact."
            ),
        ),
        ServerAction::TailscaleSetLimitAccess { limit_to_account: true } => (
            "Limit Tailscale Access?",
            "Limit Access",
            false,
            format!(
                "Restrict Tailscale access on {endpoint} so only the Tailscale account that signed this device in may connect."
            ),
        ),
        ServerAction::TailscaleSetLimitAccess { limit_to_account: false } => (
            "Allow Tailnet Members?",
            "Allow Tailnet",
            false,
            format!("Allow any member of your tailnet permitted by ACLs to connect to {endpoint}."),
        ),
        ServerAction::TailscaleLogin => (
            "Request Tailscale Sign-In Link?",
            "Get Sign-In Link",
            false,
            format!("Ask the server at {endpoint} for a Tailscale authentication URL to sign this device in."),
        ),
        ServerAction::TailscaleLogout => (
            "Sign Out of Tailscale?",
            "Sign Out",
            true,
            format!(
                "Sign the server at {endpoint} out of Tailscale? Built-in Tailscale will turn off and the next enable will require signing in again."
            ),
        ),
        ServerAction::TailscaleRename => (
            "Rename Tailscale Device?",
            "Rename Device",
            false,
            format!("Change the Tailscale MagicDNS device name for {endpoint} without signing in again."),
        ),
    }
}

/// Why a server elsewhere can't be paired from here.
pub const NOT_HERE: &str = "Pair a device from the computer that runs the server.";

/// Snapshot of local environment / Rex server metadata shown in Server & Developer pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSnapshot {
    pub local_endpoint: String,
    pub remote_address: Option<String>,
    /// The address another device pairs with, or why it can't yet.
    pub pairing: Result<String, &'static str>,
    pub tailscale_user: Option<String>,
    pub client_hostname: String,
}

impl ServerSnapshot {
    /// Non-invasive snapshot: inspects the connected endpoint and `hostname`
    /// without opening extra RPC connections.
    pub fn detect(endpoint: Option<&str>) -> Self {
        let local_endpoint =
            endpoint.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(server::default_server);
        let is_remote = !server::is_local(&local_endpoint) && server::check_address(&local_endpoint).is_ok();
        let client_hostname = std::env::var("HOSTNAME")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_owned()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "rex-gui".to_owned());
        Self {
            remote_address: is_remote.then(|| local_endpoint.clone()),
            pairing: Err(if is_remote { NOT_HERE } else { "Turn on Tailscale to pair another device." }),
            local_endpoint,
            tailscale_user: None,
            client_hostname,
        }
    }
}

pub const CURATED_MONO_FONTS: &[&str] = &[
    "JetBrains Mono",
    "Fira Code",
    "Cascadia Code",
    "Hack",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Source Code Pro",
    "IBM Plex Mono",
    "Ubuntu Mono",
    "Monospace",
];

/// Monospace families this machine has, from fontconfig, falling back to the
/// curated list when fontconfig is missing or reports nothing.
pub fn installed_mono_fonts() -> Vec<String> {
    let listed = std::process::Command::new("fc-list")
        .args([":spacing=mono", "family"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| parse_fc_families(&String::from_utf8_lossy(&out.stdout)));
    match listed {
        Some(families) if !families.is_empty() => families,
        _ => CURATED_MONO_FONTS.iter().map(|name| (*name).to_owned()).collect(),
    }
}

/// Every family fontconfig can draw, mono or not.
pub fn installed_all_fonts() -> Vec<String> {
    let listed = std::process::Command::new("fc-list")
        .args([":", "family"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| parse_fc_families(&String::from_utf8_lossy(&out.stdout)));
    match listed {
        Some(families) if !families.is_empty() => families,
        _ => installed_mono_fonts(),
    }
}

/// The fonts the Terminal Font palette step lists: the monospaced families
/// first, then every other family, each under its own name.
pub fn font_choice_values(mono: &[String], all: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for name in mono.iter().chain(all.iter()) {
        if seen.iter().any(|s| s.eq_ignore_ascii_case(name)) {
            continue;
        }
        seen.push(name.as_str());
        out.push((name.clone(), name.clone()));
    }
    out
}

/// The families the font picker lists, narrowed by `query` and by whether the
/// Monospaced tab is showing. A family installed under several faces is
/// listed once, sorted without regard to case.
pub fn picker_fonts(monospaced: bool, installed: &[String], mono: &[String], query: &str) -> Vec<String> {
    let query = query.trim().to_lowercase();
    let source = if monospaced { mono } else { installed };
    let mut names: Vec<String> = source
        .iter()
        .filter(|name| !name.starts_with('.'))
        .filter(|name| query.is_empty() || name.to_lowercase().contains(&query))
        .cloned()
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

/// Fontconfig packs a variable font's named instance into the high half of
/// its index and the collection face into the low half. OpenType reads the
/// face only, so the named instance bits are dropped.
pub fn face_index(index: u32) -> u32 {
    index & 0xFFFF
}

/// The weight stepper's bounds, and whether it is enabled. A family with a
/// `wght` axis takes the axis's range; a saved weight on a static family stays
/// editable, so the user can return to 400.
pub fn weight_stepper(axis: Option<(u16, u16)>, weight: u16) -> (u16, u16, bool) {
    let (min, max) = axis.unwrap_or((*crate::settings::FONT_WEIGHTS.start(), *crate::settings::FONT_WEIGHTS.end()));
    (min, max, axis.is_some() || weight != crate::settings::TerminalFontWeight::Regular.number())
}

/// Keep the saved request even if a replacement font no longer has that
/// weight. The text system matches each run against its own family.
pub(crate) fn bold_weights(
    axis: Option<(u16, u16)>,
    faces: Option<&[FontFaceInfo]>,
    saved: Option<u16>,
) -> Vec<Option<u16>> {
    let range = crate::settings::FONT_WEIGHTS;
    let mut weights: Vec<_> = match (axis, faces) {
        (None, Some(faces)) => faces.iter().map(|face| face.weight).collect(),
        _ => {
            let (lo, hi) = axis.unwrap_or((*range.start(), *range.end()));
            let lo = lo.clamp(*range.start(), *range.end());
            let hi = hi.clamp(*range.start(), *range.end());
            range.clone().step_by(100).filter(|n| (lo..=hi).contains(n)).chain([lo, hi]).collect()
        }
    };
    weights.extend(saved);
    weights.sort_unstable();
    weights.dedup();
    std::iter::once(None).chain(weights.into_iter().map(Some)).collect()
}

pub(crate) fn bold_weight_label(weight: Option<u16>) -> String {
    weight.map_or_else(|| "Automatic".to_owned(), |n| n.to_string())
}

/// A family's `wght` axis, once read.
type WeightAxis = Option<(u16, u16)>;

/// Axes already read, by family. A family is absent until its file has been
/// read; a static family is remembered as `Some(None)` so it isn't read again.
fn weight_axes() -> &'static Mutex<HashMap<String, WeightAxis>> {
    static AXES: OnceLock<Mutex<HashMap<String, WeightAxis>>> = OnceLock::new();
    AXES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn axis_key(family: &str) -> String {
    family.trim().to_ascii_lowercase()
}

/// The cached axis for `family`: `None` until its file has been read.
pub fn cached_weight_axis(family: &str) -> Option<WeightAxis> {
    weight_axes().lock().ok()?.get(&axis_key(family)).copied()
}

pub fn remember_weight_axis(family: &str, axis: WeightAxis) {
    if let Ok(mut axes) = weight_axes().lock() {
        axes.insert(axis_key(family), axis);
    }
}

/// One face of a family, in the terms a renderer picks a face by: the style
/// name fontconfig reports and the weight and slant it draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFaceInfo {
    /// The style name, such as "Light" or "Bold Italic".
    pub style: String,
    /// The OpenType weight class, 100 to 900.
    pub weight: u16,
    pub italic: bool,
}

/// A family's faces, once read.
pub type FaceList = Option<Vec<FontFaceInfo>>;

/// Faces already read, by family. A family is absent until fontconfig has
/// been asked about it; a family with none is remembered as `Some(None)`.
fn face_lists() -> &'static Mutex<HashMap<String, FaceList>> {
    static FACES: OnceLock<Mutex<HashMap<String, FaceList>>> = OnceLock::new();
    FACES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The cached faces of `family`: `None` until fontconfig has been asked.
pub fn cached_faces(family: &str) -> Option<FaceList> {
    face_lists().lock().ok()?.get(&axis_key(family)).cloned()
}

pub fn remember_faces(family: &str, faces: FaceList) {
    if let Ok(mut lists) = face_lists().lock() {
        lists.insert(axis_key(family), faces);
    }
}

/// Whether fontconfig has been asked about `family` yet.
pub fn faces_known(family: &str) -> bool {
    face_lists().lock().is_ok_and(|lists| lists.contains_key(&axis_key(family)))
}

/// The face `family` installs under `style`, from the cache only: layout and
/// drawing ask on the UI thread, so fontconfig is read elsewhere.
pub fn cached_face(family: &str, style: &str) -> Option<FontFaceInfo> {
    let style = style.trim();
    let lists = face_lists().lock().ok()?;
    let faces = lists.get(&axis_key(family))?.as_ref()?;
    faces.iter().find(|face| face.style.eq_ignore_ascii_case(style)).cloned()
}

/// Reads `family`'s faces with fontconfig and remembers them. Call off the UI
/// thread, and never while the settings file is locked.
pub fn fetch_faces(family: &str) -> FaceList {
    let faces = installed_faces(family);
    remember_faces(family, faces.clone());
    faces
}

/// The face `family` installs under `style`, reading fontconfig when the
/// family hasn't been read yet. Never on the drawing path, and never while
/// the settings file is locked.
pub fn installed_face(family: &str, style: &str) -> Option<FontFaceInfo> {
    if !faces_known(family) {
        fetch_faces(family);
    }
    cached_face(family, style)
}

/// The faces `family` installs, as fontconfig lists them. `None` when it
/// reports none, and for a family with a variable weight axis: its named
/// instances are points on one face rather than faces of their own.
pub fn installed_faces(family: &str) -> FaceList {
    let listed = std::process::Command::new("fc-list")
        .args(["--format=%{family}\t%{style}\t%{weight}\t%{slant}\t%{index}\n", family])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    parse_fc_faces(&String::from_utf8_lossy(&listed.stdout), family)
}

/// The faces in `fc-list`'s lines for `family`, in weight order with each
/// upright face before its italic. Where two names still describe one weight
/// and slant, the renderer can't tell them apart, so the name it reports for
/// that face wins: "Regular" or "Italic" over "Book" or "Oblique". `None` for
/// a family with a variable weight axis, which fontconfig prints as a range.
pub fn parse_fc_faces(text: &str, family: &str) -> FaceList {
    let mut faces = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        let (Some(families), Some(style), Some(weight), Some(slant), Some(index)) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // A family fontconfig doesn't have matches whichever it would draw
        // instead, which isn't that family's face list.
        if !families.split(',').any(|name| name.trim().eq_ignore_ascii_case(family)) {
            continue;
        }
        let weight = weight_class(weight)?;
        let index = index.trim().parse::<u32>().unwrap_or(0);
        // A named instance is a point on a variable face, not a face of its
        // own, and stays out of the menu.
        if index != face_index(index) {
            continue;
        }
        // A style is printed as its aliases, the face's own name first.
        let Some(style) = style.split(',').next().map(str::trim).filter(|name| !name.is_empty()) else {
            continue;
        };
        faces.push(FontFaceInfo { style: style.to_owned(), weight, italic: slant.trim() != "0" });
    }
    faces.sort_by_key(|face| face.style.to_lowercase());
    faces.sort_by_key(|face| (face.weight, face.italic, face_rank(&face.style)));
    faces.dedup_by(|a, b| a.weight == b.weight && a.italic == b.italic);
    (!faces.is_empty()).then_some(faces)
}

/// How readily a face name stands for the weight and slant it shares with
/// another face, lower first: "Regular" and "Italic" are the names fontconfig
/// draws for one, "Book" and "Oblique" aliases of it.
fn face_rank(style: &str) -> u8 {
    u8::from(!(style.eq_ignore_ascii_case("Regular") || style.eq_ignore_ascii_case("Italic")))
}

/// Fontconfig's weight class, in its own 0 to 210 scale, as the OpenType
/// weight a renderer picks a face by. This is fontconfig's own
/// `FcWeightToOpenType`, interpolated between its stops: fontconfig reports
/// fractions (Red Hat Text SemiBold is 186.4), and faces keep the weight they
/// report rather than being rounded to a named class, so a Book stays lighter
/// than its Regular. `None` for a range, which is a variable axis rather than
/// one face's weight.
pub fn weight_class(fontconfig: &str) -> Option<u16> {
    const STOPS: &[(f32, f32)] = &[
        (0.0, 100.0),
        (40.0, 200.0),
        (50.0, 300.0),
        (75.0, 350.0),
        (80.0, 400.0),
        (100.0, 500.0),
        (180.0, 600.0),
        (200.0, 700.0),
        (205.0, 800.0),
        (210.0, 900.0),
    ];
    let fontconfig = fontconfig.trim().parse::<f32>().ok().filter(|weight| weight.is_finite())?;
    let (mut from, mut weight) = STOPS[0];
    if fontconfig <= from {
        return Some(weight.round() as u16);
    }
    for &(to, above) in &STOPS[1..] {
        if fontconfig <= to {
            let share = (fontconfig - from) / (to - from);
            return Some((weight + (above - weight) * share).round() as u16);
        }
        (from, weight) = (to, above);
    }
    Some(weight.round() as u16)
}

/// The weight range of `family`'s variable font, when it has one. The file is
/// the face fontconfig would draw for the family; its `fvar` table says
/// whether weight is an axis rather than only a set of installed faces.
pub fn variable_weight_axis(family: &str) -> Option<(u16, u16)> {
    let shown = std::process::Command::new("fc-match")
        .args(["--format=%{family}\t%{file}\t%{index}", family])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    let text = String::from_utf8_lossy(&shown.stdout);
    let mut parts = text.trim().split('\t');
    let matched = parts.next()?.trim();
    // A family that isn't installed matches whatever fontconfig would draw
    // instead, which says nothing about that family's axes.
    if !matched.split(',').any(|name| name.trim().eq_ignore_ascii_case(family)) {
        return None;
    }
    let path = parts.next()?.trim();
    let index: u32 = parts.next().and_then(|i| i.trim().parse().ok()).unwrap_or(0);
    weight_axis_in_file(Path::new(path), index)
}

/// The weight range in the `fvar` table of `index`'s face, reading the table
/// directory and that table only rather than the whole font file.
pub fn weight_axis_in_file(path: &Path, index: u32) -> Option<(u16, u16)> {
    let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    fvar_weight_axis(&read_fvar_table(&mut file, face_index(index))?)
}

/// The bytes of the `fvar` table for `face`, or `None` when the face has none.
fn read_fvar_table<R: Read + Seek>(file: &mut R, face: u32) -> Option<Vec<u8>> {
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    let directory = if &header[0..4] == b"ttcf" {
        let faces = u32::from_be_bytes(header[8..12].try_into().ok()?);
        if face >= faces {
            return None;
        }
        file.seek(SeekFrom::Start(12 + u64::from(face) * 4)).ok()?;
        let mut offset = [0u8; 4];
        file.read_exact(&mut offset).ok()?;
        u64::from(u32::from_be_bytes(offset))
    } else {
        // A single-face font has no collection to index into.
        if face != 0 {
            return None;
        }
        0
    };

    file.seek(SeekFrom::Start(directory)).ok()?;
    let mut sfnt = [0u8; 12];
    file.read_exact(&mut sfnt).ok()?;
    let tables = usize::from(u16::from_be_bytes(sfnt[4..6].try_into().ok()?));
    if tables > 4096 {
        return None;
    }
    let mut records = vec![0u8; tables.checked_mul(16)?];
    file.read_exact(&mut records).ok()?;
    let (records, _) = records.as_chunks::<16>();
    let (offset, length) = records.iter().find_map(|record| {
        if &record[0..4] == b"fvar" {
            Some((
                u64::from(u32::from_be_bytes(record[8..12].try_into().ok()?)),
                u64::from(u32::from_be_bytes(record[12..16].try_into().ok()?)),
            ))
        } else {
            None
        }
    })?;
    // A corrupt length shouldn't make Settings allocate it.
    if length > 1_048_576 {
        return None;
    }
    file.seek(SeekFrom::Start(directory + offset)).ok()?;
    let mut table = vec![0u8; length as usize];
    file.read_exact(&mut table).ok()?;
    Some(table)
}

fn fvar_weight_axis(table: &[u8]) -> Option<(u16, u16)> {
    use skrifa::raw::{FontData, FontRead, tables::fvar::Fvar};
    let fvar = Fvar::read(FontData::new(table)).ok()?;
    let axis = fvar.axes().ok()?.iter().find(|axis| axis.axis_tag() == skrifa::Tag::new(b"wght"))?;
    Some((axis.min_value().to_f64().round() as u16, axis.max_value().to_f64().round() as u16))
}

/// Fontconfig prints one face per line as comma-separated aliases; the first
/// one is the family the app can ask the font stack for. Color emoji fonts
/// declare monospace spacing but draw no text, so they're left out.
pub fn parse_fc_families(text: &str) -> Vec<String> {
    let mut families: Vec<String> = text
        .lines()
        .filter_map(|line| line.split(',').next())
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.to_lowercase().contains("emoji"))
        .map(str::to_owned)
        .collect();
    families.sort_by_key(|name| name.to_lowercase());
    families.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    families
}

/// Parses `#RRGGBB` or `RRGGBB` hex color strings.
pub fn parse_hex_color(s: &str) -> Option<u32> {
    themes::hex(s)
}

/// Formats the terminal colors into Ghostty's plain key=value theme format.
pub fn format_ghostty_theme(theme: &Theme) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    for (i, c) in theme.ansi.iter().enumerate() {
        writeln!(out, "palette = {i}=#{c:06x}").unwrap();
    }
    for (key, c) in [
        ("background", Some(theme.bg)),
        ("foreground", Some(theme.fg)),
        ("cursor-color", Some(theme.cursor)),
        ("cursor-text", theme.cursor_text_explicit.then_some(theme.cursor_text)),
        ("selection-background", Some(theme.selection)),
        ("selection-foreground", (!theme.selection_tinted).then_some(theme.selection_text)),
    ] {
        if let Some(c) = c {
            writeln!(out, "{key} = #{c:06x}").unwrap();
        }
    }
    for key in crate::theme::IconKey::ALL {
        if let Some(value) = theme.icons.get(key) {
            writeln!(out, "{} = {value}", key.file_key()).unwrap();
        }
    }
    let extended = &theme.extended;
    writeln!(out, "palette-generate = {}", extended.regenerate).unwrap();
    if !extended.enabled {
        writeln!(out, "{} = false", themes::EXTENDED_PALETTE_OPT_OUT).unwrap();
    }
    // Ghostty reads the baseline as normal entries and the authored colors
    // below replace it at their indices. Rex keeps them separate for Reset Overrides.
    if let Some(base) = &extended.frozen_base {
        writeln!(out, "{}", themes::FROZEN_PALETTE_BEGIN).unwrap();
        for (i, c) in base.iter().enumerate() {
            writeln!(out, "palette = {}=#{c:06x}", i + 16).unwrap();
        }
        writeln!(out, "{}", themes::FROZEN_PALETTE_END).unwrap();
    }
    for (i, c) in extended.overrides.range(16..) {
        writeln!(out, "palette = {i}=#{c:06x}").unwrap();
    }
    out
}

/// Validates a custom filename that the theme catalog can list.
pub fn sanitize_theme_name(name: &str) -> Result<String, &'static str> {
    let clean = name.trim();
    if clean.is_empty() {
        return Err("Enter a theme name.");
    }
    if clean.starts_with('.') {
        return Err("Theme names cannot start with a dot.");
    }
    if clean.contains('/') || clean.contains('\\') || clean.chars().any(char::is_control) {
        return Err("Theme name cannot contain slashes or control characters.");
    }
    if themes::is_builtin(clean) {
        return Err("Kiln and Paper are reserved built-in theme names.");
    }
    Ok(clean.to_owned())
}

/// Installs a complete Ghostty file without following an existing path's links.
pub fn save_custom_theme(
    dir: &Path,
    name: &str,
    content: &str,
    overwrite: Option<ThemeFileVersion>,
) -> Result<PathBuf, String> {
    let clean = sanitize_theme_name(name)?;
    if content.len() as u64 > MAX_THEME_FILE_BYTES {
        return Err("The saved theme would exceed the 1 MiB limit.".to_owned());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create themes directory: {e}"))?;
    let path = dir.join(&clean);
    let mut temp = temp_theme_file(dir).map_err(|e| format!("Could not prepare theme file: {e}"))?;
    temp.write_all(content.as_bytes()).map_err(|e| format!("Could not write theme: {e}"))?;
    let result = if let Some(expected) = overwrite {
        // Stage first so no file I/O intervenes between checking the destination and replacing it.
        if !expected.matches_regular(&path) {
            return Err("The destination changed on disk or is not a regular file. It was not replaced.".to_owned());
        }
        temp.persist(&path)
    } else {
        temp.persist_noclobber(&path)
    };
    result.map_err(|e| {
        if overwrite.is_none() && e.error.kind() == ErrorKind::AlreadyExists {
            format!("A theme named {clean} already exists.")
        } else {
            format!("Could not save theme: {}", e.error)
        }
    })?;
    Ok(path)
}

/// The staging file is hidden and named so a leftover one is recognisable.
fn temp_theme_file(dir: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new().prefix(".rex-theme-").tempfile_in(dir)
}

/// Reads a Ghostty or iTerm2 colors file without writing to the theme directory.
pub fn read_theme_import(source: &Path) -> Result<(String, Theme, String), String> {
    let iterm = source.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("itermcolors"));
    let file_name = if iterm { source.file_stem() } else { source.file_name() };
    let name = sanitize_theme_name(file_name.and_then(|n| n.to_str()).ok_or("Selected file has no valid name.")?)?;
    let content = read_theme_file(source)?;
    if iterm {
        let theme = themes::parse_iterm(&name, &content)?;
        let ghostty = format_ghostty_theme(&theme);
        Ok((name, theme, ghostty))
    } else {
        let theme = themes::parse_ghostty_import(&name, &content)
            .ok_or("No valid terminal colors found in the Ghostty theme file.")?;
        Ok((name, theme, content))
    }
}

pub fn user_themes_dir() -> Option<PathBuf> {
    Some(themes::config_home()?.join("rex-gui/themes"))
}

pub fn is_custom_theme(name: &str) -> bool {
    user_themes_dir().is_some_and(|dir| is_custom_theme_in(&dir, name))
}

fn is_custom_theme_in(dir: &Path, name: &str) -> bool {
    sanitize_theme_name(name).is_ok_and(|clean| clean == name)
        && dir.join(name).symlink_metadata().is_ok_and(|meta| meta.is_file())
}

/// The names in a loaded catalog that are custom theme files, so the strips can
/// tell the two groups apart without checking the filesystem as they draw.
pub fn custom_theme_names(light: &[Theme], dark: &[Theme]) -> HashSet<String> {
    light.iter().chain(dark).filter(|t| is_custom_theme(&t.name)).map(|t| t.name.clone()).collect()
}

/// Loads each appearance's default, custom themes, then the bundled and
/// Ghostty themes, with the label every theme shows.
pub fn load_all_themes() -> (Vec<Theme>, Vec<Theme>, BTreeMap<String, String>) {
    load_theme_files(themes::listing(), user_themes_dir().as_deref())
}

pub(crate) fn load_theme_files(
    files: BTreeMap<String, themes::Listed>,
    user_dir: Option<&Path>,
) -> (Vec<Theme>, Vec<Theme>, BTreeMap<String, String>) {
    let mut light = vec![Theme::paper()];
    let mut dark = vec![Theme::kiln()];
    let mut catalog: Vec<_> = files.into_iter().collect();
    let is_user = |listed: &themes::Listed| matches!(listed, themes::Listed::File(path) if path.parent() == user_dir);
    catalog.sort_by_key(|(_, listed)| !is_user(listed));
    let mut read: Vec<themes::Source> = Vec::new();
    for (name, listed) in catalog {
        let (text, origin) = match &listed {
            themes::Listed::Bundled(text) => (Ok((*text).to_owned()), themes::Origin::Builtin),
            themes::Listed::File(path) => {
                (read_theme_file(path), if is_user(&listed) { themes::Origin::User } else { themes::Origin::Ghostty })
            }
        };
        if let Ok(text) = text {
            // Only the label needs the text, so it is not kept beside the theme.
            read.push(themes::Source {
                imported: text.lines().next() == Some(themes::IMPORT_MARKER),
                origin,
                name: name.clone(),
            });
            let t = themes::parse(&name, &text);
            if t.dark {
                dark.push(t);
            } else {
                light.push(t);
            }
        }
    }
    let labels = themes::labels(&read);
    (light, dark, labels)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::settings::Settings;

    #[test]
    fn confirmation_version_detects_an_edited_created_or_replaced_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Theme");
        assert_eq!(ThemeFileVersion::at(&path).unwrap(), None);
        fs::write(&path, "before").unwrap();
        let initial = ThemeFileVersion::at(&path).unwrap().unwrap();
        assert_eq!(ThemeFileVersion::at(&path).unwrap(), Some(initial));
        fs::write(&path, "edited").unwrap();
        let edited = ThemeFileVersion::at(&path).unwrap().unwrap();
        assert_ne!(initial, edited);
        let replacement = dir.path().join("replacement");
        fs::write(&replacement, "edited").unwrap();
        fs::rename(replacement, &path).unwrap();
        assert_ne!(ThemeFileVersion::at(&path).unwrap(), Some(edited));
        fs::remove_file(&path).unwrap();
        assert_eq!(ThemeFileVersion::at(&path).unwrap(), None);
    }

    #[test]
    fn the_highlight_rows_show_only_while_the_highlight_is_on() {
        let on = Settings { highlight_active_pane: true, ..Settings::default() };
        assert!(highlight_rows_shown(&on));
        let off = Settings { highlight_active_pane: false, ..Settings::default() };
        assert!(!highlight_rows_shown(&off));
    }

    #[test]
    fn nav_history_tracks_push_back_forward_and_truncates_future() {
        let mut h = NavHistory::new(Page::Section(Section::Server));
        assert!(!h.can_back());
        assert!(!h.can_forward());

        h.push(Page::Section(Section::Server));
        assert!(!h.can_back(), "duplicate current page should not push");

        h.push(Page::Section(Section::Interface));
        h.push(Page::Tabs);
        assert_eq!(h.current(), Page::Tabs);
        assert_eq!(h.current().parent_section(), Section::Interface);
        assert!(h.can_back());
        assert!(!h.can_forward());

        assert_eq!(h.back(), Some(Page::Section(Section::Interface)));
        assert!(h.can_forward());
        assert_eq!(h.back(), Some(Page::Section(Section::Server)));
        assert_eq!(h.back(), None);

        assert_eq!(h.forward(), Some(Page::Section(Section::Interface)));
        h.push(Page::Section(Section::Themes));
        assert!(!h.can_forward(), "pushing after back truncates stale forward stack");
        assert_eq!(h.current(), Page::Section(Section::Themes));
    }

    #[test]
    fn sidebar_groups_follow_the_macs_page_order() {
        let order: Vec<(u8, Section)> = Section::ALL.into_iter().map(|s| (s.group(), s)).collect();
        assert_eq!(
            order,
            [
                (0, Section::Server),
                (1, Section::General),
                (1, Section::RemoteHosts),
                (2, Section::Interface),
                (2, Section::Themes),
                (3, Section::Terminal),
                (3, Section::Shortcuts),
                (3, Section::Integrations),
                (3, Section::Notifications),
                (4, Section::Developer),
            ]
        );
        assert_eq!(Section::parse("general"), Some(Section::General));
    }

    #[test]
    fn settings_opens_on_the_last_page_or_the_one_it_was_asked_for() {
        let themes = Some(Page::Section(Section::Themes));
        let shortcuts = Some(Page::Section(Section::Shortcuts));
        assert_eq!(page_on_invoke(None, false, None), Some(Page::Section(Section::General)));
        assert_eq!(page_on_invoke(None, false, themes), themes);
        assert_eq!(page_on_invoke(Some(Section::Shortcuts), false, themes), shortcuts);
        assert_eq!(page_on_invoke(Some(Section::Shortcuts), true, themes), shortcuts);
        assert_eq!(page_on_invoke(None, true, themes), None, "an open window keeps its page");
    }

    #[test]
    fn parse_fc_families_takes_first_alias_dedupes_and_sorts() {
        let text = "JetBrains Mono NL,JetBrains Mono NL Light\nDejaVu Sans Mono,DejaVu Sans Mono Book\n\nHack\nHack,Hack Nerd Font\nAdwaita Mono\nNoto Color Emoji\n";
        assert_eq!(parse_fc_families(text), vec!["Adwaita Mono", "DejaVu Sans Mono", "Hack", "JetBrains Mono NL"]);
        assert!(parse_fc_families("\n  \n").is_empty());
    }

    #[test]
    fn font_choices_group_monospaced_first_then_every_other_family() {
        let mono = vec!["Hack".to_owned(), "JetBrains Mono".to_owned()];
        let all = vec!["Hack".to_owned(), "Inter".to_owned(), "JetBrains Mono".to_owned(), "Noto Sans".to_owned()];
        let values = font_choice_values(&mono, &all);
        let names: Vec<&str> = values.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(names, ["Hack", "JetBrains Mono", "Inter", "Noto Sans"]);
    }

    #[test]
    fn the_font_picker_lists_each_family_once_and_searches_without_case() {
        let installed = vec!["Inter".to_owned(), "inter".to_owned(), "Noto Sans".to_owned(), "Hack".to_owned()];
        let mono = vec!["Hack".to_owned(), "JetBrains Mono".to_owned()];
        assert_eq!(picker_fonts(false, &installed, &mono, ""), ["Hack", "Inter", "Noto Sans"]);
        assert_eq!(picker_fonts(true, &installed, &mono, ""), ["Hack", "JetBrains Mono"]);
        assert_eq!(picker_fonts(false, &installed, &mono, "NO"), ["Noto Sans"]);
        assert_eq!(picker_fonts(true, &installed, &mono, "inter"), Vec::<String>::new());
    }

    /// fontconfig packs a named instance above the collection face; the face
    /// is the low half, which is what the font's directory is indexed by.
    #[test]
    fn face_index_keeps_the_collection_face_and_drops_the_instance() {
        assert_eq!(face_index(0x0001_0000), 0);
        assert_eq!(face_index(0x0002_0001), 1);
        assert_eq!(face_index(0x0002_0003), 3);
        assert_eq!(face_index(7), 7);
    }

    #[test]
    fn bold_weights_offer_static_faces_or_the_variable_range_and_keep_a_missing_weight() {
        let face = |weight, italic| FontFaceInfo { weight, italic, style: "Lab".into() };
        let faces = [face(700, false), face(350, false), face(700, true)];
        assert_eq!(bold_weights(None, Some(&faces), Some(600)), [None, Some(350), Some(600), Some(700)]);
        assert_eq!(bold_weights(Some((350, 550)), None, None), [None, Some(350), Some(400), Some(500), Some(550)]);
        assert_eq!(bold_weights(None, None, None).len(), 10);
    }

    #[test]
    fn a_weight_axis_is_read_from_the_face_table_directory_only() {
        let single = sfnt_with_fvar(100, 900);
        let mut cursor = std::io::Cursor::new(single);
        let table = read_fvar_table(&mut cursor, face_index(0x0001_0000)).unwrap();
        assert_eq!(fvar_weight_axis(&table), Some((100, 900)));

        let collection = ttc(vec![sfnt_with_fvar(100, 900), sfnt_with_fvar(250, 750)]);
        let mut cursor = std::io::Cursor::new(collection);
        let table = read_fvar_table(&mut cursor, face_index(0x0002_0001)).unwrap();
        assert_eq!(fvar_weight_axis(&table), Some((250, 750)));
        assert!(read_fvar_table(&mut cursor, 2).is_none(), "no face past the collection");

        let mut cursor = std::io::Cursor::new(vec![0u8; 12]);
        assert!(read_fvar_table(&mut cursor, 0).is_none(), "a font without an fvar table");
    }

    #[test]
    fn the_weight_stepper_takes_the_axis_or_a_saved_weight() {
        assert_eq!(weight_stepper(Some((200, 700)), 400), (200, 700, true));
        assert_eq!(weight_stepper(None, 400), (100, 900, false));
        assert_eq!(weight_stepper(None, 300), (100, 900, true), "a saved weight can return to 400");
    }

    /// The lines `fc-list` prints for a family, as the menu needs them: by
    /// weight with each upright face before its italic, and one face per
    /// weight and slant.
    #[test]
    fn installed_faces_are_listed_by_weight_and_slant_once_each() {
        let family = "Face Fixture Mono";
        let text = [
            "Face Fixture Mono\tBold\t200\t0\t0",
            "Face Fixture Mono\tItalic\t80\t100\t0",
            "Face Fixture Mono\tRegular\t80\t0\t0",
            "Face Fixture Mono\tLight\t50\t0\t0",
            "Face Fixture Mono\tLight Italic\t50\t100\t0",
            "Face Fixture Mono\tThin\t0\t0\t0",
            // Names fontconfig matched instead of the family's own.
            "Other Family\tRegular\t80\t0\t0",
            // Named instances are points on a variable face, not faces.
            "Face Fixture Mono\tBook\t55\t0\t65536",
        ]
        .join("\n");
        let faces = parse_fc_faces(&text, family).unwrap();
        let listed: Vec<(&str, u16, bool)> =
            faces.iter().map(|face| (face.style.as_str(), face.weight, face.italic)).collect();
        assert_eq!(
            listed,
            [
                ("Thin", 100, false),
                ("Light", 300, false),
                ("Light Italic", 300, true),
                ("Regular", 400, false),
                ("Italic", 400, true),
                ("Bold", 700, false),
            ]
        );
    }

    /// `fc-list`'s own output for installed families: a style is printed with
    /// its aliases and a weight can be a fraction. A Book keeps the weight it
    /// reports, below its Regular, and a name that shares a weight and slant
    /// with another is the one a renderer reports for it.
    #[test]
    fn real_fontconfig_lines_keep_each_faces_own_weight() {
        // Red Hat Text and URW Gothic, verbatim from `fc-list`.
        let red_hat_text = [
            "Red Hat Text\tBold\t200\t0\t0",
            "Red Hat Text\tBold Italic\t200\t100\t0",
            "Red Hat Text,Red Hat Text Italic\tItalic,Regular\t80\t100\t0",
            "Red Hat Text,Red Hat Text SemiBold\tSemiBold,Regular\t186.4\t0\t0",
            "Red Hat Text\tRegular\t80\t0\t0",
        ]
        .join("\n");
        let faces = parse_fc_faces(&red_hat_text, "Red Hat Text").unwrap();
        let listed: Vec<(&str, u16, bool)> =
            faces.iter().map(|face| (face.style.as_str(), face.weight, face.italic)).collect();
        assert_eq!(
            listed,
            [
                ("Regular", 400, false),
                ("Italic", 400, true),
                ("SemiBold", 632, false),
                ("Bold", 700, false),
                ("Bold Italic", 700, true),
            ]
        );

        // URW Gothic's Book is 75 and comes in a second variant at 80, so
        // both stay; and a family with a Book and a Regular keeps them apart.
        let books = [
            "URW Gothic\tBook\t75\t0\t0",
            "URW Gothic\tBook\t80\t0\t0",
            "URW Gothic\tBook Oblique\t75\t110\t0",
            "URW Gothic\tBook Oblique\t80\t110\t0",
        ]
        .join("\n");
        let faces = parse_fc_faces(&books, "URW Gothic").unwrap();
        let listed: Vec<(&str, u16, bool)> =
            faces.iter().map(|face| (face.style.as_str(), face.weight, face.italic)).collect();
        assert_eq!(
            listed,
            [("Book", 350, false), ("Book Oblique", 350, true), ("Book", 400, false), ("Book Oblique", 400, true),]
        );
        let book_and_regular = ["Book Fixture\tBook\t75\t0\t0", "Book Fixture\tRegular\t80\t0\t0"].join("\n");
        let faces = parse_fc_faces(&book_and_regular, "Book Fixture").unwrap();
        let listed: Vec<(&str, u16)> = faces.iter().map(|face| (face.style.as_str(), face.weight)).collect();
        assert_eq!(listed, [("Book", 350), ("Regular", 400)], "a Book stays lighter than its Regular");
    }

    #[test]
    fn one_face_per_weight_and_slant_keeps_the_regular_name() {
        let text = [
            "Preference Fixture\tBook\t80\t0\t0",
            "Preference Fixture\tRegular\t80\t0\t0",
            "Preference Fixture\tOblique\t80\t100\t0",
            "Preference Fixture\tItalic\t80\t100\t0",
        ]
        .join("\n");
        let faces = parse_fc_faces(&text, "Preference Fixture").unwrap();
        let styles: Vec<&str> = faces.iter().map(|face| face.style.as_str()).collect();
        assert_eq!(styles, ["Regular", "Italic"]);
    }

    #[test]
    fn a_variable_family_has_no_face_list() {
        assert_eq!(parse_fc_faces("Noto Sans\t\t[80 200]\t0\t0", "Noto Sans"), None);
        assert_eq!(parse_fc_faces("Noto Sans\tBold\t200\t0\t262144", "Noto Sans"), None);
        assert_eq!(parse_fc_faces("", "Noto Sans"), None);
        assert_eq!(parse_fc_faces("Other\tRegular\t80\t0\t0", "Noto Sans"), None);
    }

    /// Fontconfig's own scale, including the fractions it reports, read as
    /// the OpenType weights a renderer picks faces by.
    #[test]
    fn fontconfig_weights_read_as_open_type_ones() {
        for (fontconfig, weight) in [
            ("0", 100),
            ("40", 200),
            ("50", 300),
            ("55", 310),
            ("75", 350),
            ("80", 400),
            ("100", 500),
            ("152", 565),
            ("180", 600),
            ("186.4", 632),
            ("200", 700),
            ("205", 800),
            ("210", 900),
            // Past the scale, and a fraction inside a stop.
            ("999", 900),
            ("79.5", 395),
        ] {
            assert_eq!(weight_class(fontconfig), Some(weight), "{fontconfig}");
        }
        assert_eq!(weight_class("[0 210]"), None, "a range is an axis, not one face's weight");
        assert_eq!(weight_class(""), None);
        assert_eq!(weight_class("bold"), None);
    }

    #[test]
    fn weight_axes_are_cached_per_family() {
        let static_family = "Rex Test Static Family";
        assert_eq!(cached_weight_axis(static_family), None);
        remember_weight_axis(static_family, None);
        assert_eq!(cached_weight_axis(static_family), Some(None));

        let variable_family = "Rex Test Variable Family";
        remember_weight_axis(variable_family, Some((200, 800)));
        assert_eq!(cached_weight_axis("rex test variable family"), Some(Some((200, 800))));
    }

    /// A minimal sfnt with one `fvar` table holding a single `wght` axis.
    fn sfnt_with_fvar(min: u16, max: u16) -> Vec<u8> {
        let fvar = fvar_table(min, max);
        let mut font = Vec::new();
        font.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        font.extend_from_slice(&1u16.to_be_bytes());
        font.extend_from_slice(&[0u8; 6]);
        font.extend_from_slice(b"fvar");
        font.extend_from_slice(&0u32.to_be_bytes());
        font.extend_from_slice(&((12 + 16) as u32).to_be_bytes());
        font.extend_from_slice(&(fvar.len() as u32).to_be_bytes());
        font.extend_from_slice(&fvar);
        font
    }

    fn fvar_table(min: u16, max: u16) -> Vec<u8> {
        let fixed = |value: u16| i32::from(value) << 16;
        let mut table = Vec::new();
        table.extend_from_slice(&1u16.to_be_bytes());
        table.extend_from_slice(&0u16.to_be_bytes());
        table.extend_from_slice(&16u16.to_be_bytes());
        table.extend_from_slice(&2u16.to_be_bytes());
        table.extend_from_slice(&1u16.to_be_bytes());
        table.extend_from_slice(&20u16.to_be_bytes());
        table.extend_from_slice(&0u16.to_be_bytes());
        table.extend_from_slice(&8u16.to_be_bytes());
        table.extend_from_slice(b"wght");
        table.extend_from_slice(&fixed(min).to_be_bytes());
        table.extend_from_slice(&fixed(400).to_be_bytes());
        table.extend_from_slice(&fixed(max).to_be_bytes());
        table.extend_from_slice(&0u16.to_be_bytes());
        table.extend_from_slice(&256u16.to_be_bytes());
        table
    }

    fn ttc(faces: Vec<Vec<u8>>) -> Vec<u8> {
        let mut collection = Vec::new();
        collection.extend_from_slice(b"ttcf");
        collection.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        collection.extend_from_slice(&(faces.len() as u32).to_be_bytes());
        let mut offset = 12 + 4 * faces.len() as u32;
        for face in &faces {
            collection.extend_from_slice(&offset.to_be_bytes());
            offset += face.len() as u32;
        }
        for face in faces {
            collection.extend_from_slice(&face);
        }
        collection
    }

    #[test]
    fn edited_ghostty_theme_round_trips_all_terminal_colors() {
        let name = "Midnight Slate";
        let mut edited = Theme {
            name: name.into(),
            bg: 0x10141a,
            fg: 0xe6edf3,
            cursor: 0x3b82f6,
            cursor_text: 0x010203,
            cursor_text_explicit: true,
            selection: 0x264f78,
            selection_text: 0xf5eedc,
            selection_tinted: false,
            ..Theme::kiln()
        };
        for (i, c) in edited.ansi.iter_mut().enumerate() {
            *c = i as u32 * 0x10203;
        }
        let edited = themes::recolor(&edited);
        let content = format_ghostty_theme(&edited);
        assert_eq!(content.lines().count(), 23);
        assert!(content.contains("palette-generate = true\n"));
        assert!(!content.contains(themes::FROZEN_PALETTE_BEGIN));
        assert!(!content.contains(themes::EXTENDED_PALETTE_OPT_OUT));
        assert_eq!(themes::parse(name, &content), edited);

        let dir = tempfile::tempdir().unwrap();
        let saved = save_custom_theme(dir.path(), name, &content, None).unwrap();
        assert_eq!(read_theme_import(&saved).unwrap(), (name.to_owned(), edited, content));
    }

    #[test]
    fn formatting_a_partial_theme_preserves_inherited_selection_and_cursor_ink() {
        let name = "Partial";
        let theme = themes::parse(name, "background = #151515\nselection-background = #abcdef\n");
        let content = format_ghostty_theme(&theme);
        assert!(!content.contains("selection-foreground"));
        assert!(!content.contains("cursor-text"));
        assert_eq!(themes::parse(name, &content), theme);
    }

    #[test]
    fn formatting_a_disabled_frozen_palette_keeps_the_base_and_sorted_overrides_separate() {
        let mut theme =
            themes::parse("Frozen", "background = #151515\nforeground = #dddddd\npalette-generate = true\n");
        let base = theme.extended_colors();
        theme.extended.regenerate = false;
        theme.extended.enabled = false;
        theme.extended.frozen_base = Some(Box::new(base));
        theme.extended.overrides.extend([(255, 0xabcdef), (232, 0xfedcba), (16, 0x123456), (231, 0x654321)]);
        let content = format_ghostty_theme(&theme);
        assert!(content.contains("palette-generate = false\n# rex-gui-extended-palette = false\n"));
        let (block, authored) = content.split_once("# rex-gui-frozen-palette-end\n").unwrap();
        let (_, baseline) = block.split_once("# rex-gui-frozen-palette-begin\n").unwrap();
        assert_eq!(baseline.lines().count(), 240);
        assert_eq!(
            authored,
            "palette = 16=#123456\npalette = 231=#654321\npalette = 232=#fedcba\npalette = 255=#abcdef\n",
        );
        assert_eq!(themes::parse(&theme.name, &content), theme);
    }

    #[test]
    fn ghostty_import_keeps_a_sparse_extended_only_file_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Sparse");
        let text = "palette = 16=#123456\npalette = 255=#ABCDEF\npalette = 256=#FFFFFF\nbackground-opacity = 0.9\n";
        fs::write(&path, text).unwrap();
        let (name, theme, content) = read_theme_import(&path).unwrap();
        assert_eq!(name, "Sparse");
        assert_eq!(content, text);
        assert_eq!(theme.extended_colors()[0], 0x123456);
        assert_eq!(theme.extended_colors()[239], 0xabcdef);
        assert_eq!(theme.extended.overrides.len(), 2);
    }

    #[test]
    fn theme_file_reads_require_regular_files() {
        use rustix::fs::{CWD, Mode, mkfifoat};

        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("Fifo");
        mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
        for path in [dir.path(), fifo.as_path(), Path::new("/dev/null")] {
            assert_eq!(read_theme_file(path).unwrap_err(), "Not a regular theme file.", "{path:?}");
        }
        assert_eq!(read_theme_import(&fifo).unwrap_err(), "Not a regular theme file.");
    }

    #[test]
    fn theme_file_reads_bound_size_and_require_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Bounded");
        let at_limit = "a".repeat(MAX_THEME_FILE_BYTES as usize);
        fs::write(&path, &at_limit).unwrap();
        assert_eq!(read_theme_file(&path).unwrap(), at_limit);

        fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"a").unwrap();
        assert_eq!(read_theme_import(&path).unwrap_err(), "Theme file exceeds the 1 MiB limit.");
        fs::write(&path, [0xff]).unwrap();
        assert!(read_theme_file(&path).is_err());
    }

    #[test]
    fn custom_theme_saving_validates_names_and_requires_overwrite_consent() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join("themes");
        for name in ["../evil", "a/b", "a\\b", "   ", "\0", "Kiln", " Paper "] {
            assert!(save_custom_theme(&dir, name, "old", None).is_err(), "{name:?}");
        }
        assert!(!dir.exists());

        let saved = save_custom_theme(&dir, "Midnight Slate", "old", None).unwrap();
        assert!(is_custom_theme_in(&dir, "Midnight Slate"));
        assert!(!is_custom_theme_in(&dir, "Missing"));
        assert!(save_custom_theme(&dir, "Midnight Slate", "new", None).unwrap_err().contains("already exists"));
        assert_eq!(fs::read_to_string(&saved).unwrap(), "old");

        let original = dir.with_file_name("original");
        fs::hard_link(&saved, &original).unwrap();
        let version = ThemeFileVersion::at(&saved).unwrap();
        assert_eq!(save_custom_theme(&dir, "Midnight Slate", "new", version).unwrap(), saved);
        assert!(save_custom_theme(&dir, "Midnight Slate", "stale", version).unwrap_err().contains("changed on disk"));
        assert_eq!(fs::read_to_string(&saved).unwrap(), "new");
        assert_eq!(fs::read_to_string(&original).unwrap(), "old");

        fs::write(dir.join("Paper"), "old").unwrap();
        fs::create_dir(dir.join("Directory")).unwrap();
        std::os::unix::fs::symlink(&original, dir.join("Link")).unwrap();
        for name in ["Paper", "Directory", "Link", "../original"] {
            assert!(!is_custom_theme_in(&dir, name));
            assert!(save_custom_theme(&dir, name, "new", ThemeFileVersion::at(&dir.join(name)).unwrap()).is_err());
        }
        assert_eq!(fs::read_to_string(&original).unwrap(), "old");
    }

    #[test]
    fn dot_prefixed_theme_destinations_are_rejected_but_interior_dots_work() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("themes");
        let content = "background = #123456\nforeground = #ffffff\n";
        for name in [".Night", " .Night ", ".", "..", ".rex-theme-example"] {
            assert_eq!(sanitize_theme_name(name), Err("Theme names cannot start with a dot."), "{name:?}");
            assert_eq!(
                save_custom_theme(&dest, name, content, None).unwrap_err(),
                "Theme names cannot start with a dot."
            );
        }
        assert!(!dest.exists());

        let saved = save_custom_theme(&dest, "Night.v2", content, None).unwrap();
        assert_eq!(saved.file_name().unwrap(), "Night.v2");
        assert_eq!(themes::load(saved.to_str().unwrap()).unwrap().bg, 0x123456);
    }

    #[test]
    fn dot_prefixed_theme_imports_reject_the_name_before_reading_contents() {
        let dir = tempfile::tempdir().unwrap();
        for filename in [".Night", ".Night.itermcolors"] {
            let path = dir.path().join(filename);
            fs::write(&path, "not a theme").unwrap();
            assert_eq!(read_theme_import(&path).unwrap_err(), "Theme names cannot start with a dot.", "{filename}");
            assert_eq!(fs::read_to_string(path).unwrap(), "not a theme");
        }
    }

    #[test]
    fn theme_saves_stage_through_a_hidden_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let temp = temp_theme_file(dir.path()).unwrap();
        let name = temp.path().file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(".rex-theme-"), "{name}");
    }

    #[test]
    fn refusing_to_save_an_unreadably_large_theme_leaves_the_original_alone() {
        let dir = tempfile::tempdir().unwrap();
        let saved = save_custom_theme(dir.path(), "Theme", "old", None).unwrap();
        let version = ThemeFileVersion::at(&saved).unwrap();
        let large = "a".repeat(MAX_THEME_FILE_BYTES as usize + 1);
        assert!(save_custom_theme(dir.path(), "Theme", &large, version).unwrap_err().contains("1 MiB limit"));
        assert_eq!(read_theme_file(&saved).unwrap(), "old");
    }

    #[test]
    fn iterm_xml_import_maps_colors_and_uses_appearance_fallbacks() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Background Color</key>
    <dict>
        <key>Alpha Component</key><real>1</real>
        <key>Blue Component</key><real>0.9</real>
        <key>Color Space</key><string>sRGB</string>
        <key>Green Component</key><real>0.95</real>
        <key>Red Component</key><real>1</real>
    </dict>
    <key>Cursor Color</key>
    <dict>
        <key>Red Component</key><real>0.1</real>
        <key>Green Component</key><real>0.2</real>
        <key>Blue Component</key><real>0.5</real>
    </dict>
    <key>Cursor Text Color</key>
    <dict>
        <key>Red Component</key><integer>1</integer>
        <key>Green Component</key><real>0.5</real>
        <key>Blue Component</key><integer>0</integer>
    </dict>
    <key>Selection Color</key>
    <dict>
        <key>Red Component</key><integer>0</integer>
        <key>Green Component</key><real>0.5</real>
        <key>Blue Component</key><integer>1</integer>
    </dict>
    <key>Selected Text Color</key>
    <dict>
        <key>Red Component</key><integer>1</integer>
        <key>Green Component</key><integer>1</integer>
        <key>Blue Component</key><integer>1</integer>
    </dict>
    <key>Ansi 0 Color</key>
    <dict>
        <key>Red Component</key><real>0.5</real>
        <key>Green Component</key><integer>0</integer>
        <key>Blue Component</key><integer>1</integer>
    </dict>
    <key>Ansi 1 Color</key>
    <dict>
        <key>Red Component</key><real>NaN</real>
        <key>Green Component</key><integer>0</integer>
        <key>Blue Component</key><integer>0</integer>
    </dict>
    <key>Ansi 15 Color</key>
    <dict>
        <key>Red Component</key><integer>1</integer>
        <key>Green Component</key><real>0.25</real>
        <key>Blue Component</key><integer>0</integer>
    </dict>
</dict>
</plist>"#;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Synthetic.iTermColors");
        fs::write(&source, xml).unwrap();
        let (name, theme, content) = read_theme_import(&source).unwrap();
        assert_eq!(name, "Synthetic");
        assert!(!theme.dark);
        assert_eq!((theme.bg, theme.fg), (0xfff2e6, Theme::paper().fg));
        assert_eq!((theme.cursor, theme.cursor_text), (0x1a3380, 0xff8000));
        assert_eq!((theme.selection, theme.selection_text), (0x0080ff, 0xffffff));
        let mut ansi = Theme::paper().ansi;
        ansi[0] = 0x8000ff;
        ansi[15] = 0xff4000;
        assert_eq!(theme.ansi, ansi);
        assert_eq!(themes::parse(&name, &content), theme);
        assert_eq!(fs::read_to_string(source).unwrap(), xml);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn iterm_theme_import_preserves_missing_cursor_and_selection_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Partial.itermcolors");
        fs::write(
            &path,
            "<plist><dict><key>Selection Color</key><dict>\
                <key>Red Component</key><real>0.5</real>\
                <key>Green Component</key><integer>0</integer>\
                <key>Blue Component</key><integer>1</integer>\
            </dict></dict></plist>",
        )
        .unwrap();
        let (name, theme, content) = read_theme_import(&path).unwrap();
        assert_eq!(theme.selection, 0x8000ff);
        assert!(theme.selection_tinted);
        assert!(!theme.cursor_text_explicit);
        assert_eq!(themes::parse(&name, &content), theme);
    }

    #[test]
    fn import_rejects_invalid_colors_and_external_xml_entities() {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in [
            ("Invalid Ghostty", "foreground = #wrong!\n# palette = 1=#123456\n"),
            ("Unrelated Ghostty", "font-size = 12\n"),
            ("Invalid.itermcolors", "<plist><dict><key>Background Color</key><string>invalid</string></dict></plist>"),
            ("Broken.itermcolors", "<plist><dict>"),
            (
                "External.itermcolors",
                r#"<!DOCTYPE plist [<!ENTITY color SYSTEM "file:///not-a-theme">]>
                <plist><dict><key>Background Color</key>&color;</dict></plist>"#,
            ),
        ] {
            let path = dir.path().join(name);
            fs::write(&path, content).unwrap();
            assert!(read_theme_import(&path).is_err(), "{name}");
        }
    }

    #[tokio::test]
    async fn only_a_missing_or_refused_direct_unix_connect_means_no_listener() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        let dir = crate::test_socket::socket_dir(&["status.sock"]);
        let socket = dir.path().join("status.sock");
        let endpoint = socket.to_str().unwrap();
        let probe = || async {
            rex_core::control::Control::connect_as(endpoint, "fixture").await.err().expect("probe should fail")
        };
        for kind in [ErrorKind::NotFound, ErrorKind::ConnectionRefused] {
            if kind == ErrorKind::ConnectionRefused {
                drop(UnixListener::bind(&socket).unwrap());
            }
            let error = probe().await.context("inspect server");
            assert_eq!(server::unix_connect_error_kind(&error), Some(kind));
            assert_eq!(error.root_cause().downcast_ref::<std::io::Error>().unwrap().kind(), kind);
            assert_eq!(ServerLiveLoad::from_error(&error).label(), "No listener");
        }

        std::fs::remove_file(&socket).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        for (status, label) in [("403 Forbidden", "Access denied"), ("404 Not Found", "Status unknown")] {
            let respond = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0; 1024];
                let _ = stream.read(&mut buf).await.unwrap();
                stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
            };
            let (error, ()) = tokio::join!(probe(), respond);
            assert_eq!(server::unix_connect_error_kind(&error), None);
            let load = ServerLiveLoad::from_error(&error);
            assert_eq!(load.label(), label);
            assert!(matches!(load, ServerLiveLoad::Unavailable { message, .. } if message.contains(&status[..3])));
        }
        for (kind, label) in [
            (ErrorKind::NotFound, "Status unknown"),
            (ErrorKind::ConnectionRefused, "Status unknown"),
            (ErrorKind::PermissionDenied, "Access denied"),
            (ErrorKind::TimedOut, "Timed out"),
        ] {
            let late = anyhow::Error::new(std::io::Error::from(kind)).context("after Unix connect");
            assert_eq!(server::unix_connect_error_kind(&late), None);
            assert_eq!(ServerLiveLoad::from_error(&late).label(), label);
        }
    }

    #[test]
    fn changed_and_revoked_ssh_keys_keep_the_host_key_warning() {
        for (problem, detail) in
            [(SshProblem::ChangedHostKey, "host key has changed"), (SshProblem::RevokedHostKey, "host key is revoked")]
        {
            let err = anyhow::Error::new(SshError { host: "fixture".into(), problem }).context("connect to Rex");
            let load = ServerLiveLoad::from_error(&err);
            assert_eq!(load.label(), "Status unknown");
            assert!(matches!(load, ServerLiveLoad::Unavailable { message, .. } if message.contains(detail)));
        }
    }

    #[tokio::test]
    async fn incompatible_welcome_preserves_the_reported_api_range() {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{
            Message,
            handshake::server::{Request, Response},
        };

        let dir = crate::test_socket::socket_dir(&["old.sock"]);
        let socket = dir.path().join("old.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let old = API_MIN_REVISION - 1;
        let respond = async {
            let (stream, _) = listener.accept().await.unwrap();
            #[allow(clippy::result_large_err)]
            let mut ws = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
                response.headers_mut().insert("Sec-WebSocket-Protocol", control::CONTROL_SUBPROTOCOL.parse().unwrap());
                Ok(response)
            })
            .await
            .unwrap();
            let _hello = ws.next().await.unwrap().unwrap();
            let welcome = serde_json::json!({
                "type": "welcome", "protocol": control::CONTROL_SUBPROTOCOL,
                "api_revision": old, "api_min_revision": old, "api_server_revision": old
            });
            ws.send(Message::text(welcome.to_string())).await.unwrap();
        };
        let (result, ()) = tokio::join!(control::Control::connect_as(socket.to_str().unwrap(), "fixture"), respond);
        let load = ServerLiveLoad::from_error(&result.err().expect("incompatible welcome"));
        assert_eq!(load.label(), "Incompatible server");
        assert_eq!(load.compatibility(), ServerCompatibility::Unqualified(old));
        assert!(
            matches!(load, ServerLiveLoad::Unavailable { message, .. } if message.contains(&format!("r{old}–r{old}")))
        );
    }

    #[test]
    fn server_snapshot_respects_explicit_endpoint() {
        let socket = "unix:///fixture/custom.sock";
        let snap = ServerSnapshot::detect(Some(socket));
        assert_eq!(snap.local_endpoint, socket);
        assert_eq!(snap.remote_address, None);

        for endpoint in ["https://rex.ts.net", "wss://rex.ts.net", "rex.ts.net:443", "ssh://pair-test.local"] {
            let remote = ServerSnapshot::detect(Some(endpoint));
            assert_eq!(remote.local_endpoint, endpoint);
            assert_eq!(remote.remote_address.as_deref(), Some(endpoint));
            assert_eq!(remote.pairing, Err(NOT_HERE));
        }
    }

    fn server_info_with_installation(installed: Option<InstalledBinary>) -> ServerLiveInfo {
        ServerLiveInfo {
            status: rex_core::session::ServerStatus { pid: 42, ..Default::default() },
            version: Some(rex_core::session::ServerVersion {
                rex_version: "0.1.0-preview.25".into(),
                ..Default::default()
            }),
            negotiated_revision: Some(24),
            whoami: None,
            installed,
            pairing: None,
        }
    }

    #[test]
    fn server_version_row_only_adds_a_distinct_local_installation() {
        use super::super::server_binary::InstalledVersion;

        let path = Path::new("/opt/rex/bin/rex");
        let local =
            |version| server_info_with_installation(Some(InstalledBinary { path: path.into(), version, image: None }));
        let same = local(InstalledVersion::Version("0.1.0-preview.25".into()));
        assert!(same.installed_row().is_none());
        let upgraded = local(InstalledVersion::Version("0.1.0-snapshot.2683".into()));
        assert_eq!(upgraded.installed_row(), Some((path, "0.1.0-snapshot.2683")));
        assert_eq!(local(InstalledVersion::Removed).installed_row(), Some((path, "Removed since the server started")));
        assert_eq!(local(InstalledVersion::Unknown).installed_row(), Some((path, "Unknown")));

        // Remote peers can report a PID too, but have no validated local executable.
        let remote = server_info_with_installation(None);
        assert_eq!(remote.running_version(), same.running_version());
        assert!(remote.installed_row().is_none());
    }

    #[test]
    fn server_compatibility_uses_negotiated_revision_and_only_explicit_refusals() {
        let compatible = |server_revision, negotiated_revision| {
            ServerLiveLoad::Ready(Box::new(ServerLiveInfo {
                status: rex_core::session::ServerStatus::default(),
                version: Some(rex_core::session::ServerVersion { api_revision: server_revision, ..Default::default() }),
                negotiated_revision,
                whoami: None,
                installed: None,
                pairing: None,
            }))
            .compatibility()
        };
        let ready = |negotiated_revision| compatible(31, negotiated_revision);
        assert_eq!(compatible(31, Some(31)), ServerCompatibility::Full);
        assert_eq!(compatible(41, Some(41)), ServerCompatibility::Full);
        assert_eq!(compatible(40, Some(40)), ServerCompatibility::Full);
        assert_eq!(compatible(39, Some(39)), ServerCompatibility::Full);
        assert_eq!(compatible(37, Some(37)), ServerCompatibility::Full);
        assert_eq!(compatible(39, Some(33)), ServerCompatibility::Full);
        assert_eq!(compatible(31, Some(30)), ServerCompatibility::Limited(30));
        assert_eq!(compatible(31, Some(28)), ServerCompatibility::Limited(28));
        assert_eq!(compatible(27, Some(27)).label(), "Compatible with fewer features (API r27)");
        let unavailable = |unqualified_revision| {
            ServerLiveLoad::Unavailable {
                message: "Could not connect".to_owned(),
                reason: ServerCheckFailure::Incompatible(unqualified_revision),
            }
            .compatibility()
        };
        assert_eq!(ready(Some(API_REVISION)), ServerCompatibility::Full);
        assert_eq!(ready(Some(API_MIN_REVISION)), ServerCompatibility::Limited(API_MIN_REVISION));
        assert_eq!(ready(Some(24)).label(), "Compatible with fewer features (API r24)");
        assert_eq!(unavailable(Some(API_MIN_REVISION - 1)), ServerCompatibility::Unqualified(API_MIN_REVISION - 1));
        assert_eq!(unavailable(Some(API_MIN_REVISION)), ServerCompatibility::Unknown);
        assert_eq!(unavailable(None), ServerCompatibility::Unknown);
        assert_eq!(ready(None), ServerCompatibility::Unknown);
        assert_eq!(ready(Some(API_MIN_REVISION - 1)), ServerCompatibility::Unqualified(API_MIN_REVISION - 1));
        assert_eq!(ready(Some(API_REVISION)).label(), "Fully compatible with the current app version");
        assert_eq!(
            ready(Some(API_MIN_REVISION)).label(),
            format!("Compatible with fewer features (API r{API_MIN_REVISION})")
        );
        assert_eq!(
            unavailable(Some(API_MIN_REVISION - 1)).label(),
            format!("Not qualified (server API r{}; requires r{API_MIN_REVISION} or newer)", API_MIN_REVISION - 1)
        );
    }

    #[test]
    fn server_uptime_wording_and_refresh_boundaries() {
        let timestamp = "2026-01-01T00:00:00Z";
        let start = crate::activity::parse_rfc3339(timestamp).unwrap();
        for (seconds, label) in [
            (0, "Running for 0s"),
            (59, "Running for 59s"),
            (60, "Running for 1m"),
            (3_599, "Running for 59m"),
            (3_600, "Running for 1h 0m"),
            (5_880, "Running for 1h 38m"),
            (93_660, "Running for 1d 2h 1m"),
        ] {
            assert_eq!(format_server_uptime(timestamp, start + Duration::from_secs(seconds)), label);
        }
        assert_eq!(format_server_uptime("invalid", start), "Running");
        assert_eq!(format_server_uptime(timestamp, start - Duration::from_secs(1)), "Running");
        for (elapsed_ms, next_ms) in [(59_750, 250), (60_000, 60_000), (3_599_500, 500), (86_400_000, 60_000)] {
            let now = start + Duration::from_millis(elapsed_ms);
            assert_eq!(next_server_uptime_update(start, now), Duration::from_millis(next_ms));
        }
    }

    #[test]
    fn stop_confirmation_separates_consequences_from_socket_and_session_count() {
        let endpoint = "unix:///run/user/1000/rex/test.sock";
        let (title, button, danger, body) = server_confirm_copy(ServerAction::Stop, endpoint);
        assert_eq!(title, "Stop the Rex Server?");
        assert_eq!(button, "Stop");
        assert!(danger);
        assert_eq!(
            body,
            "All processes running on Rex will be stopped. Anything you have running in your sessions will be lost."
        );
        assert_eq!(stop_server_target(endpoint, Some(1)), "/run/user/1000/rex/test.sock · 1 active session");
        assert_eq!(stop_server_target(endpoint, Some(2)), "/run/user/1000/rex/test.sock · 2 active sessions");
    }

    #[test]
    fn no_server_over_ssh_has_its_own_status_and_message() {
        let target = rex_core::ssh::SshTarget::parse("lab-alpha@build-01.example.invalid").unwrap();
        let err = rex_core::ssh::no_server(&target, anyhow::anyhow!("handshake failed")).context("connect");
        assert_eq!(ServerCheckFailure::from_error(&err), ServerCheckFailure::NoServer);
        let load = ServerLiveLoad::from_error(&err);
        assert_eq!(load.label(), "No server");
        let ServerLiveLoad::Unavailable { message, .. } = load else { panic!("{load:?}") };
        assert_eq!(message, "No Rex server answered at its default socket on build-01.example.invalid.");
    }

    #[test]
    fn ssh_start_copy_names_the_host_and_socket() {
        let message = ssh_start_message("build-01.example.invalid", "/run/user/1001/rex/server.sock");
        assert_eq!(
            message,
            "Start a Rex server on build-01.example.invalid at /run/user/1001/rex/server.sock. Nothing already at that \
             path will be replaced."
        );
    }

    #[test]
    fn tailscale_confirm_copy_names_endpoint_and_consequences_for_every_action() {
        let endpoint = "/run/user/1000/rex/test.sock";
        let actions = [
            ServerAction::TailscaleEnable,
            ServerAction::TailscaleDisable,
            ServerAction::TailscaleSetLimitAccess { limit_to_account: true },
            ServerAction::TailscaleSetLimitAccess { limit_to_account: false },
            ServerAction::TailscaleLogin,
            ServerAction::TailscaleLogout,
            ServerAction::TailscaleRename,
        ];
        for action in actions {
            let (title, button, _, body) = server_confirm_copy(action, endpoint);
            assert!(!title.is_empty());
            assert!(!button.is_empty());
            assert!(body.contains(endpoint), "{action:?} missing endpoint in: {body}");
        }
    }
}
