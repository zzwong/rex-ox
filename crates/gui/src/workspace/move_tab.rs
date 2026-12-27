//! Transfer on the originating connection; open a separately attached window only after acknowledgment.

use super::*;
use anyhow::{Result, ensure};
use rex_core::session::create::{
    CreateAction, CreateSession, MalformedCreateReply, is_create_unconfirmed, unconfirmed_create_method,
};
use std::rc::Rc;

// A move can outlive its source window, but only its own app needs to wait for it.
#[derive(Default)]
struct PendingMoves(Rc<()>);
impl Global for PendingMoves {}

// Settings can prune SSH tunnels from a temporary runtime even with no workspace open.
static PENDING_SSH: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

struct PendingWindow {
    _claim: Rc<()>,
    ssh: Option<String>,
}

impl PendingWindow {
    fn on(server: &str, cx: &mut App) -> Self {
        crate::updates::idle::interrupt(cx);
        let server = server.trim();
        let ssh = server.starts_with("ssh://").then(|| {
            PENDING_SSH.lock().unwrap().push(server.to_owned());
            server.to_owned()
        });
        Self { _claim: cx.default_global::<PendingMoves>().0.clone(), ssh }
    }
}

impl Drop for PendingWindow {
    fn drop(&mut self) {
        let Some(server) = &self.ssh else { return };
        let mut pending = PENDING_SSH.lock().unwrap();
        if let Some(index) = pending.iter().position(|address| address == server) {
            pending.swap_remove(index);
        }
    }
}

pub(crate) fn move_pending(cx: &App) -> bool {
    cx.try_global::<PendingMoves>().is_some_and(|moves| Rc::strong_count(&moves.0) > 1)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn restart_waits_for_a_pending_move_even_after_its_source_closes() {
    use crate::updates::restart::{Blocked, Restart, blocked};
    let app = gpui_kit::TestAppContext::single();
    app.update(|cx| Restart::default().install(true, cx));
    let other = gpui_kit::TestAppContext::single();
    other.update(|cx| Restart::default().install(true, cx));
    let pending = app.update(|cx| PendingWindow::on("/lab/rex.sock", cx));
    assert_eq!(app.update(blocked), Some(Blocked::Transfers));
    assert_eq!(other.update(blocked), Some(Blocked::Empty));
    assert!(!app.update(|cx| last_window_quits(cx)));
    assert!(other.update(|cx| last_window_quits(cx)));
    drop(pending);
    assert_eq!(app.update(blocked), Some(Blocked::Empty));
}

pub(crate) fn quit_if_idle(cx: &mut App) {
    if cx.windows().is_empty() && last_window_quits(cx) {
        cx.quit();
    }
}

/// Whether closing the one window that is open would quit the app.
pub(crate) fn last_window_quits(cx: &App) -> bool {
    cx.windows().len() <= 1 && !move_pending(cx) && !crate::activation::background::waiting(cx)
}

pub(crate) fn pending_ssh_tunnels() -> Vec<String> {
    PENDING_SSH.lock().unwrap().clone()
}

pub(super) struct MoveTab {
    connection: u64,
    session: String,
    tab: String,
    title: String,
    create: Result<CreateAction>,
    done: oneshot::Sender<Result<Destination>>,
}

#[derive(Debug)]
struct Destination {
    id: String,
    name: String,
    tab: String,
}

impl Destination {
    fn open(self, window: impl FnOnce(Opening) -> Result<()>) -> Result<()> {
        window(Opening::Transferred { id: self.id, tab: self.tab, name: self.name.clone() }).map_err(|error| {
            crate::window_open::log_failure("the new workspace window", &error);
            anyhow::anyhow!("Window didn’t open. Find {:?} in the session list.", self.name)
        })
    }
}

impl MoveTab {
    pub(super) async fn run(self, ctl: &Control) -> bool {
        let result = transfer(
            &self.session,
            &self.tab,
            &self.title,
            |method, args| ctl.request_on_connection(self.connection, method, args),
            |input| async move { self.create?.with(input).session_id().await },
        )
        .await;
        let unknown = result.as_ref().is_err_and(rex_core::control::is_outcome_unknown);
        let _ = self.done.send(result);
        unknown
    }
}

impl Workspace {
    pub(crate) fn move_active_tab_to_new_window(&mut self, event_time: Option<u32>, cx: &mut Context<Self>) {
        match self.tab_for_new_window(None) {
            Ok(tab) => self.move_tab_to_new_window(tab.to_owned(), event_time, cx),
            Err(why) => {
                self.toast(why.message(), false);
                cx.notify();
            }
        }
    }

    pub(crate) fn move_tab_to_new_window(&mut self, tab: String, event_time: Option<u32>, cx: &mut Context<Self>) {
        if let Err(why) = self.tab_for_new_window(Some(&tab)) {
            self.toast(why.message(), false);
            cx.notify();
            return;
        }
        let moves_stage = self.main_tab_id() == Some(&tab);
        if moves_stage {
            self.selecting_focus();
        }
        let (done, receipt) = oneshot::channel();
        let muted = self.tab_flags(&tab).muted;
        let create = self
            .installed_control()
            .context("not connected")
            .and_then(|ctl| ctl.prepare_creation(self.accepted_epoch()));
        let job = MoveTab {
            connection: self.accepted_epoch(),
            session: self.shown_id().to_owned(),
            title: self.tab_title_by_id(&tab),
            tab,
            create,
            done,
        };
        let focus = moves_stage.then(|| self.expect_compound_focus()).flatten();
        if !self.ordered_tx.as_ref().is_some_and(|tx| tx.send(Ordered::MoveTab(job, focus)).is_ok()) {
            self.toast("Couldn't move the tab: not connected", true);
            cx.notify();
            return;
        }
        let stamp = transfer_tab::Stamp { incarnation: self.incarnation(), connection: self.accepted_epoch() };
        self.tab_transfers.start_new_window(stamp);
        cx.notify();
        // The server and the request belong to the originating workspace, even if the user
        // switches hosts or closes that window while the transfer is in flight.
        let (rt, home, server, cli) =
            (self.rt.clone(), self.local_server.clone(), self.endpoint().to_owned(), self.started_via_cli_server);
        let pending = PendingWindow::on(&server, cx);
        cx.spawn(async move |source, cx| {
            let result = receipt.await.context("Lost the move result").and_then(|result| result);
            cx.update(|cx| {
                let _ = source.update(cx, |ws, cx| {
                    ws.tab_transfers.finish_new_window(stamp);
                    if ws.incarnation() == stamp.incarnation
                        && ws.current_control(stamp.connection)
                        && result.as_ref().is_err_and(|error| unconfirmed_create_method(error).is_some())
                    {
                        ws.refresh_sessions();
                    }
                    cx.notify();
                });
                let prune = server.trim().starts_with("ssh://").then(|| rt.clone());
                let opened = result.and_then(|dest| {
                    if muted {
                        crate::attention::Store::open(&server).set_tab(
                            &dest.id,
                            &dest.tab,
                            crate::attention::TabFlags { muted: true, unread: false },
                        );
                    }
                    gpui_linux::with_x11_window_activation(event_time, || {
                        dest.open(|opening| {
                            open_workspace(
                                rt,
                                home,
                                server,
                                opening,
                                cli,
                                crate::activation::Publication::BestEffort,
                                cx,
                            )
                        })
                    })
                });
                if let Err(error) = opened {
                    let unknown = unconfirmed_create_method(&error).is_some();
                    let text = if unknown {
                        CreatedThing::Session.unconfirmed(&error)
                    } else {
                        format!("Move Tab to New Window: {}", creation_error_toast(&error))
                    };
                    let report = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                        if unknown {
                            ws.toast_unconfirmed_create(text.clone());
                        } else {
                            ws.toast(text.clone(), true);
                        }
                        cx.notify();
                    };
                    if source
                        .update(cx, |ws, cx| {
                            if unknown {
                                ws.notice_unconfirmed_create(stamp.incarnation, text.clone());
                                cx.notify();
                            } else {
                                report(ws, cx);
                            }
                        })
                        .is_err()
                        && !workspace_windows(cx)
                            .into_iter()
                            .any(|window| window.update(cx, |ws, _, cx| report(ws, cx)).is_ok())
                    {
                        eprintln!("rex-gui: Move Tab to New Window: {error:#}");
                    }
                }
                drop(pending);
                if let Some(rt) = prune {
                    prune_all_ssh_tunnels(&rt, &crate::settings::Settings::load(), cx);
                }
                quit_if_idle(cx);
            });
        })
        .detach();
    }
}

fn session_name(title: &str, labels: &HashSet<&str>) -> String {
    const LIMIT: usize = 128;
    let cleaned = title.replace(char::is_control, " ");
    let title = cleaned.trim();
    let base = if title.is_empty() { "Tab" } else { title };
    for n in 1u64.. {
        let suffix = if n == 1 { String::new() } else { format!(" ({n})") };
        let mut label: String = base.chars().take(LIMIT - suffix.len()).collect();
        label.truncate(label.trim_end().len());
        label.push_str(&suffix);
        if !labels.contains(label.as_str()) {
            return label;
        }
    }
    unreachable!("a server's session count is bounded")
}

pub(super) fn check_source(view: Value, source: &str, tab: &str, can_empty: bool) -> Result<()> {
    let view = session::unwrap_view(view);
    let view = SessionView::of(&view);
    ensure!(view.session_id() == Some(source) && view.window(tab).is_some(), "The tab is no longer in this session");
    ensure!(can_empty || view.windows().nth(1).is_some(), "This is the session's only tab");
    Ok(())
}

async fn transfer<F: Future<Output = Result<Value>>, C: Future<Output = Result<String>>>(
    source: &str,
    tab: &str,
    title: &str,
    mut call: impl FnMut(&'static str, Value) -> F,
    create: impl FnOnce(CreateSession) -> C,
) -> Result<Destination> {
    let source_id = json!({"session_id": source});
    check_source(call("session.view", source_id.clone()).await?, source, tab, false)?;
    let list = call("session.list", json!({})).await?;
    let labels: HashSet<_> = list["sessions"]
        .as_array()
        .context("Missing session list")?
        .iter()
        .map(|entry| entry["label"].as_str().context("Missing session label"))
        .collect::<Result<_>>()?;
    let name = session_name(title, &labels);
    // Omitting initial_windows creates a genuinely empty session. There is no shell to kill
    // and no close (undoable or otherwise) to record on either window's connection.
    let dest = create(CreateSession { label: Some(name.clone()), initial_windows: None }).await.map_err(|e| {
        if is_create_unconfirmed(&e) {
            e.context(format!("Creation of {name:?} was not confirmed; check the session list"))
        } else {
            e.context(format!("Could not create {name:?}"))
        }
    })?;
    if dest == source {
        return Err(anyhow::Error::new(MalformedCreateReply::for_operation::<CreateSession>())
            .context(format!("No destination ID in create reply; check the session list for {name:?}")));
    }
    let moved = async {
        // Another local action or a second client may have closed the other tab during create.
        check_source(call("session.view", source_id).await?, source, tab, false)?;
        let reply = call(
            "session.transfer_window",
            json!({"session_id":source,"window_id":tab,"to_session_id":dest,"focus":true}),
        )
        .await?;
        ensure!(reply["revision"].is_u64() && reply["to_revision"].is_u64(), "Unrecognized transfer reply");
        anyhow::Ok(())
    }
    .await;
    // session.destroy has no revision/empty precondition. Even a fresh empty view can race
    // a different client's new tab (or an unanswered transfer). Never destroy on that evidence.
    moved.with_context(|| format!("Move not confirmed; left {name:?} in the session list"))?;
    Ok(Destination { id: dest, name, tab: tab.to_owned() })
}

/// Bootstrap sees creations that raced the source window's list. Use the destination's
/// unique ID in the suffix only for that race; never overwrite a deliberate external rename.
fn collision_label(id: &str, name: &str, sessions: &[SessionEntry]) -> Option<String> {
    if !sessions.iter().any(|s| s.id == id && s.label == name)
        || !sessions.iter().any(|s| s.id != id && s.label == name)
    {
        return None;
    }
    let suffix = format!(" ({})", id.strip_prefix("session:").unwrap_or(id));
    let prefix: String = name.chars().take(128usize.saturating_sub(suffix.chars().count())).collect();
    Some(session_name(&(prefix + &suffix), &sessions.iter().map(|s| s.label.as_str()).collect()))
}

pub(super) enum AttachCall {
    Attach,
    View,
    Rename(String),
    Focus(session::FocusRequest),
}

impl AttachCall {
    pub(super) fn request(self, session: &str) -> (&'static str, Value) {
        match self {
            Self::Attach => ("session.attach", json!({"session_id": session})),
            Self::View => ("session.view", json!({"session_id": session})),
            Self::Rename(label) => ("session.set_label", json!({"session_id": session, "label": label})),
            Self::Focus(focus) => (focus.method(), focus.payload(session)),
        }
    }
}

pub(super) async fn attach<F: Future<Output = Result<Value>>>(
    id: &str,
    tab: &str,
    name: &str,
    sessions: &[SessionEntry],
    mut call: impl FnMut(AttachCall) -> F,
) -> Result<(Value, Option<String>)> {
    fn exact_window<'v>(raw: &'v Value, id: &str, tab: &str) -> Result<rex_core::view::Window<'v>> {
        let view = SessionView::of(raw);
        ensure!(view.session_id() == Some(id), "Unexpected session in destination view");
        view.window(tab).context("The tab is no longer in its destination")
    }

    let initial = session::unwrap_view(call(AttachCall::Attach).await?);
    exact_window(&initial, id, tab)?;
    let mut warnings = Vec::new();
    if initial["label"].as_str() == Some(name)
        && let Some(label) = collision_label(id, name, sessions)
        && let Err(e) = call(AttachCall::Rename(label)).await
    {
        warnings.push(format!("Session rename not confirmed: {e:#}"));
    }
    // The moved tab may have closed or lost focus before the new window opens.
    let mut fresh = session::unwrap_view(call(AttachCall::View).await?);
    exact_window(&fresh, id, tab)?;
    if SessionView::of(&fresh).active_window_id() != Some(tab) {
        let focus = session::FocusRequest::Window(tab.to_owned());
        let focused = call(AttachCall::Focus(focus)).await;
        fresh = session::unwrap_view(call(AttachCall::View).await?);
        exact_window(&fresh, id, tab)?;
        if SessionView::of(&fresh).active_window_id() != Some(tab) {
            focused.context("Could not confirm the moved tab is active")?;
            anyhow::bail!("The moved tab did not remain active");
        }
        if let Err(e) = focused {
            warnings.push(format!("Tab focus request not confirmed: {e:#}"));
        }
    }
    Ok((fresh, (!warnings.is_empty()).then(|| warnings.join("; "))))
}

#[cfg(test)]
mod tests;
