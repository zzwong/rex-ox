//! Session-level calls and reading a session's view, shared by the clients.

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::control::Control;
use crate::view::{Block, SessionView, Window};

mod attachment;
pub mod close;
pub mod create;
mod focus;
mod list;
mod pairing;
mod resize;
mod server;
mod sizing;

pub use attachment::{
    AttachOutcome, AttachedHost, HostShell, HostSwitchError, HostTarget, LaunchTarget, attach, attach_on_connection,
    attach_on_connection_observed, bootstrap_launch_targets, confirm_launch_target, confirmed_pane_view,
    connect_host_target, connect_host_target_observed, connect_host_target_with_command,
    connect_host_target_with_shell, pick, pick_launch_target, pick_session, pick_session_on_connection,
    read_exact_host_view, select_attached_pane, switch,
};
use create::{CreateSession, NewWindow, is_create_unconfirmed};
pub use focus::FocusRequest;
pub use list::bootstrap_inventory;
pub use list::{
    SessionEntry, SessionList, attach_all, attach_all_on_connection, bootstrap, bootstrap_on_connection,
    bootstrap_session_list, checked_list_sessions_on_connection, list_sessions, list_sessions_on_connection,
    list_sessions_seq, listed_block_ids, probe_sessions, probe_sessions_detailed, reconcile_session_list,
};
pub use pairing::{
    DeviceId, PairedDevice, PairingCode, PairingFailure, PairingLink, PairingRequest, PairingState, PairingStatus,
    display_name, pairing_close, pairing_confirm, pairing_open, pairing_reject, pairing_remove,
};
pub use resize::PaneResize;
pub use server::{
    ServerListener, ServerStatus, ServerVersion, ServerWhoami, TailscaleHttps, TailscaleHttpsState, TailscaleState,
    TailscaleStatus, server_status, server_stop, server_tailscale_disable, server_tailscale_enable,
    server_tailscale_login, server_tailscale_logout, server_tailscale_rename, server_version, server_whoami,
    set_client_label, validate_client_label, validate_tailscale_hostname,
};
pub use sizing::PaneSizing;

#[cfg(test)]
#[path = "session/create_tests.rs"]
mod create_tests;
#[cfg(test)]
mod tests;

pub const SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";
/// Flavors of blocks that are terminals start with this.
pub const TERMINAL_CREATOR: &str = "com.superlogical.terminal.";

/// Creates a session with one shell. Without a label the server picks one.
pub async fn create_session(ctl: &Control, label: Option<&str>) -> Result<String> {
    create_session_on_connection(ctl, ctl.connection(), label).await
}

/// Creates a shell session on the selected connection and checks the inventory if unconfirmed.
pub async fn create_session_on_connection(ctl: &Control, connection: u64, label: Option<&str>) -> Result<String> {
    let made = create_session_with_command(ctl, connection, label, None).await;
    if made.as_ref().is_err_and(is_create_unconfirmed) {
        start_launch_reconciliation(ctl, connection).await;
        return made.context("Session creation was not confirmed (outcome unknown)");
    }
    made
}

pub(crate) async fn start_launch_reconciliation(ctl: &Control, original: u64) {
    let connection = ctl.connection();
    if ctl.same_client_on_connection(original, connection) {
        // A CLI runtime can end as soon as the caller sees its error. Give the
        // writer a chance to flush the read, without waiting for a Rex reply.
        let (sent, written) = tokio::sync::oneshot::channel();
        let _reply = ctl.request_on_connection_with_dispatch(connection, "session.list", json!({}), Some(sent));
        let _ = tokio::time::timeout(std::time::Duration::from_millis(50), written).await;
    } else {
        // A longer-lived caller may still resume this client.
        let ctl = ctl.clone();
        tokio::spawn(async move { reconcile_session_list(&ctl, original).await });
    }
}

pub async fn create_session_with_command(
    ctl: &Control,
    connection: u64,
    label: Option<&str>,
    argv: Option<&[String]>,
) -> Result<String> {
    ctl.prepare_creation(connection)?.with(CreateSession::shell(label, argv)).session_id().await
}

// This optional read must finish before host preflight's deadline for opening
// the tab, even when the peer never returns the terminal's directory.
const SOURCE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Use the shell's directory rather than OSC 7, which can refer to a path
/// on a different machine once the shell has ssh'd elsewhere.
pub async fn block_cwd_on_connection(
    ctl: &Control,
    connection: u64,
    session_id: &str,
    block_id: &str,
) -> Option<String> {
    let method = format!("{TERMINAL_CREATOR}process");
    let (process, _) = ctl
        .call_seq_on_connection_within(
            connection,
            &method,
            json!({"session_id": session_id, "block_id": block_id, "args": {}}),
            SOURCE_READ_TIMEOUT,
        )
        .await
        .ok()?;
    shell_cwd(&process)
}

/// Picks the shell's working directory from a `terminal.process` result.
/// The chain runs from the process the terminal started out to the
/// foreground one; on macOS the first is `login`, which isn't the shell.
pub fn shell_cwd(process: &Value) -> Option<String> {
    let child = process.get("child").filter(|c| c.is_object());
    let ancestors = process["ancestors"].as_array().into_iter().flatten().rev();
    let foreground = process.get("foreground").filter(|c| c.is_object());
    child
        .into_iter()
        .chain(ancestors)
        .chain(foreground)
        .find(|p| p["name"] != "login")
        .and_then(|p| p["cwd"].as_str())
        .filter(|cwd| !cwd.is_empty())
        .map(str::to_owned)
}

/// A shell block's layout, started in `cwd` when there is one.
pub fn shell_layout(cwd: Option<&str>) -> Value {
    shell_layout_with_command(cwd, None)
}

pub fn shell_layout_with_command(cwd: Option<&str>, argv: Option<&[String]>) -> Value {
    let mut block = json!({"flavor": SHELL_FLAVOR});
    if let Some(cwd) = cwd {
        block["options"]["cwd"] = json!(cwd);
    }
    if let Some(argv) = argv {
        block["options"]["command"] = json!(argv);
    }
    json!({"block": block})
}

/// Creates a tab in a session whose view the caller isn't showing.
pub async fn new_tab_in(
    ctl: &Control,
    connection: u64,
    session: &str,
    argv: Option<&[String]>,
) -> Result<Option<String>> {
    let create = ctl.prepare_creation(connection)?.with(NewWindow::new(session, shell_layout(None)));
    let source = ctl
        .call_seq_on_connection_within(connection, "session.view", json!({"session_id": session}), SOURCE_READ_TIMEOUT)
        .await
        .ok()
        .and_then(|(v, _)| focused_terminal(&unwrap_view(v)));
    create.shell_with_optional_window(source.as_deref(), argv).await
}

/// Moves `block` into a new tab of its own, which becomes the active tab.
pub async fn move_to_new_window(
    ctl: &Control,
    connection: u64,
    session: &str,
    block: &str,
    create: create::Creation<NewWindow>,
) -> Result<()> {
    move_to_new_window_with(
        create.first_block(),
        |method, payload| ctl.call_on_connection(connection, method, payload),
        session,
        block,
    )
    .await
}

/// `session.new_window` only starts new blocks, so a shell holds the new
/// tab open while `block` moves in beside it, and then closes.
///
/// The shell closes even when the move went unanswered. The server runs a
/// connection's ordered calls one at a time, so the close waits for the
/// move: a move that lands leaves `block` alone in the new tab, and one
/// that doesn't leaves nothing behind.
async fn move_to_new_window_with<F, Fut>(
    create: impl std::future::Future<Output = Result<String>>,
    mut call: F,
    session: &str,
    block: &str,
) -> Result<()>
where
    F: FnMut(&'static str, Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value>>,
{
    let holder = create.await.context("making the tab")?;
    if holder == block {
        return Err(create::MalformedCreateReply::for_operation::<NewWindow>().into());
    }
    let moved = call(
        "session.move_block",
        json!({"session_id": session, "block_id": block, "anchor_block_id": holder, "direction": "horizontal"}),
    )
    .await;
    let closed = call("block.close", json!({"session_id": session, "block_id": holder})).await;
    moved.context("moving the pane")?;
    closed.context("closing the tab's placeholder shell")?;
    Ok(())
}

/// Moves each of `blocks` into the tab that holds `anchor`, in the order
/// given, so they land side by side from left to right as they were. The
/// server closes the tab they left once it is empty.
pub async fn move_into_window(
    ctl: &Control,
    connection: u64,
    session: &str,
    blocks: &[String],
    anchor: &str,
) -> Result<usize> {
    let blocks: Vec<&str> = blocks.iter().map(String::as_str).collect();
    move_into_window_with(
        |method, payload| ctl.call_on_connection(connection, method, payload),
        session,
        &blocks,
        anchor,
    )
    .await
}

/// Each pane arrives beside the one before it, so a run of them keeps its
/// order. The first failure stops the run: the ones still where they were
/// stay there, and the calls left would only move the pane after a gap.
async fn move_into_window_with<F, Fut>(mut call: F, session: &str, blocks: &[&str], anchor: &str) -> Result<usize>
where
    F: FnMut(&'static str, Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value>>,
{
    let mut beside = anchor.to_owned();
    let mut moved = 0;
    for block in blocks {
        call(
            "session.move_block",
            json!({
                "session_id": session,
                "block_id": block,
                "anchor_block_id": beside,
                "direction": "horizontal",
                "side": "after",
                "ratio": 0.5,
            }),
        )
        .await
        .context("moving the pane")?;
        beside = (*block).to_owned();
        moved += 1;
    }
    Ok(moved)
}

/// `session.view` may answer with the view itself or wrap it.
pub fn unwrap_view(v: Value) -> Value {
    if v.get("view").is_some() { v["view"].clone() } else { v }
}

pub fn windows(view: &Value) -> impl Iterator<Item = &Value> {
    SessionView::of(view).windows().map(Window::raw)
}

pub fn active_window(view: &Value) -> Option<&Value> {
    SessionView::of(view).active_window().map(Window::raw)
}

pub fn focused_block(view: &Value) -> Option<String> {
    SessionView::of(view).active_window()?.focused_block_id().map(str::to_owned)
}

fn focused_terminal(view: &Value) -> Option<String> {
    let block = focused_block(view)?;
    SessionView::of(view).block(&block).filter(|b| is_terminal(b.raw()))?;
    Some(block)
}

pub fn window_blocks(window: &Value) -> impl Iterator<Item = &Value> {
    Window::of(window).blocks().map(Block::raw)
}

pub fn blocks(view: &Value) -> impl Iterator<Item = &Value> {
    SessionView::of(view).blocks().map(Block::raw)
}

pub fn window_of<'v>(view: &'v Value, block: &str) -> Option<&'v Value> {
    SessionView::of(view).window_of(block).map(Window::raw)
}

/// Where a pane moved into `window` lands beside: the tab's focused pane
/// when it's tiled, else the first pane of its tiled layer. A tab with no
/// tiled pane has nothing to split.
pub fn tab_anchor(window: &Value) -> Option<String> {
    let layer = window["layers"].as_array()?.iter().find(|l| l["kind"] == "tiled")?;
    let blocks: Vec<&str> =
        layer["blocks"].as_array().into_iter().flatten().filter_map(|b| b["block_id"].as_str()).collect();
    window["focused_block_id"]
        .as_str()
        .filter(|f| blocks.contains(f))
        .or_else(|| blocks.first().copied())
        .map(str::to_owned)
}

/// The tabs a pane can move to: every tab but its own, with each tab's
/// position in the session (0-based) and ID.
pub fn move_targets(view: &Value, block: &str) -> Vec<(usize, String)> {
    windows(view)
        .enumerate()
        .filter(|(_, w)| !window_blocks(w).any(|b| b["block_id"] == block))
        .filter_map(|(i, w)| Some((i, w["window_id"].as_str()?.to_owned())))
        .collect()
}

pub fn is_terminal(block: &Value) -> bool {
    crate::block_view::is_terminal(block)
}

/// A block's label when the user set one. A new block is labeled with its
/// flavor's short name, such as `shell`, or by older servers with the whole
/// flavor, and a cleared label falls back to `Block` and the end of its ID.
pub fn custom_block_label<'v>(view: &'v Value, block: &str) -> Option<&'v str> {
    block_label(SessionView::of(view).block(block)?)
}

/// The same label when the caller already has the block.
pub fn block_label(block: Block<'_>) -> Option<&str> {
    let label = block.raw()["label"].as_str().filter(|l| !l.is_empty())?;
    let flavor = block.flavor();
    let short = flavor.and_then(|f| f.rsplit('.').next());
    let default = generated_label(label, "Block ", block.id()?);
    (Some(label) != flavor && Some(label) != short && !default && !label.starts_with(TERMINAL_CREATOR)).then_some(label)
}

/// Whether a window still has the label Rex made up for it, `Window` and the
/// end of its ID, which says nothing about what's in it.
pub fn has_default_label(window: &Value) -> bool {
    let (Some(label), Some(id)) = (window["label"].as_str(), window["window_id"].as_str()) else { return true };
    label.is_empty() || generated_label(label, "Window ", id)
}

fn generated_label(label: &str, prefix: &str, id: &str) -> bool {
    label.strip_prefix(prefix).is_some_and(|suffix| suffix.len() == 8 && id.ends_with(suffix))
}
