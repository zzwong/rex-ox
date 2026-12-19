//! Keeps the session's terminals on the host terminal's colors.

use super::*;

/// The host's colors are asked for at most this often on focus.
const THEME_RECHECK: Duration = Duration::from_secs(1);
/// How long a color query waits for its answer.
const THEME_ANSWER: Duration = Duration::from_secs(5);

impl App {
    /// A multiplexer can send its device attributes before relaying the host's
    /// background. Accept that missing color without extending negotiation.
    pub(super) fn accept_startup_background(&mut self, body: &str) {
        if self.startup_background_until.is_some_and(|until| Instant::now() < until)
            && body.starts_with("11;")
            && let Some(mut theme) = host::theme_from(std::iter::once(body))
        {
            self.startup_background_until = None;
            if let Some(current) = &self.theme {
                let background = theme["background"].take();
                theme.clone_from(current);
                theme["background"] = background;
            }
            self.update_theme(Some(theme));
        }
    }

    /// Asks the host terminal for its colors again. Focus can come and go
    /// quickly, so unless `now`, a recent answer stands.
    pub(super) fn ask_theme(&mut self, now: bool) {
        let elapsed = self.theme_checked.elapsed();
        // A query that never got its answer stops blocking new ones.
        let pending = self.theme_replies.is_some() && elapsed < THEME_ANSWER;
        if pending {
            self.theme_again |= now;
            return;
        }
        if !now && elapsed < THEME_RECHECK {
            return;
        }
        host::send_color_query();
        self.theme_replies = Some(Vec::new());
        self.theme_checked = Instant::now();
    }

    /// Replaces the colors given to the terminals when the host's changed.
    /// No answer keeps the ones they have.
    pub(super) fn update_theme(&mut self, theme: Option<Value>) {
        if theme.is_some() && theme != self.theme {
            self.theme = theme;
            self.terminals.theme_changed();
            self.send_theme();
        }
    }

    /// Gives each terminal the host's colors, so a program that asks for the
    /// background, as editors do to pick light or dark colors, gets this
    /// terminal's. The server applies them while this client owns the block.
    pub(super) fn send_theme(&mut self) {
        let Some(theme) = &self.theme else { return };
        let new: Vec<String> = self
            .blocks()
            .filter(|b| session::is_terminal(b))
            .filter_map(|b| b["block_id"].as_str())
            .filter(|b| self.terminals.needs_theme(b))
            .map(str::to_owned)
            .collect();
        for block in new {
            self.attachment.control().send(
                "block.method",
                json!({"session_id": self.attachment.session(), "block_id": block, "method": "set_theme", "args": theme}),
            );
            self.terminals.theme_attempted(block);
        }
    }
}
