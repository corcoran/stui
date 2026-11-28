//! Local HTTP stub for tests. Separate from `test_support`, which needs `App` and so isn't in the
//! library target.
#![allow(dead_code)]

/// Local HTTP server answering every request with `body`
pub(crate) async fn spawn_json_stub(body: &'static str) -> String {
    spawn_stub("200 OK", body).await.0
}

/// One request as the recording stub saw it: the request line and the full body.
#[derive(Debug)]
pub(crate) struct RecordedRequest {
    pub line: String,
    pub body: String,
}

/// Status for `spawn_recording_stub` that closes the connection without answering
pub(crate) const DROP_CONNECTION: &str = "DROP_CONNECTION";

/// Local HTTP server answering the n-th request (counted across connections) with
/// `responses[min(n, len - 1)]`, or closing the connection for `DROP_CONNECTION`. The receiver
/// yields each request with its body.
pub(crate) async fn spawn_recording_stub(
    responses: Vec<(&'static str, &'static str)>,
) -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<RecordedRequest>,
) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let counter = Arc::new(AtomicUsize::new(0));
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let tx = tx.clone();
            let counter = counter.clone();
            let responses = responses.clone();
            tokio::spawn(async move {
                let mut data: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                    match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&chunk[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&data[..header_end]).to_string();
                let content_length: usize = head
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                while data.len() < header_end + content_length {
                    match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&chunk[..n]),
                    }
                }
                let body = String::from_utf8_lossy(&data[header_end..]).to_string();
                let line = head.lines().next().unwrap_or("").to_string();
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let (status, reply) = responses[n.min(responses.len() - 1)];
                let _ = tx.send(RecordedRequest { line, body });
                if status == DROP_CONNECTION {
                    return;
                }
                let response = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    reply.len(),
                    reply
                );
                let _ = sock.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{}", addr), rx)
}

/// Local HTTP server answering every request with `status` and `body`. The receiver yields
/// each request line.
pub(crate) async fn spawn_stub(
    status: &'static str,
    body: &'static str,
) -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]);
                let _ = tx.send(request.lines().next().unwrap_or("").to_string());
                let response = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    body.len(),
                    body
                );
                let _ = sock.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{}", addr), rx)
}
