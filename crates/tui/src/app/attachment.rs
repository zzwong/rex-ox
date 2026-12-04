//! The accepted handshake belongs to this endpoint and its control handle.
//! A live welcome, an accepted session view and a successful paint are separate milestones.

use rex_core::control::Control;

pub(super) struct AcceptedAttachment {
    endpoint: String,
    control: Control,
    generation: u64,
    offline: Option<String>,
}

#[derive(PartialEq, Eq)]
pub(super) enum Recovery {
    RefreshView,
    Reattach,
}

impl AcceptedAttachment {
    pub(super) fn from_attached(endpoint: String, control: Control, generation: u64) -> Self {
        Self { endpoint, control, generation, offline: None }
    }

    pub(super) fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub(super) fn control(&self) -> &Control {
        &self.control
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn offline_reason(&self) -> Option<&str> {
        self.offline.as_deref()
    }

    pub(super) fn accepts(&self, generation: u64) -> bool {
        self.offline.is_none() && self.generation == generation && self.is_live(generation)
    }

    pub(super) fn lost(&mut self, why: String) {
        self.offline = Some(why);
    }

    fn recovery_for_back(&self, generation: u64, resumed: bool) -> Option<Recovery> {
        if !self.is_live(generation) {
            return None;
        }
        // A resume can belong to a fresh client whose first Back we skipped.
        Some(if resumed && self.control.same_client_on_connection(self.generation, generation) {
            Recovery::RefreshView
        } else {
            Recovery::Reattach
        })
    }

    fn is_live(&self, generation: u64) -> bool {
        self.control.connection() == generation && self.control.is_up()
    }
}

impl super::App {
    pub(super) fn accept_control_back(&mut self, generation: u64, resumed: bool) -> Option<Recovery> {
        let recovery = self.attachment.recovery_for_back(generation, resumed)?;
        // Forward retirement still needs the previously accepted generation.
        self.prepare_control_back(generation);
        self.attachment.generation = generation;
        self.attachment.offline = None;
        Some(recovery)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::{
        test_peer::Peer,
        tests::{no_request, recovery_fixture},
        *,
    };

    #[tokio::test]
    async fn live_welcome_does_not_accept_actions_until_back() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, _, first, listener, mut events) = recovery_fixture().await;
            assert!(app.accepts(1));
            drop(first);
            let mut next = Peer::accept(&listener, 27, true).await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            let Some(control::Event::Back { connection: 2, resumed: true }) = events.recv().await else {
                panic!("expected continuous resume");
            };
            assert_eq!(app.attachment.control().connection(), 2);
            assert!(app.attachment.control().is_up());
            for connection in [1, 2] {
                assert!(!app.accepts(connection));
                app.painted_input.publish(app.workspace, InputTarget::Pane(Some(connection))).unwrap();
                app.submit_prompt(PromptKind::NewSession(connection), "premature".into(), Some(connection));
            }
            no_request(&mut next).await;

            app.on_lost(why);
            assert!(app.attachment.offline_reason().is_some());
            app.on_back(2, true);
            assert!(app.attachment.offline_reason().is_none());
            assert!(!app.accepts(1));
            assert!(app.accepts(2));
            assert_eq!(app.view_connection, None);
            let request = next.next().await;
            assert_eq!(request["method"], "session.view");
            assert_eq!(request["payload"]["session_id"], "s");
            no_request(&mut next).await;
        })
        .await
        .unwrap();
    }
}
