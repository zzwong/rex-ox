use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::{
    handshake::server::{ErrorResponse, Request, Response},
    protocol::{CloseFrame, frame::coding::CloseCode},
};

pub(crate) fn install_test_ssh_attachment(ctl: &mut Control, socket: PathBuf) {
    let peer = ConnectionPeer {
        client_id: ctl.client_id.clone(),
        server_client_since: ctl.connection(),
        client_since: ctl.connection(),
        ssh_attachment: Some(SshAttachment { socket, generation: 1 }),
        local_pid: None,
        local_socket: None,
    };
    ctl.peer = watch::channel((ctl.connection(), peer)).1;
}

pub(super) fn frame(code: u16, reason: &str) -> CloseFrame {
    CloseFrame { code: CloseCode::from(code), reason: reason.into() }
}

pub(crate) fn welcome(revision: u64, min: u64, max: u64, token: &str, resumed: bool) -> Value {
    json!({
        "type": "welcome", "protocol": CONTROL_SUBPROTOCOL,
        "api_revision": revision, "api_min_revision": min, "api_server_revision": max,
        "client": {"id": "fixture", "reconnect_token": token, "resumed": resumed},
        "limits": {"max_message_bytes": 1_048_576},
        "extra_field": true,
    })
}

// Tungstenite fixes the callback's error type even when it cannot fail.
#[allow(clippy::result_large_err)]
pub(crate) fn select_protocol(_: &Request, mut response: Response) -> std::result::Result<Response, ErrorResponse> {
    response.headers_mut().insert("Sec-WebSocket-Protocol", CONTROL_SUBPROTOCOL.parse().unwrap());
    Ok(response)
}

pub(crate) type PeerWs = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

pub(crate) async fn connect_for_creation_tests(
    endpoint: &str,
    offer: u64,
) -> (Control, mpsc::UnboundedReceiver<Event>) {
    Control::connect_at(endpoint, "fixture", None, Role::App, false, offer).await.unwrap()
}

pub(crate) async fn accept_revision(listener: &tokio::net::TcpListener, revision: u64, max: u64) -> PeerWs {
    let (stream, _) = listener.accept().await.unwrap();
    let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
    let hello = next_request(&mut ws).await;
    assert_eq!(hello["type"], "hello");
    let offered = hello["api_revision"].as_u64().unwrap();
    assert_eq!(offered.min(max), revision);
    ws.send(Message::text(welcome(revision, 0, max, "fixture-token", false).to_string())).await.unwrap();
    ws
}

pub(crate) async fn serve_revision<F, Fut>(revision: u64, serve: F) -> (String, tokio::task::JoinHandle<()>)
where
    F: FnOnce(PeerWs) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move { serve(accept_revision(&listener, revision, 27).await).await });
    (endpoint, peer)
}

/// Welcomes one client on loopback, then leaves its socket to `serve`.
pub(crate) async fn serve_one<F, Fut>(serve: F) -> (String, tokio::task::JoinHandle<()>)
where
    F: FnOnce(PeerWs) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
        ws.next().await.unwrap().unwrap();
        ws.send(Message::text(welcome(API_REVISION, 0, API_REVISION, "token", false).to_string())).await.unwrap();
        serve(ws).await;
    });
    (endpoint, peer)
}

pub(crate) async fn next_request(ws: &mut PeerWs) -> Value {
    loop {
        if let Message::Text(t) = ws.next().await.unwrap().unwrap() {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

pub(crate) async fn answer(ws: &mut PeerWs, request: &Value, payload: Value) {
    let reply = json!({"type": "response", "id": request["id"], "seq": 0, "payload": payload});
    ws.send(Message::text(reply.to_string())).await.unwrap();
}

/// Reads until this side closes, answering pings on the way.
pub(crate) async fn until_closed(mut ws: PeerWs) {
    while let Some(Ok(_)) = ws.next().await {}
}

pub(super) struct TempDir(pub(super) std::path::PathBuf);

impl TempDir {
    pub(super) fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::path::PathBuf::from(format!("/var/tmp/rex-core-test-{}-{name}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(super) fn sock(&self) -> String {
        self.0.join("secret-host.sock").to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
