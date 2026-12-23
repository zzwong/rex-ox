//! Startup attaches are separate from recovery of an already attached window.

#[cfg(test)]
mod tests;

use rex_core::{
    control::{self, Control, ProbeError},
    session::{self, AttachOutcome, HostSwitchError, LaunchTarget, SessionEntry},
    ssh::{SshError, SshProblem},
};

use gpui_kit::{Context, Window};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use super::connection_receipt::AttemptKey;
use super::{
    Attachment, Command, InitialSession, Link, Msg, Opening, Workspace, WorkspaceRole,
    host_connection::{HOST_SWITCH_TIMEOUT, SSH_HOST_SWITCH_TIMEOUT},
    move_tab, quick_session,
};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum RetryTarget {
    Original(Opening),
    NamedSession(String),
    ExactSession(String),
    CreatedSession(String),
    SaveQuick { id: String, generation: u64 },
    Quick { id: String, generation: u64 },
    Superseded,
    Unconfirmed(Unconfirmed),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unconfirmed {
    Create,
    Transfer,
    ExactFocus,
}

impl RetryTarget {
    fn initial_session<'a>(&'a self, sessions: &'a [SessionEntry]) -> anyhow::Result<InitialSession<'a>> {
        match self {
            Self::Original(opening) => opening.initial_session(sessions),
            Self::NamedSession(id) | Self::ExactSession(id) | Self::CreatedSession(id) => {
                Ok(InitialSession::Attach(id))
            }
            Self::SaveQuick { .. } | Self::Quick { .. } | Self::Superseded => {
                anyhow::bail!("Quick Terminal requires a current operation")
            }
            Self::Unconfirmed(_) => anyhow::bail!("the server did not confirm the request"),
        }
    }

    fn created(&mut self, created: anyhow::Result<String>) -> anyhow::Result<String> {
        match created {
            Ok(id) => {
                *self = Self::CreatedSession(id.clone());
                Ok(id)
            }
            Err(e) => {
                if session::create::is_create_unconfirmed(&e) {
                    *self = Self::Unconfirmed(Unconfirmed::Create);
                }
                Err(e)
            }
        }
    }
}

// A suspended attempt cannot start a mutation after its retry target is
// handed back to the window. Mark the request unconfirmed before sending it.
#[derive(Clone)]
struct Progress(Arc<Mutex<Option<RetryTarget>>>);

impl Progress {
    fn new(target: RetryTarget) -> Self {
        Self(Arc::new(Mutex::new(Some(target))))
    }

    fn target(&self) -> Option<RetryTarget> {
        self.0.lock().unwrap().clone()
    }

    fn begin(&self, kind: Unconfirmed) -> anyhow::Result<RetryTarget> {
        let mut target = self.0.lock().unwrap();
        anyhow::ensure!(target.is_some(), "startup attempt was suspended");
        Ok(target.replace(RetryTarget::Unconfirmed(kind)).unwrap())
    }

    fn settled(&self, result: RetryTarget) {
        if let Some(target) = self.0.lock().unwrap().as_mut() {
            *target = result;
        }
    }
}

pub(super) struct PendingAttach {
    id: u64,
    progress: Progress,
    suspended: Option<RetryTarget>,
    task: Option<tokio::task::JoinHandle<()>>,
    pub(super) transferred: bool,
    // Keys received between mapping and the first admitted view belong to
    // this attempt only, never to Retry or a replacement connection.
    pub(super) quick_keys: Vec<super::terminal_keys::QuickKey>,
}

impl PendingAttach {
    pub(super) fn new(target: RetryTarget) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            quick_keys: Vec::new(),
            transferred: matches!(
                target,
                RetryTarget::Original(Opening::Transferred { .. }) | RetryTarget::Unconfirmed(Unconfirmed::Transfer)
            ),
            progress: Progress::new(target),
            suspended: None,
            task: None,
        }
    }

    pub(super) fn accepts(&self, id: u64) -> bool {
        self.active_id() == Some(id)
    }

    pub(super) fn active_id(&self) -> Option<u64> {
        self.task.as_ref().map(|_| self.id)
    }

    pub(super) fn suspend(&mut self) {
        self.quick_keys.clear();
        if let Some(target) = self.progress.0.lock().unwrap().take() {
            self.suspended = Some(target);
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }

    pub(super) fn target(&self) -> Option<RetryTarget> {
        self.suspended.clone().or_else(|| self.progress.target())
    }
}

impl Drop for PendingAttach {
    fn drop(&mut self) {
        self.suspend();
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    TooOld(u64, u64),
    UnknownHostKey,
    Certificate,
    NamedSession,
    InvalidAddress,
    BareHost,
    Other,
}

#[derive(Debug)]
enum NamedSessionError {
    Ambiguous,
    Missing,
}

impl std::fmt::Display for NamedSessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ambiguous => "More than one session matches. Launch again with a full session ID. If the sessions share a name, rename one and retry.",
            Self::Missing => "The requested session was not found. Check the session name or full ID and launch again, or retry if the session is back.",
        })
    }
}

impl std::error::Error for NamedSessionError {}

fn unique<T>(target: LaunchTarget<T>) -> anyhow::Result<T> {
    match target {
        LaunchTarget::Session(id) => Ok(id),
        LaunchTarget::Ambiguous => Err(NamedSessionError::Ambiguous.into()),
        LaunchTarget::Missing => Err(NamedSessionError::Missing.into()),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StartupFailure {
    kind: Kind,
    detail: String,
    retry: RetryTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Retry,
    EditHost,
    ChangeHost,
    ReviewHostKey,
}

impl Action {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Retry => "Retry",
            Self::EditHost => "Edit Host",
            Self::ChangeHost => "Change Host",
            Self::ReviewHostKey => "Review Host Key",
        }
    }
}

pub(crate) struct Presentation {
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) chip: &'static str,
    pub(crate) actions: Vec<Action>,
    pub(crate) can_edit: bool,
}

impl Presentation {
    pub(crate) fn tooltip(&self) -> String {
        format!("{}\n{}", self.title, self.detail)
    }
}

#[derive(Clone, Copy)]
enum Phase {
    BadAddress,
    Connect,
    List,
    Resolve,
    Create,
    Attach,
    AttachNamed,
}

impl Phase {
    fn detail(self) -> &'static str {
        match self {
            Self::BadAddress => "The address is not a Rex host, SSH address, or local socket.",
            Self::Connect => "Could not establish a connection to the Rex server.",
            Self::List => "Could not read the session list from the Rex server.",
            Self::Resolve => "The server did not confirm which session to open. Try again.",
            Self::Create => "The Rex server did not create a session.",
            Self::Attach | Self::AttachNamed => "Could not open the requested session on the Rex server.",
        }
    }
}

impl StartupFailure {
    fn classify(e: &anyhow::Error, phase: Phase, retry: RetryTarget) -> Self {
        if let RetryTarget::Unconfirmed(kind) = retry {
            return Self::unconfirmed(kind);
        }
        if let Some(problem) = e.downcast_ref::<quick_session::SelectionError>() {
            return Self { kind: Kind::NamedSession, detail: problem.to_string(), retry };
        }
        let selection_problem = e.downcast_ref::<NamedSessionError>();
        let detail = match phase {
            Phase::Resolve if control::is_unanswered(e) => {
                Some("The session lookup timed out. No session was opened. Retry to check again.".into())
            }
            Phase::Resolve => Some(selection_problem.map_or_else(|| phase.detail().into(), ToString::to_string)),
            Phase::AttachNamed if matches!(control::rpc_error_code(e), Some("not_found" | "session_not_found")) => {
                Some(NamedSessionError::Missing.to_string())
            }
            _ => None,
        };
        if let Some(detail) = detail {
            return Self { kind: Kind::NamedSession, detail, retry };
        }
        let probe = control::classify_probe_error(e);
        let (kind, mut detail) = if let Some(reason) = e.downcast_ref::<rex_core::server::AddressRefusal>() {
            (Kind::InvalidAddress, reason.message().to_owned())
        } else if let Some(detail) = rex_core::server::bare_host_failure(e) {
            (Kind::BareHost, detail)
        } else if let Some((lo, hi)) = control::unqualified_server_range(e) {
            (Kind::TooOld(lo, hi), String::new())
        } else if let ProbeError::InvalidCertificate(cert) = probe {
            (Kind::Certificate, cert.detail().to_owned())
        } else if let Some(none) = e.downcast_ref::<rex_core::ssh::NoServer>() {
            // Built from the host's checked display name, not peer text.
            (Kind::Other, none.to_string())
        } else if let Some(ssh) = e.downcast_ref::<SshError>() {
            let (kind, reason) = match &ssh.problem {
                SshProblem::UnknownHostKey => (
                    Kind::UnknownHostKey,
                    "Check the fingerprint with the host administrator before trusting the key. Then come back here and retry.",
                ),
                SshProblem::ChangedHostKey => (
                    Kind::Other,
                    "The SSH host key has changed. SSH refuses the connection until you verify why the key changed and correct known_hosts.",
                ),
                SshProblem::RevokedHostKey => (
                    Kind::Other,
                    "The SSH host key has been revoked. Contact the host administrator before connecting again.",
                ),
                SshProblem::AuthFailed => {
                    (Kind::Other, "SSH could not log in. Check the user name and key, or add the key to the SSH agent.")
                }
                SshProblem::Unresolved => (Kind::Other, "SSH could not find the host."),
                SshProblem::Refused => (Kind::Other, "The host refused the SSH connection."),
                SshProblem::TimedOut => (Kind::Other, "The SSH connection timed out."),
                SshProblem::NoSsh => (Kind::Other, "The ssh command is not installed."),
                SshProblem::Other(_) => (Kind::Other, "SSH could not open a connection to Rex on the host."),
            };
            (kind, reason.to_owned())
        } else {
            let mut detail = phase.detail().to_owned();
            if let Some(reason) = control::handshake_failure_detail(e).or_else(|| safe_request_failure(e, probe)) {
                detail.push(' ');
                detail.push_str(&reason);
            }
            // The usual cause on a first launch, and the card gives no other way to learn the fix.
            if matches!(phase, Phase::Connect)
                && matches!(
                    rex_core::server::unix_connect_error_kind(e),
                    Some(io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
                )
            {
                append_paragraph(
                    &mut detail,
                    "If Rex is not running on this computer, start it with rex server start, then choose Retry.",
                );
            }
            (Kind::Other, detail)
        };
        match &retry {
            RetryTarget::Original(Opening::Transferred { .. }) => {
                append_paragraph(&mut detail, "The tab moved, but its new window could not attach.");
            }
            RetryTarget::CreatedSession(_) => {
                append_paragraph(
                    &mut detail,
                    "Rex created the session. Retry opens that session without creating another.",
                );
            }
            _ => {}
        }
        Self { kind, detail, retry }
    }

    pub(super) fn changed_host() -> Self {
        Self {
            kind: Kind::Other,
            detail: "Rex Ox could not confirm the original host is available for this workspace. Choose Change Host to continue.".into(),
            retry: RetryTarget::Superseded,
        }
    }

    fn exact(error: HostSwitchError, retry: RetryTarget) -> Self {
        let (kind, detail) = match error {
            HostSwitchError::Connect(ProbeError::UntrustedHostKey) => (
                Kind::UnknownHostKey,
                "Check the fingerprint with the host administrator before trusting the key.".into(),
            ),
            HostSwitchError::Connect(ProbeError::InvalidCertificate(cert)) => (Kind::Certificate, cert.detail().into()),
            HostSwitchError::Connect(error) => (Kind::Other, error.label().into()),
            HostSwitchError::SessionGone { .. } => (Kind::NamedSession, "That session no longer exists.".into()),
            HostSwitchError::TabGone { .. } => (Kind::NamedSession, "That tab has closed or moved.".into()),
            // The preflight cannot distinguish every focus refusal from a lost reply.
            HostSwitchError::FocusFailed => return Self::unconfirmed(Unconfirmed::ExactFocus),
            _ => (Kind::NamedSession, "Could not open the selected destination.".into()),
        };
        Self { kind, detail, retry }
    }

    pub(super) fn unconfirmed(kind: Unconfirmed) -> Self {
        let detail = match kind {
            Unconfirmed::Create => {
                "It may have been created. Use Change Host to choose where to open a session instead of repeating the request."
            }
            Unconfirmed::Transfer => {
                "The tab moved, but the app could not confirm a request to open its new window. Use Change Host instead of repeating the request."
            }
            Unconfirmed::ExactFocus => "Could not confirm selection of the requested tab or pane.",
        };
        let failure_kind = if kind == Unconfirmed::ExactFocus { Kind::NamedSession } else { Kind::Other };
        Self { kind: failure_kind, detail: detail.into(), retry: RetryTarget::Unconfirmed(kind) }
    }

    pub(super) fn fallback_failed(mut self) -> Self {
        append_paragraph(&mut self.detail, "This Computer could not connect either.");
        self
    }

    pub(crate) fn bare_host_detail(&self) -> Option<&str> {
        (self.kind == Kind::BareHost).then_some(&self.detail)
    }

    fn presentation_for(&self, host: &str, endpoint: &str, is_local: bool, role: WorkspaceRole) -> Presentation {
        use Action::*;
        if role == WorkspaceRole::Normal && matches!(self.retry, RetryTarget::Superseded) {
            return Presentation {
                title: "Could not reopen this workspace.".into(),
                detail: self.detail.clone(),
                chip: "Host unavailable",
                actions: vec![ChangeHost],
                can_edit: false,
            };
        }
        if matches!(self.retry, RetryTarget::Unconfirmed(Unconfirmed::Create)) {
            return Presentation {
                title: format!("{host} did not confirm the new session."),
                detail: match role {
                    WorkspaceRole::Normal => self.detail.clone(),
                    WorkspaceRole::Quick => quick_session::UNCERTAIN.into(),
                },
                chip: "Not confirmed",
                actions: match role {
                    WorkspaceRole::Normal => vec![ChangeHost, EditHost],
                    WorkspaceRole::Quick => vec![EditHost],
                },
                can_edit: !is_local,
            };
        }
        let (title, mut detail, chip, mut actions) = match self.kind {
            Kind::TooOld(lo, hi) => (
                format!("Rex on {host} is too old for this app."),
                format!(
                    "It offers API r{lo}–r{hi}; this app needs r{} or later. Update Rex on {host}.",
                    control::API_MIN_REVISION
                ),
                "Server too old",
                vec![Retry],
            ),
            Kind::UnknownHostKey => (
                "SSH host key not trusted.".to_owned(),
                String::new(),
                "Host key not trusted",
                vec![ReviewHostKey, Retry],
            ),
            Kind::Certificate => (
                "Certificate not trusted.".to_owned(),
                authority(endpoint).map_or_else(
                    || format!("The app could not verify the certificate for {host}."),
                    |(name, port)| {
                        format!("The app could not verify the certificate for {name}:{}.", port.unwrap_or(443))
                    },
                ),
                "TLS error",
                vec![Retry, EditHost],
            ),
            Kind::NamedSession => (
                format!("Could not open the session on {host}."),
                String::new(),
                "Session not opened",
                vec![Retry, ChangeHost],
            ),
            Kind::InvalidAddress => {
                ("Invalid server address.".to_owned(), String::new(), "Invalid address", vec![EditHost, ChangeHost])
            }
            Kind::BareHost | Kind::Other => (
                format!("Could not connect to {host}."),
                String::new(),
                "Could not connect",
                vec![Retry, EditHost, ChangeHost],
            ),
        };
        append_paragraph(&mut detail, &self.detail);
        if matches!(self.retry, RetryTarget::Unconfirmed(_)) {
            actions = vec![ChangeHost, EditHost];
        }
        if role == WorkspaceRole::Quick {
            actions.retain(|action| *action != ChangeHost);
            if matches!(self.retry, RetryTarget::Superseded) {
                actions.clear();
            }
        } else if !is_local && actions.contains(&EditHost) && !matches!(self.retry, RetryTarget::Unconfirmed(_)) {
            append_paragraph(&mut detail, "If you change the address, select the corrected host with Switch Host.");
        }
        Presentation { title, detail, chip, actions, can_edit: !is_local }
    }
}

// Error messages and RPC codes can contain peer text, including private argv.
// Use only typed facts, known codes, and messages synthesized from OS errors.
fn safe_request_failure(e: &anyhow::Error, probe: ProbeError) -> Option<String> {
    if let Some(control::Unanswered { waited }) = e.downcast_ref::<control::Unanswered>() {
        return Some(format!("The Rex server did not reply within {waited:?}."));
    }
    if control::is_outcome_unknown(e) {
        return Some("The connection closed before the server replied.".into());
    }
    let io_error = e.chain().find_map(|cause| cause.downcast_ref::<io::Error>());
    let reason = match (probe, io_error.map(io::Error::kind)) {
        (ProbeError::Tls, _) => "The TLS handshake failed.",
        (ProbeError::Incompatible, _) => "The server did not negotiate a compatible Rex connection.",
        (_, Some(io::ErrorKind::NotFound)) => "The server socket does not exist.",
        (_, Some(io::ErrorKind::PermissionDenied)) => "Access to the connection was denied.",
        (_, Some(io::ErrorKind::ConnectionReset)) => "The connection was reset.",
        (_, Some(io::ErrorKind::UnexpectedEof)) => "The connection closed unexpectedly.",
        (ProbeError::TimedOut, _) => "The request timed out.",
        (ProbeError::AuthRequired, _) => "The server requires authentication or refused access.",
        (ProbeError::ConnectionRefused, _) => "The connection was refused.",
        (ProbeError::Unreachable, _) => "The host could not be reached.",
        _ => match control::rpc_error_code(e) {
            Some("not_found" | "session_not_found") => "The requested session no longer exists.",
            Some("busy") => "The server was busy.",
            Some("method_not_found" | "unknown_method") => "The server does not support the required request.",
            Some(_) => "The server rejected the request.",
            None => {
                let errno = io_error?.raw_os_error()?;
                return Some(format!("{}.", io::Error::from_raw_os_error(errno)));
            }
        },
    };
    Some(reason.into())
}

fn append_paragraph(text: &mut String, paragraph: &str) {
    if !paragraph.is_empty() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(paragraph);
    }
}

/// Read only the displayable host and numeric port. Never reuse the authority
/// wholesale: a CLI address can contain credentials even if Rex rejects it.
pub(crate) fn endpoint_host_label(endpoint: &str) -> Option<String> {
    authority(endpoint).map(|(host, port)| port.map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")))
}

pub(crate) fn endpoint_without_query_or_fragment(endpoint: &str) -> &str {
    endpoint.split_once(['?', '#']).map_or(endpoint, |(prefix, _)| prefix)
}

fn authority(endpoint: &str) -> Option<(&str, Option<u16>)> {
    let endpoint = endpoint_without_query_or_fragment(endpoint.trim());
    if endpoint.starts_with(['/', '.']) || endpoint.starts_with("unix://") {
        return None;
    }
    let (scheme, address) = display_scheme(endpoint);
    let authority = address.split_once('/').map_or(address, |(authority, _)| authority);
    let authority = match authority.split_once('@') {
        Some((user, host)) if scheme.is_some() && !user.is_empty() && !host.contains('@') => host,
        Some(_) => return None,
        None => authority,
    };
    let (host, port) = if let Some(end) = authority.strip_prefix('[').and_then(|s| s.find(']')) {
        let (host, suffix) = authority.split_at(end + 2);
        host[1..host.len() - 1].parse::<std::net::Ipv6Addr>().ok()?;
        (host, if suffix.is_empty() { None } else { Some(suffix.strip_prefix(':')?) })
    } else {
        let (host, port) = authority.split_once(':').map_or((authority, None), |(host, port)| (host, Some(port)));
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
            return None;
        }
        (host, port)
    };
    Some((
        host,
        match port {
            Some(p) => Some(p.parse().ok()?),
            None => None,
        },
    ))
}

pub(crate) fn display_scheme(endpoint: &str) -> (Option<&str>, &str) {
    match endpoint.split_once("://") {
        Some((scheme @ ("http" | "https" | "ws" | "wss" | "ssh"), rest)) => (Some(scheme), rest),
        _ => (None, endpoint),
    }
}

pub(crate) fn safe_host_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains(['@', '?', '#', '/']) && !name.chars().any(char::is_control)
}

#[derive(Default)]
struct StartupShell<'a> {
    argv: Option<&'a [String]>,
    folder: Option<&'a str>,
}

pub enum StartupNotice {
    Transfer(String),
    SessionFolderFallback(String),
}

fn retire_missing_quick(target: &mut quick_session::Target, progress: &Progress) -> anyhow::Error {
    if target.retire_pending().is_err() {
        return quick_session::SelectionError(
            "Could not clear the missing Quick Terminal session. Check quick-terminal.json and retry.",
        )
        .into();
    }
    progress.settled(RetryTarget::Superseded);
    quick_session::SelectionError("The session no longer exists. Reopen Quick Terminal.").into()
}

async fn attempt_with_shell(
    server: &str,
    label: Option<&str>,
    progress: Progress,
    role: WorkspaceRole,
    shell: StartupShell<'_>,
    attach_outcome: &mut Option<AttachOutcome>,
) -> Result<(Attachment, Option<StartupNotice>), Box<StartupFailure>> {
    *attach_outcome = None;
    let Some(retry) = progress.target() else { return Err(Box::new(StartupFailure::unconfirmed(Unconfirmed::Create))) };
    let exact = match &retry {
        RetryTarget::Original(Opening::Exact(exact)) => Some(exact.clone().host_target()),
        RetryTarget::Original(Opening::Restart(target)) => {
            Some(session::HostTarget::ExactSession { id: target.session.clone(), label: String::new() })
        }
        _ => None,
    };
    if let Some(exact) = exact {
        let list_at = Instant::now();
        let timeout = if server.trim().starts_with("ssh://") { SSH_HOST_SWITCH_TIMEOUT } else { HOST_SWITCH_TIMEOUT };
        let session::AttachedHost { connection, ctl, events, session_id, view, sessions, seq, instance_id, .. } =
            session::connect_host_target_observed(server, "rex-gui", label, exact, timeout, None, attach_outcome)
                .await
                .map_err(|error| Box::new(StartupFailure::exact(error, retry)))?;
        return Ok((
            Attachment { quick: None, connection, ctl, events, session_id, view, sessions, seq, list_at, instance_id },
            None,
        ));
    }
    let mut phase = Phase::Connect;
    let attached = async {
        let (ctl, events) = Control::connect_as_labeled(server, "rex-gui", label).await.inspect_err(|_| {
            if rex_core::server::check_address(server).is_err() {
                phase = Phase::BadAddress;
            }
        })?;
        let connection = ctl.connection();
        let list_at = Instant::now();
        let named = matches!(retry, RetryTarget::Original(Opening::Pick(Some(_))) | RetryTarget::NamedSession(_));
        phase = if named { Phase::Resolve } else { Phase::List };
        let mut quick =
            (role == WorkspaceRole::Quick).then(|| quick_session::load_target(server)).transpose().map_err(|_| {
                quick_session::SelectionError("Could not read or lock quick-terminal.json. Check the file and retry.")
            })?;
        if matches!(retry, RetryTarget::Original(Opening::QuickTerminal))
            && quick.as_ref().is_some_and(quick_session::Target::unresolved)
        {
            // Only a unique match can turn an unanswered create into an exact attach retry.
            progress.settled(RetryTarget::Unconfirmed(Unconfirmed::Create));
        }
        let (sessions, seq, instance_id) =
            session::bootstrap_inventory(&ctl, connection, named || quick.is_some()).await?;
        let welcome = if matches!(retry, RetryTarget::Original(Opening::Welcome)) {
            use crate::onboarding::reopen::{Reopen, locate_on_server};

            let socket = crate::attachments::Socket::new(ctl.clone(), connection);
            match locate_on_server(&socket, &sessions, "").await? {
                Reopen::Found { session, .. } => Some(session),
                missing => {
                    phase = Phase::Create;
                    let previous = progress.begin(Unconfirmed::Create)?;
                    match missing.ensure_session(&socket).await {
                        Err(error) if session::create::is_create_unconfirmed(&error) => return Err(error),
                        Err(error) if control::rpc_error_code(&error).is_some() => {
                            progress.settled(RetryTarget::Original(Opening::Pick(None)));
                            None
                        }
                        result => {
                            progress.settled(previous);
                            Some(result?)
                        }
                    }
                }
            }
        } else {
            None
        };
        let mut notice = None;
        let initial = match (&mut quick, &retry) {
            (Some(target), RetryTarget::Original(Opening::QuickTerminal)) => target.choose_target(&sessions)?,
            (Some(target), RetryTarget::SaveQuick { id, generation }) if target.accepts_save(*generation, id) => {
                target.created(id)?;
                InitialSession::Attach(id)
            }
            (Some(target), RetryTarget::Quick { id, generation }) if target.accepts_retry(*generation) => {
                InitialSession::Attach(id)
            }
            (Some(_), _) => {
                progress.settled(RetryTarget::Superseded);
                return Err(quick_session::SelectionError(
                    "Another window changed the Quick Terminal session. Reopen Quick Terminal.",
                )
                .into());
            }
            (None, _) if let Some(id) = &welcome => InitialSession::Attach(id),
            (None, _) => retry.initial_session(&sessions)?,
        };
        let session_id = match initial {
            InitialSession::Resolve(query) => {
                let id = unique(session::pick_launch_target(&sessions, query))?;
                // Retry checks the same ID even if another session acquires the name.
                progress.settled(RetryTarget::NamedSession(id.to_owned()));
                unique(session::confirm_launch_target(&ctl, connection, id, &sessions).await?)?
            }
            InitialSession::Attach(id) if named => {
                unique(session::confirm_launch_target(&ctl, connection, id, &sessions).await?)?
            }
            InitialSession::Attach(id) => {
                let id = id.to_owned();
                if let Some(target) = &mut quick {
                    progress.settled(RetryTarget::Quick { id: id.clone(), generation: target.generation() });
                    if target.pending_id() == Some(&id) && !sessions.iter().any(|row| row.id == id) {
                        return Err(retire_missing_quick(target, &progress));
                    }
                } else if welcome.is_none() && !matches!(retry, RetryTarget::CreatedSession(_)) {
                    progress.settled(RetryTarget::ExactSession(id.clone()));
                }
                id
            }
            InitialSession::Transfer { id, tab, name } => {
                phase = Phase::Attach;
                let transfer_outcome = Mutex::new(None);
                let result = move_tab::attach(id, tab, name, &sessions, |call| {
                    use move_tab::AttachCall;
                    let (ctl, progress) = (&ctl, &progress);
                    let transfer_outcome = &transfer_outcome;
                    async move {
                        let previous = match &call {
                            AttachCall::Rename(_) | AttachCall::Focus(_) => {
                                Some(progress.begin(Unconfirmed::Transfer)?)
                            }
                            AttachCall::Attach | AttachCall::View => None,
                        };
                        let attaches = matches!(call, AttachCall::Attach);
                        let (method, args) = call.request(id);
                        let reply = ctl.request_on_connection(connection, method, args).await;
                        if attaches {
                            *transfer_outcome.lock().unwrap() = Some(AttachOutcome::from_result(&reply));
                        }
                        if let Some(previous) = previous
                            && !reply.as_ref().is_err_and(control::is_outcome_unknown)
                        {
                            progress.settled(previous);
                        }
                        reply
                    }
                })
                .await;
                *attach_outcome = transfer_outcome.into_inner().unwrap();
                let (view, warning) = result?;
                let session_id = id.to_owned();
                return Ok((
                    Attachment {
                        quick: None,
                        connection,
                        ctl,
                        events,
                        session_id,
                        view,
                        sessions,
                        seq,
                        list_at,
                        instance_id,
                    },
                    warning.map(StartupNotice::Transfer),
                ));
            }
            InitialSession::Create(name) => {
                use session::create::CreateSession;

                let launch = match &retry {
                    RetryTarget::Original(Opening::NewSession(launch)) => Some(&**launch),
                    _ => None,
                };
                // A command from the command line replaces Startup command.
                let argv = launch
                    .and_then(|launch| launch.command.as_deref())
                    .or(shell.argv.filter(|_| role != WorkspaceRole::Quick));
                // The command line's folder was checked before the window opened.
                let (cwd, fallback) = match launch.and_then(|launch| launch.cwd.clone()) {
                    Some(cwd) => (Some(cwd), None),
                    None => {
                        let folder = if launch.is_some() { shell.folder } else { None };
                        super::shell_creation::resolve_new_session_folder(folder).await
                    }
                };
                notice = fallback.map(StartupNotice::SessionFolderFallback);
                let input = match launch.filter(|l| l.hold).and_then(|l| l.command.as_deref()) {
                    Some(command) => CreateSession::held_command(name, command, cwd.as_deref()),
                    None => CreateSession::shell_in(name, argv, cwd.as_deref()),
                };
                phase = Phase::Create;
                let mut target = progress.begin(Unconfirmed::Create)?;
                if let Some(quick) = &mut quick
                    && quick.begin_create().is_err()
                {
                    progress.settled(target);
                    return Err(quick_session::SelectionError(
                        "Could not save quick-terminal.json. No session was created.",
                    )
                    .into());
                }
                let created = async { ctl.prepare_creation(connection)?.with(input).session_id().await }.await;
                let result = target.created(created);
                if let Some(quick) = &mut quick {
                    match &result {
                        Ok(id) => {
                            progress.settled(RetryTarget::SaveQuick { id: id.clone(), generation: quick.generation() });
                            quick.created(id)?;
                            target = RetryTarget::Quick { id: id.clone(), generation: quick.generation() };
                        }
                        Err(error) if !session::create::is_create_unconfirmed(error) => quick.refused()?,
                        Err(_) => {}
                    }
                }
                progress.settled(target);
                if result.as_ref().is_err_and(session::create::is_create_unconfirmed) {
                    let ctl = ctl.clone();
                    tokio::spawn(async move {
                        session::reconcile_session_list(&ctl, connection).await;
                        ctl.close();
                    });
                }
                result?
            }
        };
        phase = if named { Phase::AttachNamed } else { Phase::Attach };
        let view = session::attach_on_connection_observed(&ctl, connection, &session_id, attach_outcome).await;
        if let Err(error) = &view
            && control::rpc_error_code(error) == Some("session_not_found")
            && let Some(target) = &mut quick
            && target.pending_id() == Some(&session_id)
        {
            return Err(retire_missing_quick(target, &progress));
        }
        let mut view = view?;
        if welcome.is_some() {
            let block = session::blocks(&view)
                .find(|block| crate::onboarding::is_onboarding(block))
                .and_then(|block| block["block_id"].as_str())
                .ok_or_else(|| anyhow::anyhow!("Could not find the walkthrough's pane"))?;
            let active = rex_core::view::SessionView::of(&view).active_window().and_then(|tab| tab.focused_block_id());
            if active != Some(block) {
                let previous = progress.begin(Unconfirmed::ExactFocus)?;
                let selected = session::select_attached_pane(&ctl, connection, &session_id, block, &view).await;
                if !selected.as_ref().is_err_and(control::is_outcome_unknown) {
                    progress.settled(previous);
                }
                anyhow::ensure!(selected?, "Could not select the walkthrough's pane");
                view = session::confirmed_pane_view(&ctl, connection, &session_id, block)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("Could not confirm the walkthrough's pane"))?;
            }
        }
        anyhow::Ok((
            Attachment { quick, connection, ctl, events, session_id, view, sessions, seq, list_at, instance_id },
            notice,
        ))
    };
    attached.await.map_err(|e| Box::new(StartupFailure::classify(&e, phase, progress.target().unwrap_or(retry))))
}

impl Workspace {
    pub(super) fn on_initial_failure(&mut self, failure: StartupFailure) {
        if !matches!(self.status(), Link::Connecting) {
            return;
        }
        if std::mem::take(&mut self.falls_back)
            && self.role != WorkspaceRole::Quick
            && !self.has_chosen_host_switch()
            // An empty fallback host would create a second session for this launch.
            && !matches!(failure.retry, RetryTarget::CreatedSession(_) | RetryTarget::Unconfirmed(Unconfirmed::Create))
        {
            let host_name = self.startup_host_name();
            let seq = self.start_pre_flight_switch(
                self.local_server.clone(),
                "This Computer".into(),
                session::HostTarget::Default,
                super::SwitchIntent::Automatic,
            );
            self.switches.restore_fallback = Some(super::RestoreFallback { seq, host_name, failure });
        } else {
            self.control_state.startup_failed(failure);
        }
    }

    pub(super) fn resume_initial_attach(&mut self, target: RetryTarget, cx: &mut Context<Self>) {
        self.falls_back = false;
        match target {
            RetryTarget::Unconfirmed(Unconfirmed::Create) if self.role == WorkspaceRole::Quick => {
                self.start_attach(RetryTarget::Original(Opening::QuickTerminal));
            }
            RetryTarget::Unconfirmed(kind) => self.on_initial_failure(StartupFailure::unconfirmed(kind)),
            target => self.start_attach(target),
        }
        cx.notify();
    }

    pub(super) fn pending_restart(&self) -> Option<crate::updates::restart::Target> {
        match self.pending_attach.as_ref()?.target()? {
            RetryTarget::Original(Opening::Restart(target)) => Some(target),
            _ => None,
        }
    }

    // A sibling can refresh shared hosts before this window attaches. Retire late
    // replies without the ordinary pause fallback or a later automatic reconnect.
    pub(super) fn check_restart_host(
        &mut self,
        target: &crate::updates::restart::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.can_restore_host(target)
            || matches!(self.status(), Link::StartupFailed(failure) if failure.retry == RetryTarget::Superseded)
        {
            return;
        }
        self.drop_connection(window, cx);
        self.control_state.startup_failed(StartupFailure::changed_host());
        self.reset_sidebar_hosts();
        cx.notify();
    }

    fn can_restore_host(&self, target: &crate::updates::restart::Target) -> bool {
        let Some(host) = self.remote_control.host().filter(|host| target.matches(Some(host))) else { return false };
        let unchanged = |settings: &crate::settings::Settings| {
            !settings.is_host_paused(self.endpoint())
                && settings.remote_control_source(&self.local_server, self.endpoint()).as_ref() == Some(host)
        };
        // A separate Settings process can commit a change without notifying this window.
        !crate::host_link::is_disconnected(self.endpoint())
            && unchanged(&self.settings)
            && super::remote_control::read_settings().as_ref().is_some_and(unchanged)
    }

    pub(super) fn accept_startup_result(
        &mut self,
        id: u64,
        failure: Option<StartupFailure>,
        attach_outcome: Option<AttachOutcome>,
        cx: &mut Context<Self>,
    ) -> Option<&mut PendingAttach> {
        if !self.pending_attach.as_ref()?.accepts(id) {
            return None;
        }
        // Even an exact session ID is unsafe if the host changed during the request.
        let failure = if self.pending_restart().is_some_and(|target| !self.can_restore_host(&target)) {
            StartupFailure::changed_host()
        } else if let Some(failure) = failure {
            failure
        } else {
            return self.pending_attach.as_mut();
        };
        self.pending_attach.as_mut()?.suspend();
        self.switches.take_startup_exact(Some(id));
        self.connection_receipt.fail_attempt(AttemptKey::Startup(id), attach_outcome, false);
        self.connection_receipt.observe(super::ReceiptTransition::Disconnected, cx);
        self.on_initial_failure(failure);
        cx.notify();
        None
    }

    pub(super) fn start_attach(&mut self, retry: RetryTarget) {
        self.restored_ssh = None;
        self.switches.deferred_reopen = None;
        self.switches.clear_startup_exact();
        if matches!(retry, RetryTarget::Original(Opening::Exact(_) | Opening::Restart(_))) {
            self.first_run = false;
        }
        if let RetryTarget::Original(Opening::Restart(target)) = &retry
            && !self.can_restore_host(target)
        {
            self.pending_attach = Some(PendingAttach::new(retry));
            self.control_state.startup_failed(StartupFailure::changed_host());
            return;
        }
        let (server, tx, label) = (self.endpoint().to_owned(), self.msg_tx.clone(), self.settings.client_label.clone());
        let role = self.role;
        let (argv, folder) = match role {
            WorkspaceRole::Normal => (self.startup_argv(&server), self.new_session_folder(&server)),
            WorkspaceRole::Quick => (None, None),
        };
        // A user-initiated Retry is a new foreground request, even if the
        // first attempt came from a minimized replacement or fallback.
        let mut retry = retry;
        let prompts = match &mut retry {
            RetryTarget::Original(Opening::Restart(target)) if target.quiet => {
                target.quiet = false;
                let (route, prompts) = crate::askpass::RestoredConnection::new(self.surface.window_handle.window_id());
                self.restored_ssh = Some(route);
                Some(prompts)
            }
            _ => None,
        };
        let mut pending = PendingAttach::new(retry);
        let (id, progress) = (pending.id, pending.progress.clone());
        self.connection_receipt.start_attempt(AttemptKey::Startup(id));
        pending.task = Some(self.rt.spawn(async move {
            let label = (!label.trim().is_empty()).then_some(label.trim());
            let mut attach_outcome = None;
            let shell = StartupShell { argv: argv.as_deref(), folder: folder.as_deref() };
            let attempt = attempt_with_shell(&server, label, progress, role, shell, &mut attach_outcome);
            let result = match prompts {
                Some(prompts) => prompts.scope(attempt).await,
                None => attempt.await,
            };
            let msg = match result {
                Ok((attachment, notice)) => Msg::Attached { id, attachment, notice, attach_outcome },
                Err(failure) => Msg::Failed { id, failure: *failure, attach_outcome },
            };
            if let Err(tokio::sync::mpsc::error::SendError(Msg::Attached { attachment, .. })) = tx.send(msg) {
                attachment.ctl.close();
            }
        }));
        self.pending_attach = Some(pending);
    }

    fn claim_startup_retry(&mut self) -> Option<RetryTarget> {
        let Link::StartupFailed(failure) = self.status() else { return None };
        if matches!(failure.retry, RetryTarget::Unconfirmed(_) | RetryTarget::Superseded) {
            return None;
        }
        let retry = failure.retry.clone();
        self.choose_switch_target();
        self.falls_back = false;
        self.control_state.begin_retry();
        Some(retry)
    }

    /// Retries a failed startup attach to `endpoint`, as **Retry** does, once
    /// **Start Server** found a server answering there.
    pub(crate) fn retry_after_server_start(&mut self, endpoint: &str, cx: &mut Context<Self>) {
        if rex_core::server::same_server(self.endpoint(), endpoint)
            && let Some(retry) = self.claim_startup_retry()
        {
            self.start_attach(retry);
            cx.notify();
        }
    }

    pub(crate) fn startup_failure_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(presentation) = self.startup_failure() else { return };
        if !presentation.actions.contains(&action) {
            return;
        }
        match action {
            Action::Retry => {
                if let Some(retry) = self.claim_startup_retry() {
                    // After an unanswered attach, a fresh client can open the pinned ID
                    // without creating a session or replaying anything on the old socket.
                    self.start_attach(retry);
                }
            }
            Action::ChangeHost => {
                self.command_in(Command::Host(crate::host_picker::HostVerb::Switch, None), window, cx)
            }
            Action::EditHost | Action::ReviewHostKey if presentation.can_edit => {
                let address = self.endpoint().to_owned();
                let id = self
                    .settings
                    .remote_hosts
                    .iter()
                    .find(|h| rex_core::server::same_server(&h.address, &address))
                    .map(|h| h.id.clone());
                self.open_settings_with_host_refresh(
                    Some(crate::settings_window::Section::RemoteHosts),
                    id.is_some(),
                    window,
                    cx,
                );
                Self::with_open_settings(cx, move |sw, window, cx| {
                    if let Err(why) = sw.open_startup_host(id, &address, action == Action::ReviewHostKey, window, cx) {
                        sw.toast(why, cx);
                    }
                });
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn startup_failure(&self) -> Option<Presentation> {
        let Link::StartupFailed(failure) = self.status() else { return None };
        let is_local = rex_core::server::same_server(self.endpoint(), &self.local_server);
        let host = self.startup_host_name();
        Some(failure.presentation_for(&host, self.endpoint(), is_local, self.role))
    }

    pub(crate) fn startup_host_name(&self) -> String {
        let endpoint = self.endpoint();
        if rex_core::server::same_server(endpoint, &self.local_server) {
            return "This Computer".into();
        }
        let display_host = endpoint_host_label(endpoint);
        // A saved name may have been derived from a query or fragment.
        if endpoint_without_query_or_fragment(endpoint) == endpoint
            && (display_host.is_some() || rex_core::server::is_local(endpoint))
            && let Some(host) = self.settings.remote_hosts.iter().find(|host| {
                rex_core::server::same_server(&host.address, endpoint)
                    && endpoint_without_query_or_fragment(&host.address) == host.address
                    && safe_host_name(&host.name)
            })
        {
            return host.name.clone();
        }
        display_host.unwrap_or_else(|| "Current Server".into())
    }
}
