use std::{future::Future, net::SocketAddrV4, time::Duration};

// Some fixtures check a quiet period before releasing a reply.
pub const SHORT_REPLY_DEADLINE: Duration = Duration::from_millis(250);
pub const SHORT_REPLY_DEADLINE_ENDPOINT: &str = "REX_TEST_SHORT_REPLY_DEADLINE_ENDPOINT";

tokio::task_local! {
    static SHORT_REPLY_DEADLINE_SCOPE: ();
}

/// Shorten waits for controls opened by this future, including startup paths
/// that make their own connection. Other tasks keep their own deadline.
pub async fn with_short_reply_deadlines<F: Future>(future: F) -> F::Output {
    SHORT_REPLY_DEADLINE_SCOPE.scope((), future).await
}

pub(super) fn shortens_reply_deadline(server: &str) -> bool {
    SHORT_REPLY_DEADLINE_SCOPE.try_with(|()| ()).is_ok() || subprocess_fixture(server)
}

fn subprocess_fixture(server: &str) -> bool {
    // Launch tests start a real test-build executable. Its override must match
    // the fixture's own loopback endpoint, not other connections in the child.
    server
        .strip_prefix("http://")
        .and_then(|authority| authority.parse::<SocketAddrV4>().ok())
        .is_some_and(|addr| addr.ip().is_loopback())
        && std::env::var(SHORT_REPLY_DEADLINE_ENDPOINT).is_ok_and(|fixture| fixture == server)
}
