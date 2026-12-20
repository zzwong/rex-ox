use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

use rex_core::control;

pub(crate) struct Peer(pub WebSocketStream<TcpStream>);

impl Peer {
    pub async fn listen() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        (listener, endpoint)
    }

    pub async fn accept(listener: &TcpListener, revision: u64, resumed: bool) -> Self {
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let socket = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
            response.headers_mut().insert("Sec-WebSocket-Protocol", control::CONTROL_SUBPROTOCOL.parse().unwrap());
            Ok(response)
        })
        .await
        .unwrap();
        let mut peer = Self(socket);
        let hello = peer.next().await;
        assert_eq!(hello["type"], "hello");
        let revision = revision.min(hello["api_revision"].as_u64().unwrap());
        peer.send(json!({
            "type":"welcome", "protocol":control::CONTROL_SUBPROTOCOL,
            "api_revision":revision, "api_server_revision":revision,
            "client":{"id":"fixture", "resumed":resumed, "reconnect_token":"fixture-token"},
            "limits":{"max_message_bytes":1048576},
        }))
        .await;
        peer
    }

    pub async fn next(&mut self) -> Value {
        serde_json::from_str(&self.next_wire().await).unwrap()
    }

    async fn next_wire(&mut self) -> String {
        loop {
            if let Message::Text(text) = self.0.next().await.unwrap().unwrap() {
                return text.to_string();
            }
        }
    }

    pub async fn expect_focus_wire(&mut self, method: &str, ordered: &str, sorted: &str) -> Value {
        let text = tokio::time::timeout(std::time::Duration::from_secs(4), self.next_wire()).await.unwrap();
        let request: Value = serde_json::from_str(&text).unwrap();
        let id = &request["id"];
        assert!(id.is_string(), "{text}");
        // The workspace enables serde_json's preserve_order feature through the GUI.
        let expected = if json!({"b": 0, "a": 0}).to_string() == r#"{"b":0,"a":0}"# {
            format!(r#"{{"type":"request","id":{id},"method":"{method}","payload":{ordered}}}"#)
        } else {
            format!(r#"{{"id":{id},"method":"{method}","payload":{sorted},"type":"request"}}"#)
        };
        assert_eq!(text, expected);
        request
    }

    pub async fn answer(&mut self, request: &Value, payload: Value) {
        self.send(json!({"type":"response", "id":request["id"], "payload":payload})).await;
    }

    pub async fn send(&mut self, msg: Value) {
        self.0.send(Message::text(msg.to_string())).await.unwrap();
    }
}
