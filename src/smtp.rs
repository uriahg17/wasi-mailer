//! Native SMTP transport and a minimal optional inbound listener.

use std::io;
use std::sync::Arc;

use bytes::Bytes;
use lettre::AsyncTransport;
use lettre::Tokio1Executor;
use lettre::address::{Address, Envelope};
use lettre::transport::smtp::AsyncSmtpTransport;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::mail::{MailTransport, OutboundEmail, SendReceipt};

use crate::inbound::{MAX_INBOUND_EMAIL_BYTES, ingest_raw_email};
use crate::routes::AppState;

#[derive(Debug, Deserialize)]
pub(crate) struct SmtpSettings {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: String,
    #[serde(default)]
    pub(crate) username: Option<String>,
    #[serde(default)]
    pub(crate) password: Option<String>,
}

impl SmtpSettings {
    pub(crate) fn from_value(value: &serde_json::Value) -> Result<Self> {
        let settings: Self = serde_json::from_value(value.clone())
            .map_err(|_| ForgeError::BadRequest("invalid SMTP provider settings".to_owned()))?;
        if settings.host.trim().is_empty()
            || settings.host.bytes().any(|byte| {
                byte.is_ascii_whitespace() || matches!(byte, b'/' | b'\\' | b'@' | b':')
            })
            || settings.port == 0
            || !matches!(settings.tls.as_str(), "starttls" | "tls" | "none")
            || settings.username.is_some() != settings.password.is_some()
            || settings
                .username
                .as_ref()
                .is_some_and(|username| username.is_empty())
            || settings
                .password
                .as_ref()
                .is_some_and(|password| password.is_empty())
        {
            return Err(ForgeError::BadRequest(
                "SMTP requires a host, port, TLS mode, and paired authentication credentials"
                    .to_owned(),
            ));
        }
        Ok(settings)
    }
}

pub(crate) struct SmtpMailTransport {
    transport: AsyncSmtpTransport<Tokio1Executor>,
}

impl SmtpMailTransport {
    pub(crate) fn new(settings: SmtpSettings) -> Result<Self> {
        let tls = match settings.tls.as_str() {
            "none" => Tls::None,
            "starttls" => Tls::Required(
                TlsParameters::new(settings.host.clone())
                    .map_err(|_| ForgeError::BadRequest("invalid SMTP TLS host".to_owned()))?,
            ),
            "tls" => Tls::Wrapper(
                TlsParameters::new(settings.host.clone())
                    .map_err(|_| ForgeError::BadRequest("invalid SMTP TLS host".to_owned()))?,
            ),
            _ => {
                return Err(ForgeError::BadRequest(
                    "SMTP TLS mode must be starttls, tls, or none".to_owned(),
                ));
            }
        };
        let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(settings.host)
            .port(settings.port)
            .tls(tls);
        if let (Some(username), Some(password)) = (settings.username, settings.password) {
            builder = builder.credentials(Credentials::new(username, password));
        }
        Ok(Self {
            transport: builder.build(),
        })
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl MailTransport for SmtpMailTransport {
    async fn send(&self, email: OutboundEmail) -> Result<SendReceipt> {
        let from = email
            .envelope_from
            .parse::<Address>()
            .map_err(|_| ForgeError::BadRequest("invalid SMTP envelope sender".to_owned()))?;
        let recipients = email
            .envelope_to
            .iter()
            .map(|recipient| {
                recipient
                    .parse::<Address>()
                    .map_err(|_| ForgeError::BadRequest("invalid SMTP recipient".to_owned()))
            })
            .collect::<Result<Vec<_>>>()?;
        let envelope = Envelope::new(Some(from), recipients)
            .map_err(|_| ForgeError::BadRequest("invalid SMTP envelope".to_owned()))?;
        self.transport
            .send_raw(&envelope, &email.raw_mime)
            .await
            .map_err(|_| ForgeError::Internal("SMTP delivery failed".to_owned()))?;
        Ok(SendReceipt {
            provider_message_id: email.message_id,
        })
    }
}

/// Binds the optional native listener and serves SMTP sessions until the process exits.
pub async fn listen(state: Arc<AppState>, address: &str) -> io::Result<()> {
    let listener = TcpListener::bind(address).await?;
    loop {
        let (stream, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        drop(tokio::spawn(async move {
            let _ = handle_client(state, stream).await;
        }));
    }
}

/// Handles one minimal EHLO/MAIL/RCPT/DATA/QUIT SMTP session.
pub async fn handle_client(state: Arc<AppState>, stream: TcpStream) -> io::Result<()> {
    handle_stream(state, stream).await
}

async fn handle_stream<S>(state: Arc<AppState>, stream: S) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    write_reply(&mut writer, "220 wasi-mailer ESMTP ready\r\n").await?;
    let mut greeted = false;
    let mut envelope_from: Option<String> = None;
    let mut recipients = Vec::new();
    loop {
        let Some(line) = read_line(&mut reader).await? else {
            return Ok(());
        };
        let command_line = String::from_utf8_lossy(&line);
        let command_line = command_line.trim();
        let (command, argument) = command_line
            .split_once(char::is_whitespace)
            .unwrap_or((command_line, ""));
        match command.to_ascii_uppercase().as_str() {
            "EHLO" | "HELO" => {
                greeted = true;
                envelope_from = None;
                recipients.clear();
                writer
                    .write_all(b"250-wasi-mailer\r\n250 SIZE 26214400\r\n")
                    .await?;
            }
            "NOOP" => write_reply(&mut writer, "250 OK\r\n").await?,
            "RSET" => {
                envelope_from = None;
                recipients.clear();
                write_reply(&mut writer, "250 reset\r\n").await?;
            }
            "MAIL" if greeted => {
                let Some(sender) = parse_path(argument, "FROM:") else {
                    write_reply(&mut writer, "501 invalid sender\r\n").await?;
                    continue;
                };
                if !sender.is_empty() && !wasi_forge::validation::is_valid_email(&sender) {
                    write_reply(&mut writer, "501 invalid sender\r\n").await?;
                    continue;
                }
                envelope_from = Some(sender);
                recipients.clear();
                write_reply(&mut writer, "250 sender accepted\r\n").await?;
            }
            "RCPT" if greeted && envelope_from.is_some() => {
                let Some(recipient) = parse_path(argument, "TO:") else {
                    write_reply(&mut writer, "501 invalid recipient\r\n").await?;
                    continue;
                };
                if !wasi_forge::validation::is_valid_email(&recipient) {
                    write_reply(&mut writer, "501 invalid recipient\r\n").await?;
                    continue;
                }
                match crate::routing::evaluate(
                    state.db.as_ref(),
                    envelope_from.as_deref().unwrap_or_default(),
                    &recipient,
                )
                .await
                {
                    Ok(decision) if matches!(decision.decision.as_str(), "deliver" | "forward") => {
                        recipients.push(recipient);
                        write_reply(&mut writer, "250 recipient accepted\r\n").await?;
                    }
                    Ok(_) => write_reply(&mut writer, "550 recipient not found\r\n").await?,
                    Err(_) => {
                        write_reply(&mut writer, "451 routing temporarily unavailable\r\n").await?
                    }
                }
            }
            "DATA" if greeted && !recipients.is_empty() => {
                write_reply(&mut writer, "354 end with <CRLF>.<CRLF>\r\n").await?;
                let (raw, oversized) = read_data(&mut reader).await?;
                if oversized {
                    write_reply(&mut writer, "552 message too large\r\n").await?;
                    envelope_from = None;
                    recipients.clear();
                    continue;
                }
                let Some(sender) = envelope_from.as_deref() else {
                    write_reply(&mut writer, "503 MAIL FROM required\r\n").await?;
                    continue;
                };
                let mut accepted = true;
                for recipient in &recipients {
                    if ingest_raw_email(
                        state.store.as_ref(),
                        state.queue.as_ref(),
                        sender,
                        recipient,
                        Bytes::copy_from_slice(&raw),
                        state.clock.now_unix(),
                    )
                    .await
                    .is_err()
                    {
                        accepted = false;
                        break;
                    }
                }
                if accepted {
                    write_reply(&mut writer, "250 message accepted\r\n").await?;
                } else {
                    write_reply(&mut writer, "451 message could not be queued\r\n").await?;
                }
                envelope_from = None;
                recipients.clear();
            }
            "QUIT" => {
                write_reply(&mut writer, "221 bye\r\n").await?;
                return Ok(());
            }
            "MAIL" | "RCPT" | "DATA" => {
                write_reply(&mut writer, "503 bad command sequence\r\n").await?;
            }
            _ => write_reply(&mut writer, "502 command not implemented\r\n").await?,
        }
    }
}

fn parse_path(argument: &str, expected_prefix: &str) -> Option<String> {
    let argument = argument.trim();
    argument
        .get(..expected_prefix.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(expected_prefix))?;
    let value = argument.get(expected_prefix.len()..)?.trim();
    let path = value.strip_prefix('<')?.split_once('>')?.0;
    Some(path.to_owned())
}

async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    if reader.read_until(b'\n', &mut line).await? == 0 {
        Ok(None)
    } else {
        Ok(Some(line))
    }
}

async fn read_data<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> io::Result<(Vec<u8>, bool)> {
    let mut raw = Vec::new();
    let mut oversized = false;
    while let Some(mut line) = read_line(reader).await? {
        if line == b".\r\n" || line == b".\n" {
            break;
        }
        if line.starts_with(b"..") {
            line.remove(0);
        }
        if raw.len().saturating_add(line.len()) > MAX_INBOUND_EMAIL_BYTES {
            oversized = true;
        } else if !oversized {
            raw.extend_from_slice(&line);
        }
    }
    Ok((raw, oversized))
}

async fn write_reply<W: AsyncWrite + Unpin>(writer: &mut W, reply: &str) -> io::Result<()> {
    writer.write_all(reply.as_bytes()).await
}
