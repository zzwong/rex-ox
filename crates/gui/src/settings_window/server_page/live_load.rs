use super::*;

pub(super) fn run_on_endpoint<T: Send + 'static>(
    endpoint: String,
    work: impl FnOnce(Control) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<T>> + Send>>
    + Send
    + 'static,
) -> futures::channel::oneshot::Receiver<anyhow::Result<T>> {
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let res = match rt {
            Ok(rt) => rt.block_on(async move {
                let (ctl, _events) = Control::connect_as(&endpoint, "rex-gui").await?;
                let close_ctl = ctl.clone();
                let out = work(ctl).await;
                close_ctl.close();
                // Allow the close frame to flush before the runtime drops so the
                // server doesn't hold the short-lived client waiting to reconnect.
                tokio::time::sleep(std::time::Duration::from_millis(140)).await;
                out
            }),
            Err(e) => Err(e.into()),
        };
        let _ = tx.send(res);
    });
    rx
}

pub(super) fn run_detached<T: Send + 'static>(
    work: impl FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>> + Send + 'static,
    stopped: T,
) -> futures::channel::oneshot::Receiver<T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let res = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt.block_on(work()),
            Err(_) => stopped,
        };
        let _ = tx.send(res);
    });
    rx
}

/// Launches once, then waits for the server that launch created to answer.
pub(super) async fn start_and_confirm(
    launcher: &Launcher,
    socket: &std::path::Path,
    endpoint: &str,
    background: &BackgroundExecutor,
    launched_tx: futures::channel::oneshot::Sender<()>,
) -> Result<LiveRead, Failure> {
    let launched = server_start::launch(launcher, socket, server_start::LAUNCH_WITHIN).await?;
    let _ = launched_tx.send(());
    let deadline = Instant::now() + server_start::CONFIRM_WITHIN;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let Ok(Ok(info)) = tokio::time::timeout(left, read_started(endpoint, launcher, launched, background)).await {
            return Ok(info);
        }
        if Instant::now() + CONFIRM_POLL >= deadline {
            return Err(Failure::Unconfirmed);
        }
        tokio::time::sleep(CONFIRM_POLL).await;
    }
}

async fn read_started(
    endpoint: &str,
    launcher: &Launcher,
    launched: server_start::Launched,
    background: &BackgroundExecutor,
) -> anyhow::Result<LiveRead> {
    let (ctl, _events) = Control::connect_as(endpoint, "rex-gui").await?;
    let result = async {
        let info = read_live_info(&ctl, background, server::is_local(endpoint)).await?;
        let pid = u32::try_from(info.info.status.pid)?;
        // Running means the process that answers is the one this start created,
        // not a server another program started at the same moment.
        anyhow::ensure!(
            ctl.local_peer_pid(ctl.connection()) == Some(pid) && launched.started(pid, launcher),
            "Another process answered at the server socket."
        );
        Ok(info)
    }
    .await;
    ctl.close();
    // Allow the close frame to flush before the runtime drops so the server
    // doesn't hold the short-lived client waiting to reconnect.
    tokio::time::sleep(Duration::from_millis(140)).await;
    result
}

/// Runs the launcher once on an SSH host, then waits for a server to answer
/// through the forward. The [`Answered`] value says which server answered:
/// [`Answered::Found`] when one was already at the socket and nothing ran,
/// [`Answered::Ours`] when it reports the checked build and started after
/// the launch by the host's clock, and [`Answered::Other`] otherwise.
pub(super) async fn start_and_confirm_ssh(
    checked: &server_start::ssh::Checked,
    endpoint: &str,
    background: &BackgroundExecutor,
    launched_tx: futures::channel::oneshot::Sender<()>,
) -> Result<(LiveRead, Answered), Failure> {
    let launched = match server_start::ssh::launch(checked, server_start::LAUNCH_WITHIN).await {
        Ok(launched) => launched,
        Err(Failure::Occupied) => {
            // Something took the path after the check. Report a server that
            // answers there rather than a bare refusal.
            let found = tokio::time::timeout(server_start::CONFIRM_WITHIN, read_status(endpoint, background)).await;
            return match found {
                Ok(Ok(info)) => Ok((info, Answered::Found)),
                _ => Err(Failure::Occupied),
            };
        }
        Err(failure) => return Err(failure),
    };
    let _ = launched_tx.send(());
    let deadline = Instant::now() + server_start::CONFIRM_WITHIN;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let Ok(Ok(info)) = tokio::time::timeout(left, read_status(endpoint, background)).await {
            let answered = answered_after_launch(&info.info, &checked.build, &launched);
            return Ok((info, answered));
        }
        if Instant::now() + CONFIRM_POLL >= deadline {
            return Err(Failure::Unconfirmed);
        }
        tokio::time::sleep(CONFIRM_POLL).await;
    }
}

async fn read_status(endpoint: &str, background: &BackgroundExecutor) -> anyhow::Result<LiveRead> {
    let (ctl, _events) = Control::connect_as(endpoint, "rex-gui").await?;
    let result = read_live_info(&ctl, background, server::is_local(endpoint)).await;
    ctl.close();
    // Allow the close frame to flush before the runtime drops.
    tokio::time::sleep(Duration::from_millis(140)).await;
    result
}

pub(super) fn checked_status(reply: &serde_json::Value) -> anyhow::Result<session::ServerStatus> {
    let status = session::ServerStatus::parse(reply);
    // Optional capabilities vary by revision. The identity and session count
    // also feed the local installation check and Stop confirmation.
    anyhow::ensure!(
        status.pid > 0 && !status.instance_id.trim().is_empty() && reply["session_count"].is_u64(),
        "Invalid server.status reply."
    );
    Ok(status)
}

pub(super) async fn reread_pairing_status(endpoint: String) -> anyhow::Result<Option<PairingStatus>> {
    let rx = run_on_endpoint(endpoint, |ctl| {
        Box::pin(async move {
            let connection = ctl.connection();
            let reply = ctl.call_on_connection(connection, "server.status", json!({})).await?;
            checked_status(&reply)?;
            Ok(PairingStatus::parse(&reply["pairing"]))
        })
    });
    rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("Status check stopped.")))
}
