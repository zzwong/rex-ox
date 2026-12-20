use serde_json::{Value, json};

use crate::focus_direction::Direction;

/// A focus choice; the caller supplies the session it was made in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusRequest {
    Block(String),
    Window(String),
    Direction { direction: Direction, wrap: bool },
    NextPane { wrap: bool },
    PreviousPane { wrap: bool },
    NextWindow { wrap: bool },
    PreviousWindow { wrap: bool },
}

impl FocusRequest {
    pub const fn method(&self) -> &'static str {
        match self {
            Self::Block(_) => "session.focus_block",
            Self::Window(_) => "session.focus_window",
            Self::Direction { .. } => "session.focus_direction",
            Self::NextPane { .. } => "session.focus_next_pane",
            Self::PreviousPane { .. } => "session.focus_previous_pane",
            Self::NextWindow { .. } => "session.focus_next_window",
            Self::PreviousWindow { .. } => "session.focus_previous_window",
        }
    }

    pub fn payload(&self, session: &str) -> Value {
        match self {
            Self::Block(block) => json!({"session_id": session, "block_id": block}),
            Self::Window(window) => json!({"session_id": session, "window_id": window}),
            Self::Direction { direction, wrap } => {
                json!({"session_id": session, "direction": direction.as_str(), "wrap": wrap})
            }
            Self::NextPane { wrap }
            | Self::PreviousPane { wrap }
            | Self::NextWindow { wrap }
            | Self::PreviousWindow { wrap } => json!({"session_id": session, "wrap": wrap}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addressed_focus_has_only_the_named_id_and_session() {
        for (request, method, payload) in [
            (FocusRequest::Block("pane".into()), "session.focus_block", json!({"session_id":"lab", "block_id":"pane"})),
            (
                FocusRequest::Window("tab".into()),
                "session.focus_window",
                json!({"session_id":"lab", "window_id":"tab"}),
            ),
        ] {
            assert_eq!(request.method(), method);
            assert_eq!(request.payload("lab"), payload);
        }
    }

    #[test]
    fn relative_focus_keeps_both_wrap_values_and_all_direction_names() {
        for wrap in [false, true] {
            for (request, method) in [
                (FocusRequest::NextPane { wrap }, "session.focus_next_pane"),
                (FocusRequest::PreviousPane { wrap }, "session.focus_previous_pane"),
                (FocusRequest::NextWindow { wrap }, "session.focus_next_window"),
                (FocusRequest::PreviousWindow { wrap }, "session.focus_previous_window"),
            ] {
                assert_eq!(request.method(), method);
                assert_eq!(request.payload("lab"), json!({"session_id":"lab", "wrap":wrap}));
            }
            for (direction, name) in [
                (Direction::Left, "left"),
                (Direction::Right, "right"),
                (Direction::Up, "up"),
                (Direction::Down, "down"),
            ] {
                assert_eq!(Direction::parse(name), Some(direction));
                let request = FocusRequest::Direction { direction, wrap };
                assert_eq!(request.method(), "session.focus_direction");
                assert_eq!(request.payload("lab"), json!({"session_id":"lab", "direction":name, "wrap":wrap}));
            }
        }
        assert_eq!(Direction::parse("Right"), None);
        assert_eq!(Direction::parse("sideways"), None);
    }
}
