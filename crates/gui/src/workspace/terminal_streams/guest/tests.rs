use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

async fn request(listener: &UnixListener) -> (UnixStream, Vec<String>) {
    let mut socket = BufReader::new(listener.accept().await.unwrap().0);
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        headers.push(line.trim_end().to_owned());
    }
    (socket.into_inner(), headers)
}

#[tokio::test]
async fn helper_pins_the_issuing_process_and_keeps_the_address_out_of_the_url() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("helper.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let mut helper =
        Helper { socket: path.to_string_lossy().into_owned(), pid: None, name: "lab".into(), drivers: JoinSet::new() };
    let server = async {
        let (mut socket, headers) = request(&listener).await;
        assert_eq!(headers[0], "GET /api/pairing/guest?name=lab HTTP/1.1");
        let body = json!({"device_id":format!("nodekey:{}", "a".repeat(64))}).to_string();
        let reply = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        socket.write_all(reply.as_bytes()).await.unwrap();
        let (mut rejected, _) = listener.accept().await.unwrap();
        let mut byte = [0u8; 1];
        assert_eq!(tokio::io::AsyncReadExt::read(&mut rejected, &mut byte).await.unwrap(), 0);
        let (mut socket, headers) = request(&listener).await;
        assert_eq!(headers[0], "GET /api/pairing/guest/dial?name=lab HTTP/1.1");
        assert!(headers.iter().any(|line| line.eq_ignore_ascii_case("rex-pairing-address: fixture-only")));
        socket.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n").await.unwrap();
    };
    let client = async {
        let (_, pid) = helper.device().await.unwrap();
        assert_eq!(pid, std::process::id());
        assert!(helper.tunnel(pid + 1, "fixture-only").await.is_none());
        assert!(helper.tunnel(pid, "fixture-only").await.is_none());
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(server, client);
    })
    .await
    .unwrap();
}
