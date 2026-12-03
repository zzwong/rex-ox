use std::time::Duration;

use super::{control, shell_creation_error};

#[::core::prelude::v1::test]
fn startup_creation_message_distinguishes_failure_from_unknown_outcome_without_echoing_argv() {
    let method = "session.new_window";
    let refused = shell_creation_error(method, true, anyhow::anyhow!("refused: private argument"));
    assert_eq!(format!("{refused:#}"), "session.new_window: Could not create the terminal");
    for has_command in [false, true] {
        let unanswered = anyhow::Error::new(control::Unanswered { waited: Duration::from_secs(1) });
        let error = shell_creation_error(method, has_command, unanswered);
        assert_eq!(
            format!("{error:#}"),
            "session.new_window: Could not confirm creation of the terminal (outcome unknown)"
        );
    }
}
