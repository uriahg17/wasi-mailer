//! Native IMAP folder discovery and staged message imports.

use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;

use async_imap::{Client, Session};
use bytes::Bytes;
use futures_util::TryStreamExt;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::storage::ObjectStore;

use crate::routes::ImapImportInput;

pub(crate) trait ImapIo: AsyncRead + AsyncWrite + Unpin + Send + Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Debug> ImapIo for T {}
pub(crate) type ImapWire = Box<dyn ImapIo>;

/// Connects and authenticates using credentials that remain in request memory only.
pub(crate) async fn connect(input: &ImapImportInput) -> Result<Session<ImapWire>> {
    let socket = timeout(
        Duration::from_secs(20),
        TcpStream::connect((input.host.as_str(), input.port)),
    )
    .await
    .map_err(|_| ForgeError::BadRequest("IMAP connection timed out".to_owned()))?
    .map_err(|_| ForgeError::BadRequest("IMAP connection failed".to_owned()))?;
    let wire: ImapWire = if input.tls {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let domain = ServerName::try_from(input.host.clone())
            .map_err(|_| ForgeError::BadRequest("invalid IMAP TLS hostname".to_owned()))?;
        let stream = timeout(
            Duration::from_secs(20),
            TlsConnector::from(Arc::new(config)).connect(domain, socket),
        )
        .await
        .map_err(|_| ForgeError::BadRequest("IMAP TLS connection timed out".to_owned()))?
        .map_err(|_| ForgeError::BadRequest("IMAP TLS connection failed".to_owned()))?;
        Box::new(stream)
    } else {
        Box::new(socket)
    };
    let mut client = Client::new(wire);
    timeout(Duration::from_secs(20), client.read_response())
        .await
        .map_err(|_| ForgeError::BadRequest("IMAP greeting timed out".to_owned()))?
        .map_err(|_| ForgeError::BadRequest("IMAP greeting failed".to_owned()))?
        .ok_or_else(|| ForgeError::BadRequest("IMAP server closed the connection".to_owned()))?;
    timeout(
        Duration::from_secs(20),
        client.login(&input.username, &input.password),
    )
    .await
    .map_err(|_| ForgeError::BadRequest("IMAP login timed out".to_owned()))?
    .map_err(|_| ForgeError::BadRequest("IMAP login failed".to_owned()))
}

/// Lists folders without returning or persisting connection credentials.
pub(crate) async fn discover_folders(input: &ImapImportInput) -> Result<Vec<String>> {
    let mut session = connect(input).await?;
    let names = timeout(Duration::from_secs(30), async {
        session
            .list(None, Some("\"*\""))
            .await?
            .try_collect::<Vec<_>>()
            .await
    })
    .await
    .map_err(|_| ForgeError::BadRequest("IMAP folder discovery timed out".to_owned()))?
    .map_err(|_| ForgeError::BadRequest("IMAP folder discovery failed".to_owned()))?;
    let mut folders: Vec<String> = names.iter().map(|name| name.name().to_owned()).collect();
    folders.sort();
    Ok(folders)
}

/// Copies messages from a selected IMAP folder into durable per-message objects.
///
/// Processing starts only after staging finishes; no password or connection details are stored.
pub(crate) async fn stage_import(
    db: &dyn Database,
    store: &dyn ObjectStore,
    job_id: &str,
    folder: &str,
    mut session: Session<ImapWire>,
) -> Result<u64> {
    let mailbox = timeout(Duration::from_secs(30), session.select(folder))
        .await
        .map_err(|_| ForgeError::BadRequest("IMAP folder selection timed out".to_owned()))?
        .map_err(|_| ForgeError::BadRequest("IMAP folder selection failed".to_owned()))?;
    let mut staged = 0_u64;
    for first in (1..=mailbox.exists).step_by(100) {
        let status = db
            .query_one(
                "SELECT status FROM import_jobs WHERE id = ?",
                &[SqlValue::from(job_id)],
            )
            .await?
            .ok_or_else(|| ForgeError::NotFound("import job not found".to_owned()))?;
        if status.text("status")? == "cancelled" {
            return Ok(staged);
        }
        let last = first.saturating_add(99).min(mailbox.exists);
        let raw_messages = timeout(Duration::from_secs(60), async {
            let fetches = session
                .fetch(format!("{first}:{last}"), "BODY.PEEK[]")
                .await?;
            fetches.try_collect::<Vec<_>>().await
        })
        .await
        .map_err(|_| ForgeError::BadRequest("IMAP message fetch timed out".to_owned()))?
        .map_err(|_| ForgeError::BadRequest("IMAP message fetch failed".to_owned()))?;
        for message in raw_messages {
            if let Some(raw) = message.body() {
                let key = format!("import-jobs/{job_id}/message-{staged}.eml");
                store
                    .put(&key, Bytes::copy_from_slice(raw), Some("message/rfc822"))
                    .await?;
                staged += 1;
            }
        }
    }
    db.execute(
        "UPDATE import_jobs SET total = ?, status = 'queued', updated_at = ? WHERE id = ? AND status != 'cancelled'",
        &[
            SqlValue::from(staged as i64),
            SqlValue::from(unix_time()),
            SqlValue::from(job_id),
        ],
    )
    .await?;
    Ok(staged)
}

fn unix_time() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::MIGRATIONS;
    use crate::seed::seed_demo_data;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use wasi_forge::db::run_migrations;
    use wasi_forge::db::sqlite::SqliteDatabase;
    use wasi_forge::storage::MemoryObjectStore;

    #[tokio::test]
    #[expect(
        clippy::expect_used,
        reason = "fixture errors need contextual diagnostics"
    )]
    async fn discovers_folders_from_native_plaintext_imap_server() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind IMAP fixture");
        let port = listener.local_addr().expect("fixture port").port();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept IMAP client");
            let (reader, mut writer) = stream.into_split();
            writer
                .write_all(b"* OK IMAP ready\r\n")
                .await
                .expect("greet");
            let mut reader = BufReader::new(reader);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.expect("read command") == 0 {
                    break;
                }
                let tag = line.split_whitespace().next().unwrap_or("A1");
                let response = if line.contains("LOGIN") {
                    format!("{tag} OK LOGIN completed\r\n")
                } else if line.contains("LIST") {
                    format!(
                        "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
                         * LIST (\\HasNoChildren) \"/\" \"Archive\"\r\n{tag} OK LIST completed\r\n"
                    )
                } else {
                    format!("{tag} BAD unsupported command\r\n")
                };
                writer
                    .write_all(response.as_bytes())
                    .await
                    .expect("send response");
            }
        });
        let input = ImapImportInput {
            mailbox_id: "mb_alice".to_owned(),
            host: "127.0.0.1".to_owned(),
            port,
            tls: false,
            username: "alice".to_owned(),
            password: "fixture-secret".to_owned(),
            folder: "INBOX".to_owned(),
        };
        let folders = discover_folders(&input).await.expect("discover folders");
        assert_eq!(folders, ["Archive", "INBOX"]);
        server.await.expect("IMAP fixture finished");
    }

    #[tokio::test]
    #[expect(
        clippy::expect_used,
        reason = "fixture errors need contextual diagnostics"
    )]
    async fn stages_native_imap_messages_without_persisting_credentials() {
        let db = SqliteDatabase::in_memory().expect("test database");
        let store = MemoryObjectStore::new();
        run_migrations(&db, MIGRATIONS).await.expect("migrations");
        seed_demo_data(&db, &store).await.expect("seed");
        db.execute(
            "INSERT INTO import_jobs
             (id, user_id, mailbox_id, source, status, filename, progress, error, cursor, total, imported, skipped, created_at, updated_at)
             VALUES ('imap-stage-test', 'usr_alice', 'mb_alice', 'imap', 'fetching', 'INBOX', 0, NULL, 0, 0, 0, 0, 1, 1)",
            &[],
        )
        .await
        .expect("create job");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind IMAP fixture");
        let port = listener.local_addr().expect("fixture port").port();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept IMAP client");
            let (reader, mut writer) = stream.into_split();
            writer
                .write_all(b"* OK IMAP ready\r\n")
                .await
                .expect("greet");
            let mut reader = BufReader::new(reader);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.expect("read command") == 0 {
                    break;
                }
                let tag = line.split_whitespace().next().unwrap_or("A1");
                if line.contains("LOGIN") {
                    writer
                        .write_all(format!("{tag} OK LOGIN completed\r\n").as_bytes())
                        .await
                        .expect("login response");
                } else if line.contains("SELECT") {
                    writer.write_all(format!("* 1 EXISTS\r\n* FLAGS (\\Seen)\r\n{tag} OK [READ-WRITE] SELECT completed\r\n").as_bytes()).await.expect("select response");
                } else if line.contains("FETCH") {
                    let raw = b"From: sender@test.invalid\r\nTo: alice@example.test\r\nSubject: IMAP sample\r\nMessage-ID: <imap-stage-test@test.invalid>\r\n\r\nMessage body\r\n";
                    writer
                        .write_all(format!("* 1 FETCH (BODY[] {{{}}}\r\n", raw.len()).as_bytes())
                        .await
                        .expect("fetch prefix");
                    writer.write_all(raw).await.expect("fetch body");
                    writer
                        .write_all(format!(")\r\n{tag} OK FETCH completed\r\n").as_bytes())
                        .await
                        .expect("fetch suffix");
                } else {
                    writer
                        .write_all(format!("{tag} BAD unsupported command\r\n").as_bytes())
                        .await
                        .expect("unsupported response");
                }
            }
        });
        let input = ImapImportInput {
            mailbox_id: "mb_alice".to_owned(),
            host: "127.0.0.1".to_owned(),
            port,
            tls: false,
            username: "alice".to_owned(),
            password: "fixture-secret".to_owned(),
            folder: "INBOX".to_owned(),
        };
        let session = connect(&input).await.expect("connect IMAP");
        assert_eq!(
            stage_import(&db, &store, "imap-stage-test", "INBOX", session)
                .await
                .expect("stage IMAP message"),
            1
        );
        server.await.expect("IMAP fixture finished");
        let job = db
            .query_one(
                "SELECT total, status, spec_json FROM import_jobs WHERE id = 'imap-stage-test'",
                &[],
            )
            .await
            .expect("query job")
            .expect("staged job");
        assert_eq!(job.i64("total").expect("total"), 1);
        assert_eq!(job.text("status").expect("status"), "queued");
        assert!(
            !job.opt_text("spec_json")
                .expect("spec")
                .unwrap_or_default()
                .contains("fixture-secret")
        );
        let message = store
            .get("import-jobs/imap-stage-test/message-0.eml")
            .await
            .expect("read staged message")
            .expect("staged message");
        assert!(message.bytes.starts_with(b"From: sender@test.invalid"));
    }
}
