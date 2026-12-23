//! Open Onboarding Session. The walkthrough is wherever its block is. The
//! session named for it can lose the block, since finishing with the migration
//! agent's pane open closes only the walkthrough's pane, and a session can be
//! renamed, so the label alone doesn't find it.

use std::future::Future;

use rex_core::{
    control,
    session::{
        self, FocusRequest, SessionEntry,
        create::{CreateSession, InitialWindow, NewWindow},
    },
};
use serde_json::{Value, json};

use super::{FLAVOR, SESSION_LABEL, WALKTHROUGH_TITLE, first_name, is_onboarding, tab_title};
use crate::workspace::{Msg, Workspace};

/// Where Open Onboarding Session goes.
#[derive(Debug, PartialEq)]
pub(super) enum Reopen {
    /// A session holding the walkthrough's block.
    Found {
        session: String,
        block: String,
    },
    /// A session named for the walkthrough that no longer holds it.
    AddTo(String),
    New,
}

/// Reads every session's view until one holds the walkthrough, the sessions
/// named for it first. `view` gives `None` for a session that has closed.
pub(super) async fn locate<F, Fut>(sessions: &[SessionEntry], current: &str, mut view: F) -> anyhow::Result<Reopen>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = anyhow::Result<Option<Value>>>,
{
    let named = |s: &&SessionEntry| s.label == SESSION_LABEL;
    let (mut unread, mut closed) = (None, Vec::new());
    for entry in sessions.iter().filter(named).chain(sessions.iter().filter(|s| !named(s))) {
        match view(entry.id.clone()).await {
            Ok(Some(view)) => {
                if let Some(block) =
                    session::blocks(&view).find(|b| is_onboarding(b)).and_then(|b| b["block_id"].as_str())
                {
                    return Ok(Reopen::Found { session: entry.id.clone(), block: block.to_owned() });
                }
            }
            Ok(None) => closed.push(entry.id.as_str()),
            Err(error) => {
                unread.get_or_insert(error);
            }
        }
    }
    // A session that couldn't be read may hold the walkthrough, and adding
    // one or making a session would then show it twice.
    if let Some(error) = unread {
        return Err(error.context("Could not look for the onboarding session"));
    }
    // Session IDs are UUIDv7, so the smallest is the oldest.
    let open: Vec<&SessionEntry> = sessions.iter().filter(named).filter(|s| !closed.contains(&s.id.as_str())).collect();
    let target = open.iter().find(|s| s.id == current).or_else(|| open.iter().min_by_key(|s| &s.id));
    Ok(target.map_or(Reopen::New, |s| Reopen::AddTo(s.id.clone())))
}

fn walkthrough_layout() -> Value {
    json!({"block": {"flavor": FLAVOR, "label": WALKTHROUGH_TITLE}})
}

fn gone(error: &anyhow::Error) -> bool {
    matches!(control::rpc_error_code(error), Some("not_found" | "session_not_found"))
}

impl Workspace {
    /// Shows the walkthrough: where its block is, else added back to the
    /// session named for it, else in a new session. The session it was
    /// opened from is where finishing returns to.
    pub fn start_onboarding(&mut self) {
        self.show_onboarding(false);
    }

    /// Open Onboarding Session, which starts over from the first page.
    pub fn restart_onboarding(&mut self) {
        self.show_onboarding(true);
    }

    fn show_onboarding(&mut self, from_the_start: bool) {
        self.onboarding_themes.reset();
        if self.installed_control().is_none() || self.is_switching() {
            return;
        }
        self.choose_switch_target();
        let current = self.shown_id().to_owned();
        let here = session::blocks(self.snapshot().raw()).any(is_onboarding)
            || self.sessions.entries.iter().any(|s| s.id == current && s.label == SESSION_LABEL);
        if !here {
            self.onboarding_return = Some(current.clone());
        }
        let user = std::env::var("USER").unwrap_or_default();
        let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
        let window_label = tab_title(first_name(&passwd, &user).as_deref());
        let steps = self.msg_tx.clone();
        self.spawn_session_switch(None, move |socket| async move {
            // The server's list, not this window's, which can trail a session closed elsewhere.
            let (sessions, _) = socket.list_sessions().await?;
            let read = |id: String| {
                let socket = socket.clone();
                async move {
                    match socket.call("session.view", json!({"session_id": id})).await {
                        Ok(view) => Ok(Some(session::unwrap_view(view))),
                        Err(error) if gone(&error) => Ok(None),
                        Err(error) => Err(error),
                    }
                }
            };
            let mut found = locate(&sessions, &current, &read).await?;
            if found == Reopen::New {
                // Another client can create the session while the list is in
                // flight, so look again right before creating one. Only
                // sessions that are new or renamed since need reading.
                let (fresh, _) = socket.list_sessions().await?;
                let unseen: Vec<SessionEntry> = fresh.into_iter().filter(|s| !sessions.contains(s)).collect();
                found = locate(&unseen, &current, &read).await?;
            }
            match found {
                Reopen::Found { session, block } => {
                    if from_the_start {
                        let first = json!({"session_id": session, "block_id": block, "args": {"step": ""}});
                        // If this fails, the walkthrough still opens on the step it had.
                        if socket.call("com.superlogical.onboarding.set_step", first).await.is_ok() {
                            let _ = steps.send(Msg::OnboardingStep { block: block.clone(), step: String::new() });
                        }
                    }
                    // Its tab need not be the session's active one. If the
                    // focus fails, the session still opens on its own tab.
                    let focus = FocusRequest::Block(block);
                    let _ = socket.call(focus.method(), focus.payload(&session)).await;
                    Ok(session)
                }
                Reopen::AddTo(session) => {
                    let window = NewWindow {
                        session_id: session.clone(),
                        layout: walkthrough_layout(),
                        window_label: Some(window_label),
                        focus: Some(true),
                    };
                    socket.new_window(window).await?;
                    Ok(session)
                }
                Reopen::New => {
                    let input = CreateSession {
                        label: Some(SESSION_LABEL.into()),
                        initial_windows: Some(vec![InitialWindow {
                            window_label: Some(window_label),
                            layout: walkthrough_layout(),
                        }]),
                    };
                    socket.create(input).await
                }
            }
        });
    }
}

#[cfg(test)]
mod tests;
