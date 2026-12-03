//! Native SMTP inbound protocol coverage.

#![cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
#![allow(missing_docs)]

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[path = "support/phase5.rs"]
mod support;

#[expect(
    clippy::expect_used,
    reason = "SMTP fixture errors need actionable context"
)]
async fn read_reply<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> String {
    let mut response = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read SMTP reply");
        let continuation = line.as_bytes().get(3) == Some(&b'-');
        response.push_str(&line);
        if !continuation {
            return response;
        }
    }
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "SMTP fixture errors need actionable context"
)]
async fn native_smtp_listener_routes_recipients_and_queues_mail() {
    let harness = support::setup().await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind SMTP test listener");
    let address = listener.local_addr().expect("SMTP test address");
    let state = std::sync::Arc::clone(&harness.state);
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept SMTP test client");
        wasi_mailer::smtp::handle_client(state, stream)
            .await
            .expect("serve SMTP test session");
    });

    let client = TcpStream::connect(address)
        .await
        .expect("connect to local SMTP listener");
    let (reader, mut writer) = client.into_split();
    let mut reader = BufReader::new(reader);
    assert!(read_reply(&mut reader).await.starts_with("220"));

    writer
        .write_all(b"EHLO test.local\r\n")
        .await
        .expect("EHLO");
    assert!(read_reply(&mut reader).await.starts_with("250"));
    writer
        .write_all(b"MAIL FROM:<sender@outside.test>\r\n")
        .await
        .expect("MAIL FROM");
    assert!(read_reply(&mut reader).await.starts_with("250"));
    writer
        .write_all(b"RCPT TO:<alice@example.test>\r\n")
        .await
        .expect("valid RCPT TO");
    assert!(read_reply(&mut reader).await.starts_with("250"));
    writer
        .write_all(b"RCPT TO:<nobody@unknown.test>\r\n")
        .await
        .expect("unknown RCPT TO");
    assert!(read_reply(&mut reader).await.starts_with("550"));
    writer.write_all(b"DATA\r\n").await.expect("DATA");
    assert!(read_reply(&mut reader).await.starts_with("354"));
    writer
        .write_all(
            b"From: sender@outside.test\r\nTo: alice@example.test\r\nSubject: SMTP test\r\n\r\nhello\r\n.\r\n",
        )
        .await
        .expect("message body");
    assert!(read_reply(&mut reader).await.starts_with("250"));
    writer.write_all(b"QUIT\r\n").await.expect("QUIT");
    assert!(read_reply(&mut reader).await.starts_with("221"));
    server.await.expect("SMTP server task");
    assert_eq!(harness.queue.pending_len().expect("inbound queue"), 1);
}
