//! Local install status, explicit update actions, and client restart.

pub(crate) mod apply;
mod check;
mod guard;
mod install;
mod listing;
pub(crate) mod notice;
pub(crate) mod progress;
pub(crate) mod restart;
#[cfg(test)]
pub(crate) mod test_feed;
pub(crate) mod writer;

pub(crate) use check::{Cancellation, Outcome, check};
pub(crate) use install::{Interrupted, Status, inspect};

#[cfg(test)]
pub(crate) use check::fixture_offer;

#[cfg(test)]
fn after_lock_closes<T>(mut acquire: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match acquire() {
            // Another test can be between fork and exec with a CLOEXEC copy.
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

#[cfg(test)]
pub(crate) fn fixture_restart_status() -> Status {
    let mut value = install::tests::report();
    value["reason"] = serde_json::json!("stale_running_generation");
    value["capabilities"]["update"] = serde_json::json!(false);
    value["identity"]["selected_object"] = serde_json::json!("b".repeat(32));
    value["selected_version"] = serde_json::json!("1.2.4");
    install::tests::decode(value.to_string().as_bytes()).unwrap()
}

#[cfg(test)]
pub(crate) fn fixture_status() -> Status {
    install::tests::decode(install::tests::report().to_string().as_bytes()).unwrap()
}

/// The update is selected and this client runs it, before the user keeps it.
#[cfg(test)]
pub(crate) fn fixture_unconfirmed_status(can_roll_back: bool) -> Status {
    let mut value = install::tests::report();
    value["reason"] = serde_json::json!("unconfirmed_generation");
    value["pending"] = serde_json::json!("unconfirmed");
    value["capabilities"]["update"] = serde_json::json!(false);
    value["actions"] =
        if can_roll_back { serde_json::json!(["--confirm", "--rollback"]) } else { serde_json::json!(["--confirm"]) };
    install::tests::decode(value.to_string().as_bytes()).unwrap()
}

/// An update stopped after its journal was written. `actions` are the
/// helper's offline ways out, `--recover` or `--rollback`.
#[cfg(test)]
pub(crate) fn fixture_interrupted_status(actions: &[&str]) -> Status {
    let mut value = install::tests::report();
    value["reason"] = serde_json::json!("interrupted_install");
    value["pending"] = serde_json::json!("interrupted");
    value["capabilities"] = serde_json::json!({"update": false, "recover": actions.contains(&"--recover")});
    value["actions"] = serde_json::json!(actions);
    install::tests::decode(value.to_string().as_bytes()).unwrap()
}
