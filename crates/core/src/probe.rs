//! End-to-end check that a libghostty-vt client can follow a Rex terminal.
//!
//! Creates its own session, prints known output in it, opens a data stream,
//! restores the terminal from the stream, and compares its screen with the
//! server's own rendering. The session is destroyed afterwards.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use ghostty_vt::fmt::{Format, Formatter, FormatterOptions};
use serde_json::json;

use crate::{
    control::Control,
    data::{DataConn, TERMINAL_SUBPROTOCOL},
    pane::Pane,
    session::{
        self,
        create::{CreateSession, InitialWindow, is_create_unconfirmed},
    },
};

const PROBE_LABEL: &str = "rex-tui-probe";

pub async fn run(server: &str) -> Result<()> {
    let (ctl, _events) = Control::connect(server).await.context("control connect")?;
    println!("control: connected as {}", ctl.client_id);

    let connection = ctl.connection();
    let created = ctl
        .prepare_creation(connection)?
        .with(CreateSession {
            label: Some(PROBE_LABEL.into()),
            initial_windows: Some(vec![InitialWindow {
                window_label: Some("probe".into()),
                layout: session::shell_layout(None),
            }]),
        })
        .session_and_first_block()
        .await;
    let (session_id, block_id) = match created {
        Ok(ids) => ids,
        Err(error) if is_create_unconfirmed(&error) => {
            session::start_launch_reconciliation(&ctl, connection).await;
            return Err(error.context("Session creation was not confirmed (outcome unknown)"));
        }
        Err(error) => {
            ctl.close();
            return Err(error);
        }
    };
    let result = check(server, &ctl, &session_id, &block_id).await;
    ctl.call("session.destroy", json!({"session_id": session_id})).await.ok();
    ctl.close();
    result
}

async fn check(server: &str, ctl: &Control, session_id: &str, block_id: &str) -> Result<()> {
    ctl.call("session.attach", json!({"session_id": session_id})).await.context("Could not open the probe session")?;
    println!("session: {session_id}\nblock:   {block_id}");
    let write = |data: &str| {
        ctl.call(
            "block.method",
            json!({"session_id": session_id, "block_id": block_id, "method": "write", "args": {"data": data}}),
        )
    };

    // Output written before the stream opens should arrive inside the snapshot.
    write("printf '\\033[1;31mBEFORE\\033[0m snapshot\\n'\n").await?;
    tokio::time::sleep(Duration::from_millis(800)).await;

    let ticket = ctl
        .call(
            "data.connect",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "data_ref_id": "terminal",
                "subprotocol": TERMINAL_SUBPROTOCOL,
            }),
        )
        .await?;
    let endpoint = ctl.data_endpoint(server);
    let mut dc =
        DataConn::open_at(endpoint, ticket["ticket"].as_str().context("ticket")?, TERMINAL_SUBPROTOCOL).await?;
    println!("data:    WELCOME nonce={} resume_window={}ms", dc.welcome.nonce, dc.welcome.resume_window_ms);

    // Output written after the stream opens should arrive as live VT bytes.
    write("printf '\\033[1;32mAFTER\\033[0m snapshot\\n'\n").await?;

    let mut pane = Pane::new(dc.welcome.nonce)?;
    let mut total = read_for(&mut dc, &mut pane, Duration::from_millis(1500)).await;
    println!("data:    {total} stream bytes");
    compare(ctl, session_id, block_id, &pane).await?;

    // Drop the connection without a close frame, as a lost network would,
    // and continue the stream from the exact byte count.
    let (token, nonce) = (dc.welcome.token, dc.welcome.nonce);
    drop(dc);
    write("printf '\\033[1;34mWHILE\\033[0m disconnected\\n'\n").await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut dc = DataConn::resume_at(endpoint, &token, total as u64).await.context("resume")?;
    if dc.welcome.nonce != nonce {
        bail!("resumed stream has a different nonce");
    }
    total += read_for(&mut dc, &mut pane, Duration::from_millis(1000)).await;
    println!("resume:  continued to {total} stream bytes");
    compare(ctl, session_id, block_id, &pane).await?;
    dc.close().await;
    Ok(())
}

async fn read_for(dc: &mut DataConn, pane: &mut Pane, d: Duration) -> usize {
    let mut n = 0;
    let deadline = tokio::time::Instant::now() + d;
    while let Ok(chunk) = tokio::time::timeout_at(deadline, dc.next_chunk()).await {
        let Ok(c) = chunk else { break };
        n += c.len();
        pane.feed(&c);
    }
    n
}

async fn compare(ctl: &Control, session_id: &str, block_id: &str, pane: &Pane) -> Result<()> {
    let Some(term) = pane.terminal() else {
        bail!("snapshot never decoded: {}", pane.error.as_deref().unwrap_or("no error"));
    };

    let ours = String::from_utf8_lossy(
        &Formatter::new(term, FormatterOptions::new().with_format(Format::Plain).with_trim(true))
            .and_then(|mut f| f.format_alloc())
            .map_err(|e| anyhow::anyhow!("format: {e:?}"))?,
    )
    .trim_end()
    .to_owned();
    let theirs = ctl
        .call(
            "block.method",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "method": "format",
                "args": {"format": "text", "trim": true},
            }),
        )
        .await?["content"]
        .as_str()
        .unwrap_or_default()
        .trim_end()
        .to_owned();

    println!("\n--- client screen (libghostty-vt) ---\n{ours}\n--- server screen ---\n{theirs}\n---");
    if normalize(&ours) != normalize(&theirs) {
        bail!("screens differ");
    }
    println!("match: yes");
    Ok(())
}

/// Ignores blank-line padding, which differs with how much of the screen each side formats.
fn normalize(s: &str) -> Vec<&str> {
    s.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect()
}
