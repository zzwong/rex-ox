use std::{process::Stdio, time::Duration};

use rustix::{
    io::Errno,
    process::{self, Signal},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::{self, Instant},
};

pub(crate) const INTERFACE: &str = "org.gnome.desktop.interface";

fn command(verb: &str, schema: &str, key: &str) -> Command {
    let mut cmd = Command::new("gsettings");
    cmd.args([verb, schema, key]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    cmd
}

fn monitor_command(schema: &str, key: &str) -> Command {
    let mut cmd = command("monitor", schema, key);
    cmd.stdout(Stdio::piped());
    let parent = process::getpid();
    // Linux ties this signal to the spawning thread. The app spawns the monitor
    // on a fixed Tokio worker that stays alive until the runtime shuts down.
    // SAFETY: The hook only calls prctl and getppid and converts raw errno
    // values without allocating.
    unsafe {
        cmd.pre_exec(move || {
            process::set_parent_process_death_signal(Some(Signal::KILL))?;
            // Refuse to exec if the parent died before the signal was armed.
            if process::getppid() != Some(parent) {
                return Err(Errno::SRCH.into());
            }
            Ok(())
        });
    }
    cmd
}

async fn read(schema: &str, key: &str) -> Option<String> {
    let out = time::timeout(Duration::from_secs(2), command("get", schema, key).output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

pub(crate) async fn watch(schema: &str, key: &str, update: impl Fn(Option<&str>)) {
    let mut monitor = monitor_command(schema, key).spawn().ok();
    let initial = read(schema, key).await;
    update(initial.as_deref().map(str::trim));

    let mut lines = monitor.as_mut().and_then(|child| child.stdout.take()).map(|stdout| BufReader::new(stdout).lines());
    let mut readable = initial.is_some();
    // The CLI does not acknowledge its subscription. Reconcile soon after
    // startup and occasionally after that so a missed change cannot stick.
    let mut reconcile = time::interval_at(Instant::now() + Duration::from_secs(1), Duration::from_secs(60));
    while readable || lines.is_some() {
        tokio::select! {
            line = async { lines.as_mut().unwrap().next_line().await }, if lines.is_some() => {
                let Ok(Some(line)) = line else {
                    lines = None;
                    continue;
                };
                if let Some((name, value)) = line.split_once(':')
                    && name == key
                {
                    readable = true;
                    update(Some(value.trim()));
                }
            }
            _ = reconcile.tick() => {
                if let Some(value) = read(schema, key).await {
                    readable = true;
                    update(Some(value.trim()));
                }
            }
        }
    }
}
