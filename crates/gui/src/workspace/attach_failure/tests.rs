use std::{io, time::Duration};

use futures::{SinkExt, StreamExt};
use gpui_kit::{App, AppContext, WindowHandle, WindowOptions};
use rex_core::control::{CertificateProblem, Unanswered};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::{
    super::tests::{
        accept_test_peer, install_test_terminal_peer, test_workspace_root_at, with_test_clipboard_workspace,
        with_test_workspace,
    },
    *,
};

async fn attempt(
    server: &str,
    label: Option<&str>,
    progress: Progress,
    argv: Option<&[String]>,
    attach_outcome: &mut Option<AttachOutcome>,
) -> Result<(Attachment, Option<StartupNotice>), Box<StartupFailure>> {
    attempt_with_shell(
        server,
        label,
        progress,
        WorkspaceRole::Normal,
        StartupShell { argv, folder: None },
        attach_outcome,
    )
    .await
}

impl StartupFailure {
    fn presentation(&self, host: &str, endpoint: &str, is_local: bool) -> Presentation {
        self.presentation_for(host, endpoint, is_local, WorkspaceRole::Normal)
    }
}

fn original() -> RetryTarget {
    RetryTarget::Original(Opening::Pick(None))
}

fn startup_fixture_at(cx: &mut App, rt: &tokio::runtime::Handle, endpoint: &str) -> WindowHandle<Workspace> {
    cx.open_window_sync(WindowOptions::default(), |window, cx| {
        cx.new(|cx| {
            let mut ws = test_workspace_root_at(rt, endpoint, window, cx);
            ws.local_server = "activity-test".into();
            ws
        })
    })
    .unwrap()
}

async fn request(peer: &mut super::super::tests::TestPeer, method: &str) -> Value {
    let message = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap().unwrap().unwrap();
    let request: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
    assert_eq!(request["method"], method);
    request
}

async fn assert_no_session_request(peer: &mut super::super::tests::TestPeer) {
    let next = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
    assert!(matches!(next, None | Some(Ok(Message::Close(_)))), "unexpected request: {next:?}");
}

fn named(query: &str) -> Progress {
    Progress::new(RetryTarget::Original(Opening::Pick(Some(query.into()))))
}

async fn resolver_request(peer: &mut super::super::tests::TestPeer, id: &str) -> Value {
    let req = request(peer, "target.resolve").await;
    assert_eq!(req["payload"], json!({"kinds":["session"], "queries":[id]}));
    req
}

async fn bootstrap_reply(peer: &mut super::super::tests::TestPeer, rows: Value) {
    let req = request(peer, "session.bootstrap").await;
    respond(peer, req, json!({"attach_all":{"sessions":rows}})).await;
}

async fn refuse(peer: &mut super::super::tests::TestPeer, request: Value, code: &str) {
    let reply = json!({"type":"response", "id":request["id"], "seq":0, "error":{
        "code":code, "message":"private server description"
    }});
    peer.send(Message::text(reply.to_string())).await.unwrap();
}

async fn respond(peer: &mut super::super::tests::TestPeer, request: Value, result: Value) {
    let reply = json!({"type":"response", "id":request["id"], "seq":0, "payload":result});
    peer.send(Message::text(reply.to_string())).await.unwrap();
}

fn quick_workspace(
    cx: &mut App,
    rt: &tokio::runtime::Handle,
    endpoint: &str,
) -> (WindowHandle<Workspace>, tokio::sync::mpsc::UnboundedReceiver<Msg>) {
    let workspace = startup_fixture_at(cx, rt, endpoint);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    workspace
        .update(cx, |ws, _, _| {
            ws.msg_tx = tx;
            ws.start_opening(Opening::QuickTerminal);
        })
        .unwrap();
    (workspace, rx)
}

mod launch;
mod named_launch;
mod quick_attach;
mod quick_storage;
mod restart;
mod restore;
mod startup;
