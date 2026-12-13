use std::{collections::HashMap, path::Path, time::SystemTime};

use gpui_kit::{App, Context, EntityId, Global, Window, WindowHandle};
use rex_core::{
    hosts::{self, HomeEndpointIssue, HomeResolution, HostListResponse, HostPutResponse, HostsError, ServerHost},
    server,
};

use super::{Modal, SettingsWindow};
use crate::{
    home_sync::{HOME_SYNC_TIMEOUT, HOST_WRITES, HomeSyncState, HomeSyncStatus, SyncedHostMeta},
    settings::{HostIcon, RemoteHost, Settings},
    workspace::{
        Workspace,
        attach_failure::{endpoint_host_label, endpoint_without_query_or_fragment},
        workspace_windows,
    },
};

pub(super) const INVALID_HOST_ADDRESS: &str =
    "That address isn't valid. Enter a host such as rex.your-tailnet.ts.net or ssh://studio.";

const SAVED: &str = "Saved host";
const LOCAL_USER_INFO: &str = "Saved locally — the home host list can't store a user name; put it in ~/.ssh/config";
const LOCAL_OFFLINE: &str = "Home unreachable — saved locally";
const DUPLICATE: &str = "That host is already in the list.";
const UNKNOWN_OUTCOME: &str = "The host may have been saved. Refresh the home host list before trying again.";
pub(super) const EDIT_UNKNOWN: &str = "Your changes may have been saved. Refresh the host list before editing again.";
pub(super) const REMOVE_UNKNOWN: &str = "The host may have been removed. Refresh the host list before trying again.";

#[derive(Clone)]
struct Draft {
    name: String,
    address: String,
    icon: HostIcon,
    /// Whether the name came from the address rather than from a field the
    /// user typed in, which decides whether a server-side clash can be
    /// settled by numbering it.
    derived: bool,
}

impl Draft {
    fn parse(name: Option<&str>, address: String, icon: HostIcon) -> Result<Self, String> {
        let name = name.map(str::trim);
        if name == Some("") {
            return Err("Enter a name for this host.".to_owned());
        }
        let address = address.trim().to_owned();
        if let Some(error) = host_address_error(&address) {
            return Err(error.to_owned());
        }
        let derived = name.is_none();
        let name = name.map_or_else(|| auto_label(&address), str::to_owned);
        Ok(Self { name, address, icon, derived })
    }
}

pub(super) fn host_address_error(address: &str) -> Option<&'static str> {
    let error = server::check_address(address).err()?;
    Some(error.downcast_ref::<server::AddressRefusal>().map_or(INVALID_HOST_ADDRESS, |reason| reason.message()))
}

fn auto_label(address: &str) -> String {
    let endpoint = endpoint_without_query_or_fragment(address);
    let label = if server::is_local(address) {
        let target = endpoint.strip_prefix("unix://").unwrap_or(endpoint).trim_end_matches('/');
        target.rsplit('/').next().unwrap_or_default().to_owned()
    } else if endpoint != address {
        endpoint_host_label(endpoint).unwrap_or_default()
    } else {
        let target = address.split_once("://").map_or(address, |(_, rest)| rest).trim_end_matches('/');
        let (authority, path) = target.split_once('/').unwrap_or((target, ""));
        let host = authority.rsplit('@').next().unwrap_or(authority);
        if path.is_empty() { host.to_owned() } else { format!("{host}/{path}") }
    };
    let short = label.trim().chars().take(64).collect::<String>();
    if short.is_empty() { "Remote Host".to_owned() } else { short.trim_end().to_owned() }
}

fn check_duplicate(rows: &[RemoteHost], address: &str) -> Result<(), String> {
    if rows.iter().any(|host| server::same_server(&host.address, address)) { Err(DUPLICATE.to_owned()) } else { Ok(()) }
}

struct HomeTarget {
    endpoint: String,
    canonical: String,
}

enum Route {
    Local(&'static str),
    Home(HomeTarget),
}

fn route(draft: &Draft, settings: &Settings, home: &HomeSyncState, local_server: &str) -> Result<Route, String> {
    match hosts::check_home_endpoint(&draft.address) {
        Err(HomeEndpointIssue::SshUserInfo | HomeEndpointIssue::UrlUserInfo) => {
            return Ok(Route::Local(LOCAL_USER_INFO));
        }
        Err(HomeEndpointIssue::UnixSocket) => {
            return Ok(Route::Local("Saved locally (socket paths stay on this computer)"));
        }
        Ok(()) => {}
    }
    if matches!(
        home.status,
        HomeSyncStatus::Unsupported | HomeSyncStatus::MalformedHome(_) | HomeSyncStatus::PausedHome
    ) {
        return Ok(Route::Local(SAVED));
    }
    let endpoint = home.home_endpoint.clone().or_else(|| match hosts::resolve_home(local_server) {
        HomeResolution::Configured { endpoint, .. } => Some(endpoint),
        HomeResolution::Malformed { .. } => None,
    });
    let Some(endpoint) = endpoint else { return Ok(Route::Local(SAVED)) };
    let is_local = server::same_server(&endpoint, local_server);
    if !is_local && settings.is_host_paused(&endpoint) {
        return Ok(Route::Local(SAVED));
    }
    validate_shared_name(&draft.name)?;
    Ok(Route::Home(HomeTarget { canonical: server::canonical_address(&endpoint), endpoint }))
}

pub(super) fn validate_shared_name(name: &str) -> Result<(), String> {
    if hosts::is_this_computer_label(name) {
        return Err("This Computer is reserved for the local server. Enter a different name.".to_owned());
    }
    if name.chars().count() > 64 {
        return Err("Host names can be at most 64 characters.".to_owned());
    }
    Ok(())
}

enum HomeReply {
    Saved(Box<HostPutResponse>),
    Local(&'static str),
    Unknown(Option<Box<HostListResponse>>),
}

fn home_conflict(list: &HostListResponse, draft: &Draft) -> Option<&'static str> {
    if list.hosts.iter().flat_map(|h| &h.endpoints).any(|ep| server::same_server(ep, &draft.address)) {
        Some(DUPLICATE)
    } else if list.hosts.iter().any(|h| h.label.trim().eq_ignore_ascii_case(&draft.name)) {
        Some("Another host on the server already uses that name.")
    } else {
        None
    }
}

/// The next name the server doesn't have yet, so an address-derived name
/// still gets saved rather than sending the user to Settings to edit it.
fn free_label(list: &HostListResponse, base: &str) -> String {
    let taken = |name: &str| list.hosts.iter().any(|h| h.label.trim().eq_ignore_ascii_case(name));
    let fit = |suffix: &str| {
        let room = 64 - suffix.chars().count();
        format!("{}{suffix}", base.trim().chars().take(room).collect::<String>().trim_end())
    };
    if !taken(&fit("")) {
        return fit("");
    }
    (2..).map(|n| fit(&format!(" {n}"))).find(|name| !taken(name)).unwrap_or_else(|| fit(""))
}

fn home_error(err: HostsError, writing: bool) -> Result<HomeReply, String> {
    match err {
        HostsError::Unsupported => Ok(HomeReply::Local(SAVED)),
        HostsError::UserInfoRejected => Ok(HomeReply::Local(LOCAL_USER_INFO)),
        // A failure that never reached the server wrote nothing, whether it
        // was a read or a write, so the list is as it was.
        HostsError::Connect(_) if !writing => Ok(HomeReply::Local(LOCAL_OFFLINE)),
        HostsError::Connect(_) => Err(err.user_message()),
        HostsError::UnconfirmedWrite { fresh_list } => Ok(HomeReply::Unknown(fresh_list)),
        HostsError::Unanswered(_) if !writing => Ok(HomeReply::Local(LOCAL_OFFLINE)),
        err => Err(err.user_message()),
    }
}

async fn add_to_home(endpoint: String, label: Option<String>, mut draft: Draft) -> Result<HomeReply, String> {
    let label = label.as_deref();
    let fresh = match hosts::list_endpoint(&endpoint, "rex-gui", label, HOME_SYNC_TIMEOUT).await {
        Ok(list) => list,
        Err(err) => return home_error(err, false),
    };
    if let Some(reason) = home_conflict(&fresh, &draft) {
        if reason == DUPLICATE || !draft.derived {
            return Err(reason.to_owned());
        }
        draft.name = free_label(&fresh, &draft.name);
    }
    let payload = hosts::build_put_payload(
        None,
        None,
        &draft.name,
        &draft.address,
        Some(draft.icon.key()),
        Some(label.unwrap_or("rex-gui")),
    );
    match hosts::put_endpoint(&endpoint, "rex-gui", label, payload, HOME_SYNC_TIMEOUT).await {
        Ok(response) => Ok(HomeReply::Saved(Box::new(response))),
        Err(err) => home_error(err, true),
    }
}

fn push_local(rows: &mut Vec<RemoteHost>, draft: Draft) -> Result<(), String> {
    check_duplicate(rows, &draft.address)?;
    let ts = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    rows.push(RemoteHost {
        id: format!("host-{ts}"),
        name: draft.name,
        address: draft.address,
        icon: draft.icon,
        paused: false,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    });
    Ok(())
}

fn merge_saved(rows: &mut Vec<RemoteHost>, mut row: RemoteHost) {
    // The write is confirmed. If that address appeared while it was in flight,
    // keep one row for it, as when home sync promotes a local entry.
    let matches =
        |host: &RemoteHost, row: &RemoteHost| host.id == row.id || server::same_server(&host.address, &row.address);
    row.paused = rows.iter().any(|h| h.paused && matches(h, &row));
    let mut inserted = false;
    rows.retain_mut(|h| {
        if !matches(h, &row) {
            return true;
        }
        if inserted {
            return false;
        }
        *h = row.clone();
        inserted = true;
        true
    });
    if !inserted {
        rows.push(row);
    }
}

pub(crate) fn broadcast(settings: Settings, home: Option<HomeSyncState>, cx: &mut App) {
    for handle in workspace_windows(cx) {
        let _ = handle.update(cx, |ws, window, cx| {
            if let Some(home) = &home {
                ws.sync_home_state_from_settings(home.clone(), cx);
            }
            ws.apply_settings_from_window(settings.clone(), window, cx);
        });
    }
    for handle in cx.windows().into_iter().filter_map(|w| w.downcast::<SettingsWindow>()) {
        let _ = handle.update(cx, |sw, window, cx| {
            if let Some(home) = &home {
                sw.sync_home_state_from_workspace(home.clone(), cx);
            }
            sw.sync_from_workspace(settings.clone(), window, cx);
        });
    }
}

/// The row a confirmed home save writes. The reply decides the address and
/// icon, but not a name that would read as this computer's own row.
fn saved_home_row(draft: &Draft, endpoint: &str, canonical: &str, host: &ServerHost) -> RemoteHost {
    RemoteHost {
        id: host.id.clone(),
        name: hosts::synced_name(&host.label, &draft.name),
        address: hosts::synced_endpoint(endpoint, &host.endpoints).unwrap_or_else(|| draft.address.clone()),
        icon: host.icon.as_deref().and_then(HostIcon::parse).unwrap_or(draft.icon),
        paused: false,
        home_key: Some(canonical.to_owned()),
        allow_script_questions: false,
        script_questions_identity: None,
    }
}

fn finish_home(
    path: &Path,
    draft: Draft,
    target: &HomeTarget,
    mut home: HomeSyncState,
    reply: HomeReply,
    cx: &mut App,
) -> Result<&'static str, String> {
    let HomeTarget { endpoint, canonical, .. } = target;
    match reply {
        HomeReply::Saved(response) => {
            let host = response.host;
            let row = saved_home_row(&draft, endpoint, canonical, &host);
            let snapshot = Settings::update_remote_hosts(path, |rows| {
                merge_saved(rows, row);
                Ok(())
            })
            .map_err(|err| format!("The host was saved to home. {err}"))?;
            // A put reply confirms this row, not the rest of the list. Only
            // a fresh list read should advance the hash or remove cached rows.
            home.meta.insert(host.id.clone(), SyncedHostMeta::from_server_host(endpoint, canonical, false, &host));
            broadcast(snapshot, Some(home), cx);
            Ok("Saved host to home")
        }
        HomeReply::Local(message) => finish_local(path, draft, message, cx),
        HomeReply::Unknown(Some(list)) => {
            let present =
                list.hosts.iter().flat_map(|h| &h.endpoints).any(|ep| server::same_server(ep, &draft.address));
            let snapshot = Settings::update_remote_hosts(path, |rows| {
                *rows = crate::home_sync::reconcile_single_origin(rows, endpoint, canonical, false, &list).hosts;
                Ok(())
            })
            .map_err(|err| format!("The host may have been saved. {err}"))?;
            home.apply_fresh_list(endpoint, canonical, false, &list, &snapshot.remote_hosts);
            broadcast(snapshot, Some(home), cx);
            if present {
                Ok("Save reply lost. The host is in the home host list.")
            } else {
                Err("Save reply lost. The refreshed home host list does not include this address.".to_owned())
            }
        }
        HomeReply::Unknown(None) => Err(UNKNOWN_OUTCOME.to_owned()),
    }
}

fn finish_local(path: &Path, draft: Draft, message: &'static str, cx: &mut App) -> Result<&'static str, String> {
    let snapshot = Settings::update_remote_hosts(path, |rows| push_local(rows, draft))?;
    broadcast(snapshot, None, cx);
    Ok(message)
}

enum Source {
    Settings(WindowHandle<SettingsWindow>, u64),
    Palette(WindowHandle<Workspace>, EntityId),
}

impl Source {
    fn home_state(&self, cx: &App) -> Option<HomeSyncState> {
        match self {
            Self::Settings(handle, _) => handle.read(cx).ok().map(|sw| sw.home_sync.clone()),
            Self::Palette(handle, _) => handle.read(cx).ok().map(|ws| ws.home_sync.clone()),
        }
    }

    fn finish(self, result: Result<&'static str, String>, cx: &mut App) {
        match self {
            Self::Settings(handle, save_id) => {
                let _ = handle.update(cx, |sw, _, cx| {
                    if sw.host_add_id != save_id
                        || !sw.host_saving
                        || !matches!(sw.modal, Some(Modal::Host { editing: None }))
                    {
                        return;
                    }
                    sw.host_saving = false;
                    match result {
                        Ok(message) => {
                            sw.close_modal(cx);
                            sw.toast(message, cx);
                        }
                        Err(error) => sw.host_error = Some(error),
                    }
                    cx.notify();
                });
            }
            Self::Palette(handle, input) => {
                let _ = handle.update(cx, |ws, window, cx| ws.finish_palette_host(input, result, window, cx));
            }
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) enum HostWrite {
    Add(String),
    Edit { origin: String, id: String },
    Remove { origin: String, id: String },
}

enum WriteStatus {
    Saving,
    Unknown(String),
}

#[derive(Default)]
pub(super) struct PendingWrites(HashMap<HostWrite, WriteStatus>);
impl Global for PendingWrites {}

impl PendingWrites {
    pub(super) fn message(&self, key: &HostWrite) -> Option<&'static str> {
        Some(match (key, self.0.get(key)?) {
            (HostWrite::Add(_), WriteStatus::Saving) => "That host is already being added.",
            (HostWrite::Add(_), WriteStatus::Unknown(_)) => UNKNOWN_OUTCOME,
            (HostWrite::Edit { .. }, WriteStatus::Saving) => "A save for this host is still in progress.",
            (HostWrite::Edit { .. }, WriteStatus::Unknown(_)) => EDIT_UNKNOWN,
            (HostWrite::Remove { .. }, WriteStatus::Saving) => "Removing host…",
            (HostWrite::Remove { .. }, WriteStatus::Unknown(_)) => REMOVE_UNKNOWN,
        })
    }

    pub(super) fn begin(&mut self, key: &HostWrite) -> Result<(), String> {
        if let Some(message) = self.message(key) {
            return Err(message.to_owned());
        }
        self.0.insert(key.clone(), WriteStatus::Saving);
        Ok(())
    }

    pub(super) fn finish(&mut self, key: HostWrite, unknown_origin: Option<String>) {
        if let Some(origin) = unknown_origin {
            self.0.insert(key, WriteStatus::Unknown(origin));
        } else {
            self.0.remove(&key);
        }
    }

    fn list_read(&mut self, origin: &str) {
        self.0.retain(|_, status| !matches!(status, WriteStatus::Unknown(waiting) if waiting == origin));
    }
}

pub(crate) fn home_list_read(report: &crate::home_sync::HomeFetchReport, local: &str, cx: &mut App) {
    let pending = cx.default_global::<PendingWrites>();
    if report.home_succeeded {
        pending.list_read(&report.home_canonical);
    }
    if report.local_succeeded {
        pending.list_read(&server::canonical_address(local));
    }
}

pub(super) fn refresh_host_list(cx: &mut App) {
    if let Some(handle) = workspace_windows(cx).first() {
        let _ = handle.update(cx, |ws, _, cx| ws.sync_home_hosts(true, cx));
    } else if let Some(handle) = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>()) {
        let _ = handle.update(cx, |sw, _, cx| sw.sync_home_hosts(true, cx));
    }
}

fn start_add(
    draft: Draft,
    source: Source,
    settings: &Settings,
    home: &HomeSyncState,
    local_server: &str,
    rt: Option<tokio::runtime::Handle>,
    cx: &mut App,
) -> Result<(), String> {
    if server::same_server(local_server, &draft.address) {
        return Err("That address is already listed as This Computer.".to_owned());
    }
    check_duplicate(&settings.remote_hosts, &draft.address)?;
    let path = Settings::settings_path().ok_or_else(|| "Could not find the settings file.".to_owned())?;
    let base = Settings::load_from_path_checked(&path).map_err(|err| format!("Could not read settings: {err}"))?;
    check_duplicate(&base.remote_hosts, &draft.address)?;
    let route = route(&draft, &base, home, local_server)?;
    let key = HostWrite::Add(server::canonical_address(&draft.address));
    cx.default_global::<PendingWrites>().begin(&key)?;
    server::forget_bare_host(&draft.address);
    let label = (!settings.client_label.trim().is_empty()).then(|| settings.client_label.clone());
    let home = home.clone();
    // Saving belongs to the app, not to either form's lifetime.
    cx.spawn(async move |cx| {
        let (result, unknown) = match route {
            Route::Local(message) => (cx.update(|cx| finish_local(&path, draft, message, cx)), None),
            Route::Home(target) => {
                HOST_WRITES.note_write();
                let close_ssh = rt.is_none() && target.endpoint.trim().starts_with("ssh://");
                let rx =
                    SettingsWindow::spawn_bg(rt, close_ssh, add_to_home(target.endpoint.clone(), label, draft.clone()));
                let reply = rx.await.unwrap_or(Ok(HomeReply::Unknown(None)));
                let unknown = matches!(reply, Ok(HomeReply::Unknown(None))).then(|| target.canonical.clone());
                let result = cx.update(|cx| {
                    HOST_WRITES.note_write();
                    let result = reply.and_then(|reply| {
                        let home = source.home_state(cx).unwrap_or(home);
                        finish_home(&path, draft, &target, home, reply, cx)
                    });
                    if Settings::load_from_path_checked(&path).is_ok() {
                        refresh_host_list(cx);
                    }
                    SettingsWindow::prune_after_host_rpc(&target.endpoint, cx);
                    result
                });
                (result, unknown)
            }
        };
        cx.update(|cx| {
            cx.global_mut::<PendingWrites>().finish(key, unknown);
            source.finish(result, cx);
        });
    })
    .detach();
    Ok(())
}

impl SettingsWindow {
    pub(super) fn set_host_script_questions(
        &mut self,
        host: Option<RemoteHost>,
        allowed: bool,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let result = Settings::settings_path()
                .ok_or_else(|| "Could not find the settings file.".to_owned())
                .and_then(|path| Settings::set_script_questions(&path, host.as_ref(), allowed));
            match result {
                Ok(saved) => broadcast(saved, None, cx),
                Err(err) => {
                    let _ = this.update(cx, |sw, cx| sw.toast(err, cx));
                }
            }
        });
    }

    pub(super) fn add_host(
        &mut self,
        name: Option<&str>,
        address: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.host_add_id = self.host_add_id.wrapping_add(1);
        let handle = window.window_handle().downcast::<Self>().expect("Settings window");
        let (rt, _) = Self::workspace_context(cx);
        let result = Draft::parse(name, address, self.host_icon).and_then(|draft| {
            start_add(
                draft,
                Source::Settings(handle, self.host_add_id),
                &self.data,
                &self.home_sync,
                &self.local_server,
                rt,
                cx,
            )
        });
        self.host_saving = result.is_ok();
        self.host_error = result.err();
        cx.notify();
    }
}

impl Workspace {
    pub(crate) fn save_palette_host(&mut self, address: String, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        super::host_discovery::tests::NoHostOperations::assert_allowed(cx, "palette Save");
        let Some(input) = self.palette.as_ref().map(|p| p.input.entity_id()) else { return };
        let handle = window.window_handle().downcast::<Self>().expect("workspace window");
        let result = Draft::parse(None, address, HostIcon::default()).and_then(|draft| {
            start_add(
                draft,
                Source::Palette(handle, input),
                &self.settings,
                &self.home_sync,
                &self.local_server,
                Some(self.rt.clone()),
                cx,
            )
        });
        if let Err(error) = result {
            self.finish_palette_host(input, Err(error), window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use rex_core::control::ProbeError;
    use serde_json::json;

    use super::*;

    fn draft(name: Option<&str>, address: &str) -> Result<Draft, String> {
        Draft::parse(name, address.to_owned(), HostIcon::default())
    }

    #[test]
    fn trims_explicit_fields_and_requires_valid_input() {
        let custom = draft(Some("  Server Room  "), "  ssh://studio  ").unwrap();
        assert_eq!((custom.name.as_str(), custom.address.as_str()), ("Server Room", "ssh://studio"));
        assert!(draft(Some("  "), "studio").is_err());
        assert!(draft(None, "  ").is_err());
        assert!(draft(None, "ftp://studio").is_err());
        assert_eq!(draft(None, "https://:443").err().as_deref(), Some(INVALID_HOST_ADDRESS));
    }

    #[test]
    fn derives_labels_from_address_without_credentials() {
        for (address, expected) in [
            ("rex.example.test", "rex.example.test"),
            ("https://studio.example.test:8443/", "studio.example.test:8443"),
            ("ssh://login@studio:2222/run/rex.sock", "studio:2222/run/rex.sock"),
            ("unix:///run/rex.sock", "rex.sock"),
            ("/run/user/1000/rex/server.sock", "server.sock"),
            ("./rex.sock", "rex.sock"),
        ] {
            assert_eq!(draft(None, address).unwrap().name, expected);
        }
        let long = format!("https://{}.example.test", "é".repeat(80));
        assert_eq!(draft(None, &long).unwrap().name.chars().count(), 64);
    }

    #[test]
    fn local_fallback_checks_the_latest_rows_canonically() {
        let mut rows = Vec::new();
        push_local(&mut rows, draft(None, "studio.example.test").unwrap()).unwrap();
        let duplicate = push_local(&mut rows, draft(None, "wss://STUDIO.example.test:443/").unwrap());
        assert_eq!(duplicate.unwrap_err(), DUPLICATE);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn home_guard_checks_secondary_endpoints_and_label_conflicts() {
        let list = hosts::parse_host_list_response(&json!({
            "hash": "hash",
            "hosts": [{
                "id": "studio",
                "label": "Studio",
                "endpoints": ["ssh://studio", "https://studio.example.test"]
            }]
        }))
        .unwrap();
        let alias = draft(None, "wss://STUDIO.example.test:443/").unwrap();
        assert_eq!(home_conflict(&list, &alias), Some(DUPLICATE));
        let same_name = draft(Some("sTuDiO"), "another.example.test").unwrap();
        assert_eq!(home_conflict(&list, &same_name), Some("Another host on the server already uses that name."));
    }

    #[test]
    fn confirmed_home_save_replaces_an_equivalent_row_and_keeps_pause() {
        let mut rows = Vec::new();
        push_local(&mut rows, draft(None, "studio.example.test").unwrap()).unwrap();
        rows[0].paused = true;
        let remote = RemoteHost {
            id: "synced".to_owned(),
            name: "Studio".to_owned(),
            address: "https://studio.example.test".to_owned(),
            icon: HostIcon::default(),
            paused: false,
            home_key: Some("/run/home.sock".to_owned()),
            allow_script_questions: false,
            script_questions_identity: None,
        };
        merge_saved(&mut rows, remote.clone());
        merge_saved(&mut rows, remote);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "synced");
        assert!(rows[0].paused);
    }

    #[test]
    fn host_add_reserves_the_local_name_only_for_shared_lists() {
        let local = "/var/tmp/lab.sock";
        let settings = Settings::default();
        let home = HomeSyncState { home_endpoint: Some(local.into()), ..Default::default() };
        let name = Some("THIS\u{a0} Compu\u{200b}ter");
        let shared = draft(name, "ssh://alpha.example.invalid").unwrap();
        assert_eq!(
            route(&shared, &settings, &home, local).err().as_deref(),
            Some("This Computer is reserved for the local server. Enter a different name.")
        );
        let socket = draft(name, "/var/tmp/alpha.sock").unwrap();
        assert!(matches!(route(&socket, &settings, &home, local), Ok(Route::Local(_))));
    }

    #[test]
    fn a_saved_reply_cannot_rename_a_row_to_the_local_servers_name() {
        let reply = |label: &str| {
            hosts::parse_server_host(&json!({
                "id": "studio",
                "label": label,
                "endpoints": ["https://studio.example.test"],
            }))
            .unwrap()
        };
        let draft = draft(Some("Studio"), "ssh://studio.example.test").unwrap();
        let row = saved_home_row(&draft, "https://home.example.test", "https://home.example.test", &reply("Renamed"));
        assert_eq!(row.name, "Renamed");
        let spoofed = saved_home_row(
            &draft,
            "https://home.example.test",
            "https://home.example.test",
            &reply("This Computer\u{200b}"),
        );
        assert_eq!(spoofed.name, "Studio");
        assert_eq!(spoofed.address, "https://studio.example.test");
    }

    #[test]
    fn an_unanswered_add_is_not_retried_by_either_form() {
        let address = HostWrite::Add(server::canonical_address("https://studio.example.test"));
        let mut adds = PendingWrites::default();
        adds.begin(&address).unwrap();
        assert!(adds.begin(&address).is_err());
        adds.finish(address.clone(), Some("home".into()));
        assert_eq!(adds.begin(&address).unwrap_err(), UNKNOWN_OUTCOME);
        assert!(adds.begin(&HostWrite::Add("https://another.example.test".into())).is_ok());
        // Clearing the mark tells the forms they may try; nothing is sent.
        adds.list_read("home");
        assert!(adds.begin(&address).is_ok());
    }

    #[test]
    fn a_fresh_host_list_settles_an_unanswered_add() {
        let address = HostWrite::Add(server::canonical_address("https://studio.example.test"));
        let mut adds = PendingWrites::default();
        adds.begin(&address).unwrap();
        adds.finish(address.clone(), Some("home".into()));
        assert_eq!(adds.begin(&address).unwrap_err(), UNKNOWN_OUTCOME);
        adds.list_read("home");
        assert!(adds.begin(&address).is_ok());
        // A save still in flight is not settled by someone else's read.
        adds.list_read("home");
        assert_eq!(adds.begin(&address).unwrap_err(), "That host is already being added.");
    }

    #[test]
    fn only_a_fresh_read_of_the_origin_releases_an_unconfirmed_remove() {
        let key = HostWrite::Remove { origin: "home".into(), id: "studio".into() };
        let mut pending = PendingWrites::default();
        pending.begin(&key).unwrap();
        pending.list_read("home");
        assert!(pending.begin(&key).is_err());
        pending.finish(key.clone(), Some("home".into()));
        pending.list_read("local");
        assert_eq!(pending.begin(&key).unwrap_err(), REMOVE_UNKNOWN);
        pending.list_read("home");
        pending.begin(&key).unwrap();
    }

    #[test]
    fn host_persistence_rejects_malformed_settings_and_preserves_unrelated_keys() {
        let dir = std::env::temp_dir().join(format!("rex-ox-host-add-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let update =
            || Settings::update_remote_hosts(&path, |rows| push_local(rows, draft(None, "/lab/server.sock").unwrap()));
        for malformed in ["{", "[]"] {
            std::fs::write(&path, malformed).unwrap();
            assert!(Settings::load_from_path_checked(&path).is_err());
            assert!(update().is_err());
            let before = Settings::default();
            assert!(before.save_changes_to_path(&before, &path).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), malformed);
        }
        // Rows that can't be read stop a write to the list and say which
        // one; the file is left as it was.
        for broken in [r#"{"remote_hosts":{}}"#, r#"{"remote_hosts":[{"name":"Broken"}]}"#] {
            std::fs::write(&path, broken).unwrap();
            assert!(Settings::load_from_path_checked(&path).is_err());
            assert!(update().is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        }
        std::fs::write(&path, r#"{"remote_hosts":[{"name":"Broken"}]}"#).unwrap();
        let err = update().unwrap_err();
        assert!(err.contains("row 1"), "{err}");
        let existing =
            json!({"id":"older", "name":"Older", "address":"/lab/older.sock", "icon":"future", "future_field":true});
        let other = json!({"id":"older", "name":"Other Home", "address":"/lab/other.sock", "home_key":"/home.sock", "future_field":42});
        let input = json!({"future_key":{"preserve":true},"font_family":"Fixture","remote_hosts":[existing, other]});
        std::fs::write(&path, input.to_string()).unwrap();
        assert_eq!(update().unwrap().remote_hosts.len(), 3);
        let root: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(root["future_key"]["preserve"], true);
        assert_eq!(root["font_family"], "Fixture");
        assert_eq!(root["remote_hosts"][0], input["remote_hosts"][0]);
        assert_eq!(root["remote_hosts"][1], input["remote_hosts"][1]);
        let base = Settings::load_from_path_checked(&path).unwrap();
        let mut changed = base.clone();
        changed.remote_hosts[0].paused = true;
        let mut concurrent = root;
        concurrent["remote_hosts"][0]["icon"] = json!(HostIcon::Server.key());
        let newer = json!({"id":"newer", "name":"Newer", "address":"/lab/newer.sock", "opaque":42});
        concurrent["remote_hosts"].as_array_mut().unwrap().push(newer.clone());
        std::fs::write(&path, concurrent.to_string()).unwrap();
        changed.save_changes_to_path(&base, &path).unwrap();
        let updated: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let mut expected = concurrent["remote_hosts"][0].clone();
        expected["paused"] = json!(true);
        assert_eq!(updated["remote_hosts"][0], expected);
        assert_eq!(updated["remote_hosts"][3], newer);

        let shared_id = json!({"remote_hosts":[
            {"id":"same", "name":"A", "address":"/lab/a.sock"},
            {"id":"same", "name":"B", "address":"/lab/b.sock", "paused":true, "opaque":43},
        ]});
        let base = Settings::parse_json(&shared_id);
        let mut changed = base.clone();
        changed.remote_hosts[1].paused = false;
        let mut disk = shared_id.clone();
        disk["remote_hosts"].as_array_mut().unwrap().remove(0);
        std::fs::write(&path, disk.to_string()).unwrap();
        changed.save_changes_to_path(&base, &path).unwrap();
        let updated: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        disk["remote_hosts"][0].as_object_mut().unwrap().remove("paused");
        assert_eq!(updated["remote_hosts"], disk["remote_hosts"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_theme_save_keeps_a_row_it_cannot_read() {
        let dir = std::env::temp_dir().join(format!("rex-ox-host-theme-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let broken = json!({
            "theme_dark": "Older Dark",
            "remote_hosts": [
                {"id":"fine", "name":"Fine", "address":"/lab/fine.sock"},
                {"name":"Broken"},
            ],
        });
        std::fs::write(&path, broken.to_string()).unwrap();

        // The Settings window can edit a theme, but must not rewrite rows it couldn't read.
        let base = Settings::load_from_path(&path);
        let mut themed = base.clone();
        themed.theme_dark = Some("Fixture Dark".to_owned());
        themed.save_changes_to_path(&base, &path).unwrap();
        let root: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(root["theme_dark"], "Fixture Dark");
        assert_eq!(root["remote_hosts"], broken["remote_hosts"]);

        let base = Settings::load_from_path(&path);
        let mut shortcuts = base.clone();
        shortcuts.font_family = Some("Fixture Mono".to_owned());
        shortcuts.save_changes_to_path(&base, &path).unwrap();
        let root: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(root["font_family"], "Fixture Mono");
        assert_eq!(root["remote_hosts"], broken["remote_hosts"]);

        let before = std::fs::read_to_string(&path).unwrap();
        let mut paused = Settings::load_from_path(&path);
        let base = paused.clone();
        paused.remote_hosts[0].paused = true;
        let err = paused.save_changes_to_path(&base, &path).unwrap_err();
        assert!(err.to_string().contains("row 2"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_derived_name_steps_past_names_the_server_already_has() {
        let list = hosts::parse_host_list_response(&json!({
            "hash": "hash",
            "hosts": [
                {"id": "a", "label": "Studio", "endpoints": ["https://a.example.test"]},
                {"id": "b", "label": "studio 2", "endpoints": ["https://b.example.test"]},
            ]
        }))
        .unwrap();
        assert_eq!(free_label(&list, "Studio"), "Studio 3");
        assert_eq!(free_label(&list, "Elsewhere"), "Elsewhere");
        // Numbering keeps the label within what the server stores.
        let long = "é".repeat(64);
        assert_eq!(free_label(&list, &long).chars().count(), 64);
        assert!(draft(None, "studio.example.test").unwrap().derived);
        assert!(!draft(Some("Studio"), "studio.example.test").unwrap().derived);
    }

    #[test]
    fn only_an_unanswered_write_is_reported_as_unknown() {
        // Nothing reached the server, so the list is as it was.
        let refused = HostsError::Connect(ProbeError::ConnectionRefused);
        assert!(matches!(home_error(refused.clone(), false), Ok(HomeReply::Local(LOCAL_OFFLINE))));
        assert!(matches!(home_error(refused, true), Err(error) if error == "Connection refused"));
        // A read that timed out never wrote anything either.
        let timeout = HostsError::Connect(ProbeError::TimedOut);
        assert!(matches!(home_error(timeout, false), Ok(HomeReply::Local(LOCAL_OFFLINE))));
        // Only a write whose answer never came is unknown.
        assert!(matches!(
            home_error(HostsError::UnconfirmedWrite { fresh_list: None }, true),
            Ok(HomeReply::Unknown(None))
        ));
    }
}
