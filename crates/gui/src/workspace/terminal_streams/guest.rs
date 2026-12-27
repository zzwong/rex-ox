//! The local Rex server owns the pairing tunnel. Only the workspace control can admit it.

use std::{fmt::Write, time::Duration};

use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, StatusCode, body::Bytes, client::conn::http1, header::HeaderValue};
use hyper_util::rt::TokioIo;
use rex_core::{
    control::Control,
    revision::GUEST_TERMINAL,
    server::{self, Transport},
    stream::GuestDial,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{net::UnixStream, task::JoinSet};

pub(super) fn dial(
    settings: &crate::settings::Settings,
    ctl: &Control,
    server: &str,
    session: &str,
    block: &str,
    host: &str,
) -> Option<GuestDial> {
    if !crate::settings::direct_panes_enabled(settings.direct_panes) {
        return None;
    }
    let epoch = ctl.connection();
    if !GUEST_TERMINAL.contains(ctl.info_on_connection(epoch).ok()?.revision) {
        return None;
    }
    let transport = ctl.resolved_transport().or_else(|| server::transport(server))?;
    let (socket, pid) = match transport {
        Transport::Unix => (server.trim().trim_start_matches("unix://").to_owned(), Some(ctl.local_peer_pid(epoch)?)),
        Transport::Https | Transport::Ssh => (server::local_socket(), None),
        Transport::Http => return None,
    };
    // The pane server ID scopes key reuse, never the destination. Admission resolves the live block.
    let client = ctl.client_on_connection(epoch)?;
    let scope = Sha256::digest(json!([server, client, host]).to_string());
    let mut name = String::from("ox-");
    for byte in scope {
        write!(name, "{byte:02x}").expect("write to String");
    }
    let ctl = ctl.clone();
    let (session, block) = (session.to_owned(), block.to_owned());
    Some(Box::pin(async move {
        // Standalone Settings can revoke pairing while this workspace still has an older snapshot.
        let committed = tokio::task::spawn_blocking(crate::settings::Settings::read_committed).await.ok()?.ok()?;
        if !crate::settings::direct_panes_enabled(committed.direct_panes) {
            return None;
        }
        ctl.info_on_connection(epoch).ok()?;
        let mut helper = Helper { socket, pid, name, drivers: JoinSet::new() };
        let (device, pid) = helper.device().await?;
        let payload = json!({"session_id":session,"block_id":block,"device_id":device});
        let (reply, _) = ctl
            .call_seq_on_connection_within(epoch, "server.pairing.admit", payload, Duration::from_secs(4))
            .await
            .ok()?;
        let address = reply["address"].as_str()?;
        ctl.info_on_connection(epoch).ok()?;
        Some((epoch, helper.tunnel(pid, address).await?))
    }))
}

struct Helper {
    socket: String,
    pid: Option<u32>,
    name: String,
    // Dropping a cancelled follower must also stop a stalled HTTP driver.
    drivers: JoinSet<()>,
}

impl Helper {
    async fn connect(&mut self, expected: Option<u32>) -> Option<(http1::SendRequest<Empty<Bytes>>, u32)> {
        let socket = UnixStream::connect(&self.socket).await.ok()?;
        let peer = socket.peer_cred().ok()?;
        let pid = u32::try_from(peer.pid()?).ok()?;
        if pid == 0 || peer.uid() != rustix::process::geteuid().as_raw() || expected.is_some_and(|p| p != pid) {
            return None;
        }
        let (sender, connection) = http1::handshake(TokioIo::new(socket)).await.ok()?;
        self.drivers.spawn(async move {
            let _ = connection.with_upgrades().await;
        });
        Some((sender, pid))
    }

    async fn device(&mut self) -> Option<(String, u32)> {
        let (mut sender, pid) = self.connect(self.pid).await?;
        let req = Request::get(format!("/api/pairing/guest?name={}", self.name))
            .header("Host", "localhost")
            .body(Empty::new())
            .ok()?;
        let response = sender.send_request(req).await.ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let body = Limited::new(response.into_body(), 1024).collect().await.ok()?.to_bytes();
        let value: Value = serde_json::from_slice(&body).ok()?;
        let device = value["device_id"].as_str()?;
        let key = device.strip_prefix("nodekey:")?;
        (key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())).then(|| (device.to_owned(), pid))
    }

    async fn tunnel(&mut self, pid: u32, address: &str) -> Option<UnixStream> {
        if address.is_empty() || address.len() > 4096 {
            return None;
        }
        let mut secret = HeaderValue::from_str(address).ok()?;
        secret.set_sensitive(true);
        let (mut sender, _) = self.connect(Some(pid)).await?;
        let req = Request::get(format!("/api/pairing/guest/dial?name={}", self.name))
            .header("Host", "localhost")
            .header("Connection", "Upgrade")
            .header("Upgrade", "rex.bytes.v1")
            .header("Rex-Pairing-Address", secret)
            .body(Empty::new())
            .ok()?;
        let response = sender.send_request(req).await.ok()?;
        if response.status() != StatusCode::SWITCHING_PROTOCOLS || response.headers().get("Upgrade")? != "rex.bytes.v1"
        {
            return None;
        }
        let upgraded = hyper::upgrade::on(response).await.ok()?;
        let parts = upgraded.downcast::<TokioIo<UnixStream>>().ok()?;
        // The peer must wait for our WebSocket request before sending any bytes.
        parts.read_buf.is_empty().then(|| parts.io.into_inner())
    }
}

#[cfg(test)]
mod tests;
