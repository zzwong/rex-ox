//! Settings > Server: reads server status, version and identity over the
//! control socket, gates local server and Tailscale changes behind confirmation
//! sheets, and edits this client's label.

mod actions;
mod devices;
mod dialogs;
mod live_load;
mod pairing;
mod start;
mod status;

use live_load::*;

use std::time::{Duration, Instant, SystemTime};

use gpui_kit::{prelude::*, *};
use rex_core::{
    control::Control,
    server,
    session::{
        self, DeviceId, PairedDevice, PairingFailure, PairingStatus, TailscaleHttpsState, TailscaleState,
        TailscaleStatus, validate_client_label, validate_tailscale_hostname,
    },
};
use serde_json::json;

use super::{
    PairRequest, SettingsWindow,
    kit::{self, ButtonStyle, TileSize, text_field_box},
    listeners::{LISTENER_LIMIT, ListenerRow, display_address, reported_listeners},
    model,
    model::{
        Modal, Page, PairingPolicy, RetainedPairing, Section, ServerAction, ServerCheckFailure, ServerCompatibility,
        ServerLiveInfo, ServerLiveLoad, ServerSnapshot, StartOffer, format_server_uptime, next_server_uptime_update,
        server_confirm_copy, ssh_start_message, stop_server_target,
    },
    pairing_sheet::{ChoiceAction, PairingSheet, SENTENCE_TUNNEL, SheetPhase, approved_copy, link_expiry_note},
    server_binary::read_local_installation,
};
use crate::{
    glyphs::{self, Glyph, Grid},
    server_start::{self, Failure, Launcher, Plan},
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::write_explicit_clipboard,
};

const CHECKING_SERVER_STATUS: &str = "Checking…";
const STARTING_SERVER: &str = "Starting…";
const CONFIRM_POLL: Duration = Duration::from_millis(200);
const FOUND_SERVER: &str = "Another Rex server was already answering at the socket, so Start Server didn't start one.";
const OTHER_SERVER: &str = "A Rex server is answering, but Start Server couldn't confirm it's the one it started.";

/// Which server answered after a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answered {
    /// The server this start launched.
    Ours,
    /// A server that was already at the socket, so nothing was launched.
    Found,
    /// A server the launch may or may not have started: its build or start
    /// time didn't match.
    Other,
}

struct LiveRead {
    info: ServerLiveInfo,
    pairing_policy: Option<PairingPolicy>,
}

enum ServerOpResult {
    Stopped,
    Updated { toast: &'static str, info: Box<LiveRead> },
}

enum RemoveOutcome {
    Removed(PairingStatus),
    Unconfirmed(anyhow::Result<Option<PairingStatus>>),
    AlreadyRemoved(anyhow::Result<Option<PairingStatus>>),
    Conflict,
    Failed,
}

fn sync_tailscale_snapshot(server_snap: &mut ServerSnapshot, ts: Option<&TailscaleStatus>) {
    server_snap.tailscale_user = ts.and_then(|t| t.account_login.clone());
    if server::is_local(&server_snap.local_endpoint) {
        server_snap.remote_address = ts.and_then(TailscaleStatus::reachable_url);
        server_snap.pairing = ts.map_or(Err("Turn on Tailscale to pair another device."), TailscaleStatus::pairing_url);
    } else {
        server_snap.pairing = Err(super::model::NOT_HERE);
    }
}

/// Whether the server that answered after a launch is the one it started.
fn answered_after_launch(info: &ServerLiveInfo, build: &str, launched: &server_start::ssh::Launched) -> Answered {
    let ours = info.running_version() == Some(build)
        && crate::activity::parse_rfc3339(&info.status.started_at).is_some_and(|at| launched.started(at));
    if ours { Answered::Ours } else { Answered::Other }
}

async fn read_live_info(ctl: &Control, background: &BackgroundExecutor, local: bool) -> anyhow::Result<LiveRead> {
    let connection = ctl.connection();
    let negotiated_revision = ctl.connection_info().map(|i| i.revision);
    let status_reply = ctl.call_on_connection(connection, "server.status", json!({})).await?;
    let status = checked_status(&status_reply)?;
    // Pairing management is local-only; remote replies never carry it.
    let pairing = local.then(|| PairingStatus::parse(&status_reply["pairing"])).flatten();
    let pairing_policy = local.then(|| PairingPolicy::parse(&status_reply)).flatten();
    let version = session::server_version(ctl).await.ok();
    let whoami = session::server_whoami(ctl).await.ok();
    anyhow::ensure!(ctl.connection() == connection, "The server connection changed while reading status.");
    let installed = read_local_installation(ctl, connection, status.pid, background).await;
    anyhow::ensure!(
        ctl.is_up() && ctl.connection() == connection,
        "The server connection changed while reading status."
    );
    Ok(LiveRead {
        info: ServerLiveInfo { status, version, negotiated_revision, whoami, installed, pairing },
        pairing_policy,
    })
}

fn remove_device_button_id(id: &DeviceId) -> SharedString {
    SharedString::from(format!("srv-remove-device-{}", id.short()))
}

fn relative_time_label(raw: &str, now: SystemTime) -> Option<String> {
    let at = crate::activity::parse_rfc3339(raw)?;
    let secs = now.duration_since(at).map_or(0, |elapsed| elapsed.as_secs());
    Some(match secs {
        0..60 => format!("{secs} s ago"),
        60..3_600 => format!("{} min ago", secs / 60),
        3_600..86_400 => format!("{} h ago", secs / 3_600),
        86_400.. => {
            let days = secs / 86_400;
            if days == 1 { "1 day ago".to_owned() } else { format!("{days} days ago") }
        }
    })
}

fn device_detail(device: &PairedDevice, now: SystemTime) -> String {
    let mut parts = vec![format!("ID {}", device.id.short())];
    if let Some(rel) = device.paired_at.as_deref().and_then(|at| relative_time_label(at, now)) {
        parts.push(format!("Paired {rel}"));
    }
    if device.connected {
        parts.push("Connected".to_owned());
    }
    parts.join(" · ")
}

fn device_accessible_label(display_name: &str, device: &PairedDevice, now: SystemTime) -> String {
    let mut label = format!("{display_name}, ID {}", device.id.short());
    if let Some(rel) = device.paired_at.as_deref().and_then(|at| relative_time_label(at, now)) {
        label.push_str(&format!(", paired {rel}"));
    }
    if device.connected {
        label.push_str(", connected");
    }
    label
}

fn waiting_title(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("“{name}” wants to pair"),
        None => "A device wants to pair".to_owned(),
    }
}

fn waiting_detail(requested_at: &str, now: SystemTime) -> String {
    match relative_time_label(requested_at, now) {
        Some(rel) => format!("Asked {rel}"),
        None => "Asked recently".to_owned(),
    }
}

const PAIRING_NOT_OFFERED: &str = "This Rex server can't pair devices.";
const PAIRING_REMOTE: &str = "Manage paired devices from the computer that runs the server.";
const PAIRING_NOT_CONNECTED: &str = "Paired devices appear once this app connects to the server.";

enum PairedSection<'a> {
    Ready { pairing: &'a PairingStatus, policy: Option<&'a PairingPolicy> },
    Footnote(&'static str),
}

fn paired_section<'a>(
    local: bool,
    live: Option<&'a ServerLiveInfo>,
    retained: Option<&'a RetainedPairing>,
    policy: Option<&'a PairingPolicy>,
) -> PairedSection<'a> {
    if !local {
        return PairedSection::Footnote(PAIRING_REMOTE);
    }
    if let Some(info) = live {
        return match info.pairing.as_ref() {
            Some(pairing) => PairedSection::Ready { pairing, policy },
            None => PairedSection::Footnote(PAIRING_NOT_OFFERED),
        };
    }
    if let Some(retained) = retained {
        return match retained.pairing.as_ref() {
            Some(pairing) => PairedSection::Ready { pairing, policy: retained.policy.as_ref() },
            None => PairedSection::Footnote(PAIRING_NOT_OFFERED),
        };
    }
    PairedSection::Footnote(PAIRING_NOT_CONNECTED)
}

fn eligible_pairing_footnotes(pairing: &PairingStatus, policy: Option<&PairingPolicy>) -> Vec<(String, bool)> {
    let mut notes = Vec::new();
    if let Some(policy) = policy.filter(|policy| policy.turns_off_pairing()) {
        notes.push((policy.footnote().to_owned(), false));
    } else if pairing.error.is_none() {
        notes.push(("Paired devices can reach this server. Remove one to stop it.".to_owned(), false));
    }
    if let Some(error) = pairing.error.as_deref() {
        notes.push((error.to_owned(), true));
    }
    notes
}

#[derive(Debug, PartialEq, Eq)]
struct TailscaleErrorFootnote {
    text: String,
    danger: bool,
}

fn tailscale_error_footnote(status: &TailscaleStatus) -> Option<TailscaleErrorFootnote> {
    let err = status.error.as_deref()?;
    Some(if status.state == TailscaleState::Starting {
        TailscaleErrorFootnote { text: err.to_owned(), danger: false }
    } else {
        TailscaleErrorFootnote { text: format!("Tailscale error: {err}"), danger: true }
    })
}

pub(super) fn ts_state_pill(state: TailscaleState, theme: &Theme) -> Div {
    let (bg, border, fg) = match state {
        TailscaleState::Running => (alpha(theme.ok, 0.14), alpha(theme.ok, 0.35), color(theme.ok)),
        TailscaleState::Starting | TailscaleState::NeedsLogin | TailscaleState::NeedsMachineApproval => {
            let ink = theme.legible(theme.accent, [mix(theme.raised, theme.accent, 0.14)]);
            (alpha(theme.accent, 0.14), alpha(theme.accent, 0.35), color(ink))
        }
        TailscaleState::Disabled => (kit::control_bg(theme), kit::hairline(theme), color(theme.muted)),
    };
    div()
        .px(px(8.0))
        .py(px(2.5))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(state.label())
}

fn detail_address_row(kind: &str, value: String, note: Option<String>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(12.0))
        .text_size(px(12.0))
        .text_color(color(theme.muted))
        .child(div().flex_shrink_0().child(kind.to_owned()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .child(div().text_color(color(theme.text)).child(value))
                .children(note.map(|note| div().text_size(px(11.0)).child(note))),
        )
}

fn render_listener_group(load: &ServerLiveLoad, theme: &Theme, cx: &Context<SettingsWindow>) -> impl IntoElement {
    let group = div()
        .id("server-reported-listeners")
        .mt(px(4.0))
        .max_h(px(140.0))
        .overflow_y_scroll()
        .pr(super::scrollbars::TRACK_WIDTH)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .text_size(px(12.0))
        .text_color(color(theme.muted))
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Listeners reported by this server"));
    let viewport = match reported_listeners(load) {
        Ok(listeners) => group
            .children(listeners.iter().take(LISTENER_LIMIT).map(|listener| {
                let row = ListenerRow::from_listener(listener);
                detail_address_row(
                    row.kind,
                    row.bound,
                    row.configured.map(|addr| format!("Configured as {addr}")),
                    theme,
                )
            }))
            .when(listeners.len() > LISTENER_LIMIT, |group| group.child("More listeners not shown")),
        Err(message) => group.child(message),
    };
    super::scrollbars::region(viewport, theme, cx.listener(SettingsWindow::dismiss_menus_on_press))
}

impl SettingsWindow {
    fn toggle_server_details(&mut self, cx: &mut Context<Self>) {
        self.show_server_details = !self.show_server_details;
        cx.notify();
    }

    pub fn render_server_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let srv = &self.server;
        let local = server::is_local(&srv.local_endpoint);
        let busy = self.server_state.busy;
        let idle = busy.is_none();
        let live = self.server_state.ready_info();
        let server_running = live.is_some();

        let refresh_btn = self
            .secondary_button(
                "srv-refresh",
                "Refresh",
                ButtonStyle::Neutral,
                idle,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| sw.refresh_server_status(cx)),
            )
            .into_any_element();

        let start = &self.server_state.start;
        let start_running = matches!(start, StartOffer::Launching | StartOffer::Confirming | StartOffer::Failed);
        let start_shown = if server_start::ssh::target(&srv.local_endpoint).is_some() {
            start_running
                || matches!(
                    self.server_state.load,
                    ServerLiveLoad::Unavailable { reason: ServerCheckFailure::NoServer, .. }
                )
        } else {
            local && (matches!(self.server_state.load, ServerLiveLoad::Unavailable { .. }) || start_running)
        };
        let start_ready = matches!(start, StartOffer::Ready { flights, .. } if server_start::Flight::current(*flights));
        let start_note = match start {
            StartOffer::Unavailable(why) => Some(why.message()),
            StartOffer::Ready { .. } if !start_ready && !server_start::Flight::active() => {
                Some(server_start::Unavailable::Stale.message())
            }
            StartOffer::Launching => Some("Running rex server start…".to_owned()),
            StartOffer::Confirming => Some("Waiting for the new server to answer…".to_owned()),
            StartOffer::Ready { .. } | StartOffer::Failed => None,
        };
        let stop_btn = if server_running {
            Some(
                self.secondary_button(
                    "srv-stop-btn",
                    "Stop Server",
                    ButtonStyle::Danger,
                    local && idle,
                    theme,
                    cx,
                    cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::Stop, w, cx)),
                )
                .into_any_element(),
            )
        } else if start_shown {
            Some(
                self.secondary_button(
                    "srv-start",
                    "Start Server",
                    ButtonStyle::Primary,
                    idle && start_ready,
                    theme,
                    cx,
                    cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::Start, w, cx)),
                )
                .into_any_element(),
            )
        } else {
            None
        };

        let status_action = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(self.primary_button(
                "Rex Server",
                "srv-details-btn",
                if self.show_server_details { "Hide Details" } else { "Details" },
                ButtonStyle::Neutral,
                true,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| sw.toggle_server_details(cx)),
            ))
            .children(stop_btn);

        let status_subtitle = match &self.server_state.load {
            ServerLiveLoad::Ready(info) => format_server_uptime(&info.status.started_at, SystemTime::now()),
            load => load.label().to_owned(),
        };

        let mut server_rows = vec![
            self.control_cell(
                "Rex Server",
                theme,
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(kit::symbol_tile(0xe05d44, Glyph::Server, TileSize::Large, &self.icons(theme)))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(color(theme.text))
                                            .child("Rex Server"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(color(if server_running { theme.ok } else { theme.muted }))
                                            .child(status_subtitle),
                                    ),
                            ),
                    )
                    .child(status_action),
            )
            .into_any_element(),
        ];

        if let ServerLiveLoad::Unavailable { message, .. } = &self.server_state.load {
            server_rows.push(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .bg(kit::well_bg(theme))
                    .text_size(px(11.5))
                    .text_color(color(theme.muted))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(message.clone())
                    .children(start_note.filter(|_| start_shown).map(|note| format!("Start Server · {note}")))
                    .into_any_element(),
            );
        }

        if let Some(err) = &self.server_state.last_error
            && !matches!(&self.server_state.load, ServerLiveLoad::Unavailable { message, .. } if message == err)
        {
            server_rows.push(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .bg(alpha(theme.danger, 0.1))
                    .text_size(px(11.5))
                    .text_color(color(theme.legible(theme.danger, [mix(theme.raised, theme.danger, 0.1)])))
                    .child(err.clone())
                    .into_any_element(),
            );
        }

        let server_version = live.and_then(ServerLiveInfo::running_version).unwrap_or("Unknown");
        if self.show_server_details {
            let api_revision = live.and_then(|i| i.negotiated_revision).map_or_else(
                || "Unknown".to_owned(),
                |rev| format!("r{rev} (Rex Ox speaks {})", crate::diagnostics::offered_api_range()),
            );
            let mut details = div()
                .px(px(14.0))
                .py(px(8.0))
                .bg(kit::well_bg(theme))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(detail_kv("Server Version", server_version, theme))
                .child(detail_kv("API Revision", &api_revision, theme))
                .child(detail_address_row("Endpoint", display_address(&srv.local_endpoint), None, theme));
            if let Some(info) = live {
                details = details
                    .child(detail_kv("PID", &info.status.pid.to_string(), theme))
                    .child(detail_kv("Sessions", &info.status.session_count.to_string(), theme))
                    .child(detail_kv("Config Generation", &info.status.config_generation.to_string(), theme));
                if let Some(w) = &info.whoami {
                    let who = match &w.account {
                        Some(acc) => format!("{} ({}, {})", acc, w.principal_kind, w.transport),
                        None => format!("{} ({})", w.display, w.transport),
                    };
                    details = details.child(detail_kv("Identity", &who, theme));
                }
            }
            details = details.child(render_listener_group(&self.server_state.load, theme, cx));
            let id = "srv-binary-diagnostics";
            let binary_link = self
                .detail_focus(self.control_focus(id, cx))
                .track(div().id(id))
                .role(Role::Link)
                .aria_label("Open Binary Diagnostics")
                .self_start()
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(color(theme.legible(theme.accent, [theme.bg])))
                .hover(|s| s.underline())
                .focus_visible(|s| s.underline())
                .on_click(cx.listener(|sw, _, _, cx| {
                    if let Err(error) =
                        crate::diagnostics_window::open_binary(&sw.server.local_endpoint, sw.theme.clone(), cx)
                    {
                        sw.toast(crate::window_open::report_failure("Binary Diagnostics", &error), cx);
                    }
                }))
                .child("Open Binary Diagnostics");
            server_rows.push(details.child(binary_link).into_any_element());
        }

        let compatibility = self.server_state.load.compatibility();
        let indicator = match compatibility {
            ServerCompatibility::Full => theme.ok,
            ServerCompatibility::Limited(_) => theme.ansi[3],
            ServerCompatibility::Unqualified(_) => theme.danger,
            ServerCompatibility::Unknown => theme.muted,
        };
        let compatibility_row = div()
            .px(px(14.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().size(px(8.0)).flex_shrink_0().rounded_full().bg(color(indicator)))
            .child(div().text_size(px(12.0)).text_color(color(theme.text)).child(compatibility.label()));

        match &self.server_state.load {
            ServerLiveLoad::Unavailable { message, .. } => self.search_summary("Running", message),
            _ => self.search_summary("Running", server_version),
        }
        let mut version_rows = vec![
            self.row("Running", None, div().text_color(color(theme.muted)).child(server_version.to_owned()), theme)
                .into_any_element(),
            compatibility_row.into_any_element(),
        ];
        if let Some((path, label)) = live.and_then(ServerLiveInfo::installed_row) {
            version_rows.push(
                self.row(
                    "Installed",
                    Some(&path.to_string_lossy()),
                    div().text_color(color(theme.muted)).child(label.to_owned()),
                    theme,
                )
                .into_any_element(),
            );
        }

        let mut col = div()
            .flex()
            .flex_col()
            .child(kit::section_heading_with_action(
                "Rex Server",
                busy.filter(|&action| action != CHECKING_SERVER_STATUS),
                refresh_btn,
                false,
                theme,
            ))
            .child(kit::card(theme, server_rows))
            .child(kit::section_heading("Server Version", true, theme))
            .child(kit::card(theme, version_rows));

        let addr = srv.remote_address.as_deref();
        let copy_button = addr.map(|addr| {
            let addr = addr.to_owned();
            self.secondary_button(
                "srv-copy-addr",
                "Copy",
                ButtonStyle::Neutral,
                true,
                theme,
                cx,
                cx.listener(move |sw, _, _, cx| {
                    write_explicit_clipboard(addr.clone(), cx);
                    sw.toast("Copied address", cx);
                }),
            )
        });
        let pair_enabled = !self.server_state.pairing_policy.as_ref().is_some_and(PairingPolicy::turns_off_pairing);
        let pair_button = self.primary_button(
            "Remote Address",
            "srv-pair",
            "Pair",
            ButtonStyle::Primary,
            pair_enabled,
            theme,
            cx,
            cx.listener(|sw, _, window, cx| sw.request_pair(PairRequest::CurrentServer, window, cx)),
        );
        let pairing_row = self.row_with_search_mark(
            "Remote Address",
            if addr.is_some() { "Remote Address" } else { "Pair Device" },
            addr,
            div().flex().items_center().gap(px(6.0)).children(copy_button).child(pair_button),
            theme,
        );
        let pairing_note = if !local && server_start::ssh::target(&srv.local_endpoint).is_some() {
            "Connected to an SSH host. Apart from Start Server, server and Tailscale controls require a local socket."
        } else if !local {
            "Connected to a remote host. Server and Tailscale controls require a local socket."
        } else if !server_running {
            "Pairing is unavailable until this app connects to the server."
        } else {
            match &srv.pairing {
                Ok(_) => "Pair shows a code that Rex on another device on your tailnet can scan.",
                Err(why) => why,
            }
        };
        col = col
            .child(div().h(px(12.0)))
            .child(kit::card(theme, vec![pairing_row.into_any_element()]))
            .child(kit::footnote(pairing_note, theme));
        let paired_heading_focus = self.control_focus("srv-paired-heading", cx).tab_stop(false);
        let paired_heading = self
            .marked("Paired Devices", kit::section_heading("Paired Devices", true, theme), theme)
            .track_focus(&paired_heading_focus)
            .tab_stop(false)
            .role(Role::Heading)
            .aria_label("Paired Devices");
        let retained_pairing =
            if busy == Some(CHECKING_SERVER_STATUS) && matches!(self.server_state.load, ServerLiveLoad::Loading) {
                self.server_state.retained_pairing.as_ref()
            } else {
                None
            };
        col = col.child(self.render_paired_devices_section(
            local,
            live,
            retained_pairing,
            paired_heading.into_any_element(),
            theme,
            cx,
        ));

        // Tailscale section
        let ts = live.and_then(|i| i.status.tailscale.as_ref());
        let ts_ready = ts.filter(|t| t.state == TailscaleState::Running);
        let ts_controls_active = local && idle;
        let ts_account_sub = match ts {
            Some(t) => match t.state {
                TailscaleState::Running => match (t.account_login.as_deref(), t.tailnet_name.as_deref()) {
                    (Some(login), Some(net)) => format!("Signed in as {login} ({net})"),
                    (Some(login), None) => format!("Signed in as {login}"),
                    (None, _) => "Connected to your tailnet".to_owned(),
                },
                TailscaleState::NeedsLogin => "Sign in with Tailscale to connect".to_owned(),
                TailscaleState::NeedsMachineApproval => "Waiting for tailnet admin machine approval".to_owned(),
                TailscaleState::Starting => "Connecting to Tailscale…".to_owned(),
                TailscaleState::Disabled => "Built-in Tailscale is off".to_owned(),
            },
            None if server_running => "Built-in Tailscale is unavailable on this server".to_owned(),
            None => "Connect to the server to inspect Tailscale".to_owned(),
        };

        let disabled_reason = if !local {
            "Tailscale controls require a local connection."
        } else {
            "Wait for the current server operation to finish."
        };
        if !ts_controls_active {
            let summary = format!("{ts_account_sub}. {disabled_reason}");
            for mark in ["Tailscale", "Signed in to Tailscale"] {
                self.search_summary(mark, &summary);
            }
        }
        let mut ts_header_actions = div().flex().items_center().gap(px(6.0));
        if let Some(t) = ts {
            if matches!(
                t.state,
                TailscaleState::Starting | TailscaleState::NeedsMachineApproval | TailscaleState::Running
            ) {
                ts_header_actions = ts_header_actions.child(ts_state_pill(t.state, theme));
            }
            if local && t.state == TailscaleState::NeedsLogin {
                if let Some(url) = &t.auth_url {
                    let open_url = url.clone();
                    let copy_url = url.clone();
                    ts_header_actions = ts_header_actions
                        .child(self.primary_button(
                            "Tailscale",
                            "srv-ts-open-auth",
                            "Open Sign-In",
                            ButtonStyle::Primary,
                            idle,
                            theme,
                            cx,
                            cx.listener(move |sw, _, _, cx| {
                                if crate::links::open(&open_url, cx) {
                                    sw.toast("Opened Tailscale sign-in link", cx);
                                } else {
                                    sw.toast("Could not open sign-in URL", cx);
                                }
                            }),
                        ))
                        .child(self.secondary_button(
                            "srv-ts-copy-auth",
                            "Copy Link",
                            ButtonStyle::Neutral,
                            idle,
                            theme,
                            cx,
                            cx.listener(move |sw, _, _, cx| {
                                write_explicit_clipboard(copy_url.clone(), cx);
                                sw.toast("Copied sign-in link", cx);
                            }),
                        ));
                } else {
                    ts_header_actions = ts_header_actions.child(self.primary_button(
                        "Tailscale",
                        "srv-ts-login",
                        "Sign In",
                        ButtonStyle::Primary,
                        idle,
                        theme,
                        cx,
                        cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::TailscaleLogin, w, cx)),
                    ));
                }
            }
            let (id, label, style, action) = match t.state {
                TailscaleState::Disabled => {
                    ("srv-ts-enable", "Enable Tailscale", ButtonStyle::Primary, ServerAction::TailscaleEnable)
                }
                TailscaleState::Running => {
                    ("srv-ts-logout", "Sign Out", ButtonStyle::Danger, ServerAction::TailscaleLogout)
                }
                _ => ("srv-ts-disable", "Turn Off", ButtonStyle::Neutral, ServerAction::TailscaleDisable),
            };
            let status_control = kit::button(
                id,
                label,
                style,
                ts_controls_active,
                theme,
                cx.listener(move |sw, _, w, cx| sw.open_server_confirm(action, w, cx)),
            );
            let mark = if t.state == TailscaleState::Running && t.account_login.is_some() {
                "Signed in to Tailscale"
            } else {
                "Tailscale"
            };
            let status_control = if t.state == TailscaleState::NeedsLogin && local {
                self.secondary_control(status_control, cx)
            } else {
                self.primary_control(mark, status_control, cx)
            };
            ts_header_actions = ts_header_actions.child(status_control);
            if t.state == TailscaleState::NeedsMachineApproval {
                ts_header_actions = ts_header_actions.child(self.secondary_button(
                    "srv-ts-logout",
                    "Sign Out",
                    ButtonStyle::Danger,
                    ts_controls_active,
                    theme,
                    cx,
                    cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::TailscaleLogout, w, cx)),
                ));
            }
        }

        let mut ts_rows = vec![
            self.row(
                if ts_ready.is_some_and(|t| t.account_login.is_some()) {
                    "Signed in to Tailscale"
                } else {
                    "Tailscale"
                },
                Some(&ts_account_sub),
                ts_header_actions,
                theme,
            )
            .into_any_element(),
        ];

        if let Some(t) = ts_ready {
            let limit = t.limit_access();
            let limit_sub = match t.account_login.as_deref() {
                Some(u) => format!("Rex verifies callers are signed in as {u}."),
                None => "Restrict access to the signing Tailscale account.".to_owned(),
            };
            let dns = t.dns_name.as_deref().unwrap_or("Not assigned").to_owned();
            let https = match t.https.as_ref() {
                Some(h) if h.state == TailscaleHttpsState::Available => h.url.as_deref().unwrap_or("Available"),
                Some(_) => "Pending…",
                None => "Off",
            }
            .to_owned();
            let tags = if t.tags.is_empty() { "None".to_owned() } else { t.tags.join(", ") };
            self.search_summary("DNS Name", &dns);
            self.search_summary("HTTPS", &https);
            self.search_summary("Tags", &tags);
            let device_name = t.short_hostname().unwrap_or("rex (default)");
            if !ts_controls_active {
                self.search_summary("Serve over Tailscale", &format!("On. {disabled_reason}"));
                let limit_state = if limit { "On" } else { "Off" };
                self.search_summary(
                    "Limit access to your Tailscale account",
                    &format!("{limit_state}. {disabled_reason}"),
                );
                self.search_summary("Device Name", &format!("{device_name}. {disabled_reason}"));
            }
            let value = |text: String| div().text_color(color(theme.muted)).child(text);

            ts_rows.extend([
                self.row(
                    "Serve over Tailscale",
                    Some("Expose this local Rex server over your tailnet."),
                    div().when(!ts_controls_active, |d| d.opacity(0.45)).child(self.primary_control(
                        "Serve over Tailscale",
                        kit::toggle_switch_when(
                            "srv-ts-serve",
                            "Serve over Tailscale",
                            true,
                            ts_controls_active,
                            theme,
                            cx.listener(move |sw, _, w, cx| {
                                if ts_controls_active {
                                    sw.open_server_confirm(ServerAction::TailscaleDisable, w, cx);
                                }
                            }),
                        ),
                        cx,
                    )),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Limit access to your Tailscale account",
                    Some(&limit_sub),
                    div().when(!ts_controls_active, |d| d.opacity(0.45)).child(self.primary_control(
                        "Limit access to your Tailscale account",
                        kit::toggle_switch_when(
                            "srv-ts-limit-access",
                            "Limit access to your Tailscale account",
                            limit,
                            ts_controls_active,
                            theme,
                            cx.listener(move |sw, _, w, cx| {
                                if ts_controls_active {
                                    sw.open_server_confirm(
                                        ServerAction::TailscaleSetLimitAccess { limit_to_account: !limit },
                                        w,
                                        cx,
                                    );
                                }
                            }),
                        ),
                        cx,
                    )),
                    theme,
                )
                .into_any_element(),
                self.row("DNS Name", None, value(dns), theme).into_any_element(),
                self.row("HTTPS", None, value(https), theme).into_any_element(),
                self.row("Tags", None, value(tags), theme).into_any_element(),
                self.row(
                    "Device Name",
                    Some("MagicDNS hostname on your tailnet."),
                    div().flex().items_center().gap(px(8.0)).child(value(device_name.to_owned())).child(
                        self.primary_button(
                            "Device Name",
                            "srv-ts-rename",
                            "Rename",
                            ButtonStyle::Neutral,
                            ts_controls_active,
                            theme,
                            cx,
                            cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::TailscaleRename, w, cx)),
                        ),
                    ),
                    theme,
                )
                .into_any_element(),
            ]);
        }

        col = col.child(kit::section_heading("Tailscale", true, theme)).child(kit::card(theme, ts_rows)).children(
            ts.and_then(tailscale_error_footnote).map(|note| {
                let footnote = kit::footnote(&note.text, theme);
                if note.danger { footnote.text_color(kit::error_ink(theme)) } else { footnote }
            }),
        );

        col.into_any_element()
    }
}

fn detail_kv(k: &str, v: &str, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(12.0))
        .child(div().text_color(color(theme.muted)).child(k.to_owned()))
        .child(div().text_color(color(theme.text)).child(v.to_owned()))
}

#[cfg(test)]
mod listener_render_tests;

#[cfg(test)]
mod start_tests;

#[cfg(test)]
mod paired_devices_tests;
