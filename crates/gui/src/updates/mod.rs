//! Local install status, update checks and actions, and client restart.

pub(crate) mod apply;
mod check;
mod guard;
mod install;
pub(crate) mod notice;
pub(crate) mod restart;
#[cfg(test)]
pub(crate) mod test_feed;

pub(crate) use check::{Cancellation, Outcome, Source as CheckSource, begin as begin_check};
pub(crate) use install::{Status, inspect};

fn run_helper(executor: &gpui_kit::BackgroundExecutor, work: impl FnOnce() + Send + 'static) {
    #[cfg(test)]
    let work = match test_feed::run_on_test_worker(work) {
        Ok(()) => return,
        Err(work) => work,
    };
    executor.spawn(async move { work() }).detach();
}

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
pub(crate) fn fixture_package_status() -> Status {
    let mut report = install::tests::report();
    report["kind"] = serde_json::json!("dpkg");
    report["reason"] = serde_json::json!("package_manager");
    report["recovery"] = serde_json::json!("not_applicable");
    for field in ["identity", "running_version", "selected_version", "path_shadowed"] {
        report[field] = serde_json::Value::Null;
    }
    report["capabilities"]["update"] = serde_json::json!(false);
    install::tests::decode(report.to_string().as_bytes()).unwrap()
}

#[cfg(test)]
pub(crate) fn fixture_status() -> Status {
    install::tests::decode(install::tests::report().to_string().as_bytes()).unwrap()
}
