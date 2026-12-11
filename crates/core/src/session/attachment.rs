//! Resolves launch and host targets and prepares their session attachments for the clients.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::control::{self, Control, Event, ProbeError};
use crate::view::{SessionView, Window};

use super::create::{CreateSession, NewWindow, is_create_unconfirmed};
use super::list::{
    SessionEntry, bootstrap_inventory, entries, entry, list_sessions, list_sessions_on_connection, list_sessions_seq,
};
use super::{
    SOURCE_READ_TIMEOUT, block_cwd_on_connection, create_session_on_connection, create_session_with_command,
    focused_terminal, shell_layout, shell_layout_with_command, unwrap_view,
};

/// Attaches the control connection and returns the session view.
/// Ownership is claimed only as the caller sizes individual panes.
pub async fn attach(ctl: &Control, session_id: &str) -> Result<Value> {
    attach_on_connection(ctl, ctl.connection(), session_id).await
}

/// Pin the attach to the connection that will use its view.
pub async fn attach_on_connection(ctl: &Control, connection: u64, session_id: &str) -> Result<Value> {
    attach_on_connection_observed(ctl, connection, session_id, &mut None).await
}

/// The client-side result of the direct attach RPC, independent of later view reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachOutcome {
    Replied,
    Refused,
    Deadline,
    ConnectionLost,
    LocalFailure,
}

impl AttachOutcome {
    pub fn from_result(result: &Result<Value>) -> Self {
        match result {
            Ok(_) => Self::Replied,
            Err(e) if control::is_unanswered(e) => Self::Deadline,
            Err(e) if control::is_outcome_unknown(e) => Self::ConnectionLost,
            Err(e) if control::rpc_error_code(e).is_some() => Self::Refused,
            Err(_) => Self::LocalFailure,
        }
    }
}

pub async fn attach_on_connection_observed(
    ctl: &Control,
    connection: u64,
    session_id: &str,
    outcome: &mut Option<AttachOutcome>,
) -> Result<Value> {
    // A caller's overall deadline can expire while the RPC is waiting.
    *outcome = Some(AttachOutcome::Deadline);
    let result = ctl.call_on_connection(connection, "session.attach", json!({"session_id": session_id})).await;
    *outcome = Some(AttachOutcome::from_result(&result));
    let attached = result?;
    Ok(attached["view"].clone())
}

/// Select a pane on an already attached session without focusing its last known tab.
pub async fn select_attached_pane(
    ctl: &Control,
    connection: u64,
    session_id: &str,
    block: &str,
    attached_view: &Value,
) -> Result<bool> {
    if SessionView::of(attached_view).block(block).is_none() {
        return Ok(false);
    }
    match ctl
        .call_on_connection(connection, "session.focus_block", json!({"session_id": session_id, "block_id": block}))
        .await
    {
        Ok(_) => Ok(true),
        Err(e)
            if matches!(control::rpc_error_code(&e), Some("not_found" | "session_not_found" | "block_not_found")) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// Only hand off a view that actually shows the requested pane.
pub async fn confirmed_pane_view(
    ctl: &Control,
    connection: u64,
    session_id: &str,
    block: &str,
) -> Result<Option<Value>> {
    let view = match ctl.call_on_connection(connection, "session.view", json!({"session_id": session_id})).await {
        Ok(view) => unwrap_view(view),
        Err(e) if matches!(control::rpc_error_code(&e), Some("not_found" | "session_not_found")) => return Ok(None),
        Err(e) => return Err(e),
    };
    let arriving = SessionView::of(&view);
    let shows_pane = arriving.supersedes(session_id, 0)
        && arriving
            .active_window()
            .is_some_and(|w| w.focused_block_id() == Some(block) && w.blocks().any(|b| b.id() == Some(block)));
    Ok(shows_pane.then_some(view))
}

/// Which session to open after connecting to another host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostTarget {
    /// Pick the first session on the target host, or create `"main"` if empty.
    Default,
    /// Attach to an exact session ID on the target host; never falls back to a
    /// different session if `id` is gone.
    ExactSession { id: String, label: String },
    /// Show this tab in the first view handed to the caller; never fall back to another tab.
    ExactTab { id: String, label: String, window: String },
    /// Show an exact pane or keep the current workspace if the pane is gone.
    ExactPane { id: String, label: String, block: String },
    /// Create a tab in this exact session and show it as the first view.
    NewTabIn { id: String, label: String },
    /// Create a new session on the target host (named if `Some`, server-named if `None`).
    CreateSession(Option<String>),
}

/// A pre-flight control connection already bootstrapped and attached to its
/// target session on `server`.
pub struct AttachedHost {
    pub server: String,
    pub connection: u64,
    pub ctl: Control,
    pub events: mpsc::UnboundedReceiver<Event>,
    pub session_id: String,
    pub view: Value,
    pub sessions: Vec<SessionEntry>,
    pub seq: u64,
    pub instance_id: Option<String>,
}

/// Sanitized error when switching to another host fails before replacing the
/// active workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostSwitchError {
    /// Connecting or bootstrapping failed (sanitized static category).
    Connect(ProbeError),
    /// The requested exact session no longer exists on the target host.
    /// Carries the refreshed session list when available so the picker cache
    /// can drop the stale row immediately.
    SessionGone { label: String, refreshed_sessions: Option<Vec<SessionEntry>> },
    /// The deadline expired while checking the folder, before creating the session.
    FolderCheckTimedOut,
    /// Creating a new session on the target host failed.
    CreateFailed,
    /// The host did not confirm creation of the session. Never retry automatically.
    CreateUnconfirmed,
    /// The server created the session, but the client could not open it.
    OpenCreatedSessionFailed,
    /// Creating a new tab on the target host failed.
    NewTabFailed,
    /// The host did not confirm creation of the tab. Never retry automatically.
    NewTabUnconfirmed,
    /// A fresh view of the requested session no longer contains the exact tab.
    TabGone { revision: u64 },
    /// Focus failed or a fresh view could not confirm the selected tab.
    FocusFailed,
    /// Attaching to the resolved session or confirming it is still live failed.
    AttachFailed,
}

/// Connects to `server`, bootstraps, resolves `target`, and attaches before
/// the caller tears down its existing workspace.
pub async fn connect_host_target(
    server: &str,
    name: &str,
    label: Option<&str>,
    target: HostTarget,
    timeout: std::time::Duration,
) -> std::result::Result<AttachedHost, HostSwitchError> {
    connect_host_target_with_command(server, name, label, target, timeout, None).await
}

pub async fn connect_host_target_with_command(
    server: &str,
    name: &str,
    label: Option<&str>,
    target: HostTarget,
    timeout: std::time::Duration,
    argv: Option<&[String]>,
) -> std::result::Result<AttachedHost, HostSwitchError> {
    connect_host_target_observed(server, name, label, target, timeout, argv, &mut None).await
}

/// Preserves the direct attach outcome even when preflight fails later.
pub async fn connect_host_target_observed(
    server: &str,
    name: &str,
    label: Option<&str>,
    target: HostTarget,
    timeout: std::time::Duration,
    argv: Option<&[String]>,
    attach_outcome: &mut Option<AttachOutcome>,
) -> std::result::Result<AttachedHost, HostSwitchError> {
    connect_host_target_with_shell(
        server,
        name,
        label,
        target,
        timeout,
        HostShell { argv, ..HostShell::default() },
        attach_outcome,
    )
    .await
}

#[derive(Default)]
pub struct HostShell<'a> {
    pub argv: Option<&'a [String]>,
    /// Resolve the optional working directory only when an explicit create can be sent.
    pub new_session_cwd: Option<futures_util::future::BoxFuture<'a, Option<String>>>,
}

pub async fn connect_host_target_with_shell(
    server: &str,
    name: &str,
    label: Option<&str>,
    target: HostTarget,
    timeout: std::time::Duration,
    shell: HostShell<'_>,
    attach_outcome: &mut Option<AttachOutcome>,
) -> std::result::Result<AttachedHost, HostSwitchError> {
    let HostShell { argv, new_session_cwd } = shell;
    *attach_outcome = None;
    let deadline = tokio::time::Instant::now().checked_add(timeout);
    // If the overall preflight deadline lands during a mutation, the
    // missing reply does not tell us whether that mutation took effect.
    let mut deadline_error = HostSwitchError::Connect(ProbeError::TimedOut);
    let mut uncertain_create = None;
    let run = async {
        let trimmed_label = label.map(str::trim).filter(|s| !s.is_empty());
        let (ctl, events) = Control::connect_as_labeled(server, name, trimmed_label)
            .await
            .map_err(|e| HostSwitchError::Connect(control::classify_probe_error(&e)))?;

        let connection = ctl.connection();
        let (sessions, seq, instance_id) = match bootstrap_inventory(&ctl, connection, false).await {
            Ok(bootstrap) => bootstrap,
            Err(e) => {
                ctl.close();
                return Err(HostSwitchError::Connect(control::classify_probe_error(&e)));
            }
        };

        let session_mutation_error = |e: &anyhow::Error| {
            if is_create_unconfirmed(e) {
                HostSwitchError::CreateUnconfirmed
            } else if control::classify_probe_error(e) == ProbeError::AuthRequired {
                HostSwitchError::Connect(ProbeError::AuthRequired)
            } else {
                HostSwitchError::CreateFailed
            }
        };

        let (sessions, seq, session_id, exact_label) = match &target {
            HostTarget::Default => match sessions.first() {
                Some(first) => (sessions.clone(), seq, first.id.clone(), None),
                None => {
                    deadline_error = HostSwitchError::CreateUnconfirmed;
                    uncertain_create = Some((ctl.clone(), connection, "session.list", json!({})));
                    let created = create_session_with_command(&ctl, connection, Some("main"), argv).await;
                    deadline_error = HostSwitchError::OpenCreatedSessionFailed;
                    let id = match created {
                        Ok(id) => id,
                        Err(e) => {
                            if !is_create_unconfirmed(&e) {
                                ctl.close();
                            }
                            return Err(session_mutation_error(&e));
                        }
                    };
                    let (sessions, seq) = list_sessions_seq(&ctl)
                        .await
                        .map_err(|_| HostSwitchError::OpenCreatedSessionFailed)
                        .inspect_err(|_| ctl.close())?;
                    (sessions, seq, id, None)
                }
            },
            HostTarget::ExactSession { id, label }
            | HostTarget::ExactTab { id, label, .. }
            | HostTarget::ExactPane { id, label, .. }
            | HostTarget::NewTabIn { id, label } => {
                if !sessions.iter().any(|s| s.id == *id) {
                    ctl.close();
                    return Err(HostSwitchError::SessionGone {
                        label: label.clone(),
                        refreshed_sessions: Some(sessions),
                    });
                }
                (sessions, seq, id.clone(), Some(label.clone()))
            }
            HostTarget::CreateSession(session_name) => {
                let cwd = match new_session_cwd {
                    Some(cwd) => {
                        deadline_error = HostSwitchError::FolderCheckTimedOut;
                        let cwd = cwd.await;
                        // The work can become ready before the timeout gets polled again.
                        if deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline) {
                            ctl.close();
                            return Err(HostSwitchError::FolderCheckTimedOut);
                        }
                        cwd
                    }
                    None => None,
                };
                let input = CreateSession::shell_in(session_name.as_deref(), argv, cwd.as_deref());
                deadline_error = HostSwitchError::CreateUnconfirmed;
                uncertain_create = Some((ctl.clone(), connection, "session.list", json!({})));
                let created = async { ctl.prepare_creation(connection)?.with(input).session_id().await }.await;
                deadline_error = HostSwitchError::OpenCreatedSessionFailed;
                let id = match created {
                    Ok(id) => id,
                    Err(e) => {
                        if !is_create_unconfirmed(&e) {
                            ctl.close();
                        }
                        return Err(session_mutation_error(&e));
                    }
                };
                let (sessions, seq) = list_sessions_seq(&ctl)
                    .await
                    .map_err(|_| HostSwitchError::OpenCreatedSessionFailed)
                    .inspect_err(|_| ctl.close())?;
                (sessions, seq, id, None)
            }
        };

        let attached = attach_on_connection_observed(&ctl, connection, &session_id, attach_outcome).await;
        let view = match attached {
            Ok(view) => view,
            Err(e) => {
                if let Some(gone_label) = exact_label
                    && matches!(control::rpc_error_code(&e), Some("not_found" | "session_not_found"))
                {
                    let refreshed = list_sessions(&ctl).await.ok();
                    ctl.close();
                    return Err(HostSwitchError::SessionGone { label: gone_label, refreshed_sessions: refreshed });
                }
                ctl.close();
                return Err(if control::classify_probe_error(&e) == ProbeError::AuthRequired {
                    HostSwitchError::Connect(ProbeError::AuthRequired)
                } else {
                    HostSwitchError::AttachFailed
                });
            }
        };
        let view = if let HostTarget::ExactSession { label, .. } = &target {
            // An exact selection must still exist when handing off the attachment.
            deadline_error = HostSwitchError::AttachFailed;
            match read_exact_host_view(&ctl, connection, &session_id).await {
                Ok(view) => view,
                Err(e) => {
                    let error = if host_session_not_found(&e) {
                        missing_host_session(&ctl, connection, &session_id, label.clone())
                            .await
                            .unwrap_or(HostSwitchError::AttachFailed)
                    } else if control::classify_probe_error(&e) == ProbeError::AuthRequired {
                        HostSwitchError::Connect(ProbeError::AuthRequired)
                    } else {
                        HostSwitchError::AttachFailed
                    };
                    ctl.close();
                    return Err(error);
                }
            }
        } else {
            view
        };
        let server = server.to_owned();
        let exact_tab = matches!(target, HostTarget::ExactTab { .. });
        // Never hand the destination's previous tab to the window as a temporary
        // selection: displaying it acknowledges its unread and program status marks.
        let selection = match target {
            HostTarget::NewTabIn { label, .. } => {
                let source = focused_terminal(&view);
                let create = ctl
                    .prepare_creation(connection)
                    .map_err(|_| HostSwitchError::NewTabFailed)?
                    .with(NewWindow::new(&session_id, shell_layout(None)));
                // The optional read is not a mutation, so don't mark its deadline as uncertain.
                let cwd = match source {
                    Some(block) => block_cwd_on_connection(&ctl, connection, &session_id, &block).await,
                    None => None,
                };
                deadline_error = HostSwitchError::NewTabUnconfirmed;
                uncertain_create = Some((ctl.clone(), connection, "session.view", json!({"session_id": session_id})));
                let created = create.with_layout(shell_layout_with_command(cwd.as_deref(), argv)).window_id().await;
                deadline_error = HostSwitchError::FocusFailed;
                let window = match created {
                    Ok(window) => Ok(window),
                    Err(e) if is_create_unconfirmed(&e) => Err(HostSwitchError::NewTabUnconfirmed),
                    Err(_) => Err(HostSwitchError::NewTabFailed),
                };
                let window = window.inspect_err(|error| {
                    if *error != HostSwitchError::NewTabUnconfirmed {
                        ctl.close();
                    }
                })?;
                Some((label, window, Ok(())))
            }
            HostTarget::ExactTab { label, window, .. } => {
                deadline_error = HostSwitchError::FocusFailed;
                let focused = ctl
                    .call_on_connection(
                        connection,
                        "session.focus_window",
                        json!({"session_id": session_id, "window_id": window}),
                    )
                    .await;
                Some((label, window, focused.map(|_| ())))
            }
            HostTarget::ExactPane { block, .. } => {
                deadline_error = HostSwitchError::FocusFailed;
                let confirmed = async {
                    if !select_attached_pane(&ctl, connection, &session_id, &block, &view).await? {
                        return Ok(None);
                    }
                    confirmed_pane_view(&ctl, connection, &session_id, &block).await
                };
                return match confirmed.await {
                    Ok(Some(view)) => Ok(AttachedHost {
                        server,
                        connection,
                        ctl,
                        events,
                        session_id,
                        view,
                        sessions,
                        seq,
                        instance_id,
                    }),
                    _ => {
                        ctl.close();
                        Err(HostSwitchError::FocusFailed)
                    }
                };
            }
            _ => None,
        };
        let view = if let Some((label, window, focused)) = selection {
            let did_focus = focused.is_ok();
            let view = match focused {
                Ok(()) => read_exact_host_view(&ctl, connection, &session_id).await,
                Err(e)
                    if exact_tab
                        && matches!(
                            control::rpc_error_code(&e),
                            Some("not_found" | "session_not_found" | "window_not_found")
                        ) =>
                {
                    // A refusal alone does not prove the tab is gone.
                    read_exact_host_view(&ctl, connection, &session_id).await
                }
                Err(e) => Err(e),
            };
            match view {
                Ok(view)
                    if did_focus
                        && SessionView::of(&view).active_window().and_then(Window::id) == Some(window.as_str()) =>
                {
                    view
                }
                result => {
                    let error = match result {
                        Ok(view) if exact_tab && SessionView::of(&view).window(&window).is_none() => {
                            HostSwitchError::TabGone { revision: SessionView::of(&view).revision() }
                        }
                        Err(e) if host_session_not_found(&e) => {
                            missing_host_session(&ctl, connection, &session_id, label)
                                .await
                                .unwrap_or(HostSwitchError::FocusFailed)
                        }
                        _ => HostSwitchError::FocusFailed,
                    };
                    ctl.close();
                    return Err(error);
                }
            }
        } else {
            view
        };
        Ok(AttachedHost { server, connection, ctl, events, session_id, view, sessions, seq, instance_id })
    };

    let result = match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, run).await.unwrap_or(Err(deadline_error)),
        None => run.await,
    };
    if matches!(result, Err(HostSwitchError::CreateUnconfirmed | HostSwitchError::NewTabUnconfirmed))
        && let Some((ctl, connection, method, payload)) = uncertain_create
    {
        // The destination preflight won't be handed to the workspace. Try one read
        // before closing it, without extending the switch deadline or guessing an ID.
        tokio::spawn(async move {
            let _ = tokio::time::timeout(SOURCE_READ_TIMEOUT, async {
                if let Some(current) = ctl.wait_for_same_client(connection).await {
                    let _ = ctl.call_on_connection(current, method, payload).await;
                }
            })
            .await;
            ctl.close();
        });
    }
    result
}

/// Reads a fresh view pinned to the same connection and exact session ID.
pub async fn read_exact_host_view(ctl: &Control, connection: u64, session: &str) -> Result<Value> {
    let view = unwrap_view(ctl.call_on_connection(connection, "session.view", json!({"session_id": session})).await?);
    let exact = SessionView::of(&view);
    anyhow::ensure!(ctl.is_up() && ctl.connection() == connection, "destination disconnected");
    anyhow::ensure!(
        exact.session_id() == Some(session)
            && view["revision"].is_u64()
            && matches!(view.get("windows"), Some(Value::Array(_) | Value::Null))
            && exact.windows().all(|window| window.id().is_some_and(|id| !id.is_empty())),
        "invalid destination view"
    );
    Ok(view)
}

fn host_session_not_found(error: &anyhow::Error) -> bool {
    matches!(control::rpc_error_code(error), Some("not_found" | "session_not_found"))
}

async fn missing_host_session(ctl: &Control, connection: u64, session: &str, label: String) -> Option<HostSwitchError> {
    let list = ctl.call_on_connection(connection, "session.list", json!({})).await.ok()?;
    let list = list.get("sessions")?;
    if !(list.is_null() || list.as_array().is_some_and(|rows| rows.iter().all(|row| entry(row).is_some()))) {
        return None;
    }
    let sessions = entries(list);
    (!sessions.iter().any(|s| s.id == session))
        .then_some(HostSwitchError::SessionGone { label, refreshed_sessions: Some(sessions) })
}

/// A partial inventory cannot establish that a desktop launch target is unique.
pub async fn bootstrap_launch_targets(ctl: &Control, connection: u64) -> Result<(Vec<SessionEntry>, u64)> {
    let (sessions, seq, _) = bootstrap_inventory(ctl, connection, true).await?;
    Ok((sessions, seq))
}

/// The session named by `target` (label, ID, or ID suffix), else the first
/// one. `None` means there are no sessions.
pub fn pick<'s>(sessions: &'s [SessionEntry], target: Option<&str>) -> Result<Option<&'s SessionEntry>> {
    match target {
        Some(t) => sessions
            .iter()
            .find(|s| s.label == t || s.id == t || s.id.ends_with(t))
            .map(Some)
            .with_context(|| format!("no session matches {t:?}")),
        None => Ok(sessions.first()),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LaunchTarget<T> {
    Session(T),
    Ambiguous,
    Missing,
}

/// Apply the desktop's literal spelling rules. Only the first matching
/// tier counts; a tie at that tier must not depend on session order.
pub fn pick_launch_target<'a>(sessions: &'a [SessionEntry], query: &str) -> LaunchTarget<&'a str> {
    if query.trim().is_empty() {
        return LaunchTarget::Missing;
    }
    for matches in
        [(|s, q| s.id == q) as fn(&SessionEntry, &str) -> bool, |s, q| s.label == q, |s, q| s.id.ends_with(q)]
    {
        let mut ids = sessions.iter().filter(|s| !s.id.is_empty() && matches(s, query)).map(|s| s.id.as_str());
        if let Some(id) = ids.next() {
            return if ids.any(|other| other != id) { LaunchTarget::Ambiguous } else { LaunchTarget::Session(id) };
        }
    }
    LaunchTarget::Missing
}

/// Confirm an exact ID without letting the server reinterpret the user's
/// spelling. If the resolver is unavailable, trust only this attempt's inventory.
pub async fn confirm_launch_target(
    ctl: &Control,
    connection: u64,
    id: &str,
    sessions: &[SessionEntry],
) -> Result<LaunchTarget<String>> {
    let args = json!({"kinds": ["session"], "queries": [id]});
    let reply = match ctl.call_on_connection(connection, "target.resolve", args).await {
        Ok(reply) => reply,
        Err(e) if control::is_method_unavailable(&e) => {
            return Ok(if sessions.iter().any(|s| s.id == id) {
                LaunchTarget::Session(id.to_owned())
            } else {
                LaunchTarget::Missing
            });
        }
        Err(e) => return Err(e),
    };
    let [result] = reply["results"].as_array().map(Vec::as_slice).unwrap_or_default() else {
        anyhow::bail!("expected one session resolution");
    };
    anyhow::ensure!(result["query"].as_str() == Some(id), "unexpected session resolution query");
    let target = &result["target"];
    match result["status"].as_str() {
        Some("resolved") if target["kind"] == "session" && target["label"].is_string() => {
            let confirmed = target["session_id"].as_str().filter(|s| *s == id).context("unexpected session ID")?;
            Ok(LaunchTarget::Session(confirmed.to_owned()))
        }
        Some("ambiguous") if target.is_null() => Ok(LaunchTarget::Ambiguous),
        Some("not_found") if target.is_null() => Ok(LaunchTarget::Missing),
        _ => anyhow::bail!("invalid session resolution"),
    }
}

/// The session named by `target`, else the first one, else a new one named
/// main.
pub async fn pick_session(ctl: &Control, target: Option<&str>) -> Result<String> {
    pick_session_on_connection(ctl, ctl.connection(), target).await
}

/// Lets startup keep selection, creation and attachment on one connection.
pub async fn pick_session_on_connection(ctl: &Control, connection: u64, target: Option<&str>) -> Result<String> {
    let (sessions, _) = list_sessions_on_connection(ctl, connection).await.context("Could not list sessions")?;
    match pick(&sessions, target)? {
        Some(s) => Ok(s.id.clone()),
        None => create_session_on_connection(ctl, connection, Some("main")).await,
    }
}

/// Attaches to another session and leaves the old one, whose terminals pass
/// to their next client. Returns the new session's view.
pub async fn switch(ctl: &Control, id: &str, old: &str) -> Result<Value> {
    let view = attach(ctl, id).await?;
    ctl.call("session.detach", json!({"session_id": old})).await.ok();
    Ok(view)
}
