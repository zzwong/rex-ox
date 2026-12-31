//! One unnamed text item. Rex decides the terminal mode when it receives the end message.

use super::*;
use crate::fs_transfer::{ended_early, tar};
use anyhow::{Context, ensure};

const SEND_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(crate) struct Unconfirmed;

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(crate::input::PASTE_UNCONFIRMED)
    }
}

impl std::error::Error for Unconfirmed {}

/// Queue the reservation now, while the input lane still owns its turn.
pub(crate) fn send(
    ctl: &Control,
    connection: u64,
    session: &str,
    block: &str,
    text: String,
    commit: Arc<TransferCommit>,
) -> impl Future<Output = Result<Value>> + Send + use<> {
    let at = json!({"session_id": session, "block_id": block});
    let asked = ssh_data_endpoint(ctl, connection, ctl.attached_address()).map(|forward| {
        let mut payload = at.clone();
        payload["args"] = json!({"items": [{"kind": "data", "mime": "text/plain", "size": text.len()}]});
        (forward, ctl.request_on_connection(connection, DROP, payload))
    });
    let ctl = ctl.clone();
    async move {
        let (forward, reply) = asked?;
        let references = refs(&reply.await?, 1).context("Rex didn't request the paste text")?;
        ensure!(!commit.cancelled(), "paste cancelled");
        let endpoint = forward.as_deref().unwrap_or_else(|| ctl.attached_address());
        let prepare = async {
            let conn = connect(&ctl, connection, endpoint, at, &references[0]).await?;
            let (mut tx, mut rx) = conn.ws.split();
            let size = text.len() as u64;
            let member = tar::Member { path: "text".into(), kind: Kind::File, size, mode: 0o600, mtime: 0 };
            let header = tar::header(&member);
            let tail = vec![0; tar::padding(size) as usize + tar::END.len()];
            for part in [header.as_slice(), text.as_bytes(), &tail] {
                for chunk in part.chunks(MESSAGE) {
                    ensure!(!commit.cancelled(), "paste cancelled");
                    ended_early(&mut rx)?;
                    tx.send(Message::binary(chunk.to_vec())).await?;
                }
            }
            ended_early(&mut rx)?;
            Ok::<_, anyhow::Error>((tx, rx))
        };
        let (mut tx, mut rx) =
            tokio::time::timeout(SEND_TIMEOUT, prepare).await.context("paste transfer timed out")??;
        ctl.info_on_connection(connection)?;
        ensure!(commit.begin(), "paste cancelled");
        // Even a failed send of the end message can leave the entire paste in the PTY.
        tokio::time::timeout(FINISH_TIMEOUT, async {
            tx.send(Message::binary(Vec::new())).await.map_err(|_| Unconfirmed)?;
            match next_close(&mut rx).await {
                Closed::Normal => Ok(Value::Null),
                Closed::Failed(4006, _) => bail!("Rex refused the paste"),
                _ => Err(Unconfirmed.into()),
            }
        })
        .await
        .map_err(|_| Unconfirmed)?
    }
}
