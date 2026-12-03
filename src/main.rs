//! Native local development server for WASI Mailer.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::db::{Database, drop_all_tables, migration_status, run_migrations};
use wasi_forge::error::Result as ForgeResult;
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::queue::{MemoryQueue, QueueConsumer, QueueMessage, QueueOutcome, QueueProducer};
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::{EventPublisher, MemoryEventBus};
use wasi_forge::storage::ObjectStore;
use wasi_forge::storage::fs::FsObjectStore;
use wasi_mailer::routes::{AppState, Clock, SystemClock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSWORD, DemoSeeder};

const USAGE: &str = "\
Usage:
  wasi-mailer-server [serve]
  wasi-mailer-server migrate
  wasi-mailer-server migrate:status
  wasi-mailer-server migrate:fresh --force [--seed] [--demo]
  wasi-mailer-server db:seed [--demo]
  wasi-mailer-server help";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Serve,
    Migrate,
    MigrationStatus,
    MigrateFresh { force: bool, seed: bool, demo: bool },
    Seed { demo: bool },
    Help,
}

fn parse_command(args: &[String]) -> std::result::Result<Command, String> {
    let Some(command) = args.first().map(String::as_str) else {
        return Ok(Command::Serve);
    };
    match command {
        "serve" if args.len() == 1 => Ok(Command::Serve),
        "help" | "--help" if args.len() == 1 => Ok(Command::Help),
        "migrate" if args.len() == 1 => Ok(Command::Migrate),
        "migrate:status" if args.len() == 1 => Ok(Command::MigrationStatus),
        "migrate:fresh" => {
            let mut force = false;
            let mut seed = false;
            let mut demo = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--force" => force = true,
                    "--seed" => seed = true,
                    "--demo" => demo = true,
                    _ => return Err(format!("unknown migrate:fresh option `{arg}`")),
                }
            }
            Ok(Command::MigrateFresh { force, seed, demo })
        }
        "db:seed" => {
            let mut demo = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--demo" => demo = true,
                    _ => return Err(format!("unknown db:seed option `{arg}`")),
                }
            }
            Ok(Command::Seed { demo })
        }
        "serve" | "help" | "--help" | "migrate" | "migrate:status" => {
            Err(format!("unexpected arguments for `{command}`"))
        }
        _ => Err(format!("unknown command `{command}`")),
    }
}

struct NativeResources {
    db: Arc<SqliteDatabase>,
    store: Arc<dyn ObjectStore>,
    provider_http: Arc<dyn wasi_forge::http_client::HttpClient>,
}

fn open_native_resources() -> std::result::Result<NativeResources, Box<dyn std::error::Error>> {
    let data_dir = std::env::var("WASI_MAILER_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(".wasi-mailer-data"));
    std::fs::create_dir_all(&data_dir)?;
    let db = Arc::new(SqliteDatabase::open(data_dir.join("wasi-mailer.db"))?);
    let provider_http = wasi_mailer::webhooks::runtime_http_client()?;
    let store: Arc<dyn ObjectStore> =
        if let Some(config) = wasi_mailer::storage_s3::S3Config::from_env()? {
            Arc::new(wasi_mailer::storage_s3::S3Store::new(
                Arc::clone(&provider_http),
                config,
            ))
        } else {
            Arc::new(FsObjectStore::new(data_dir.join("objects"))?)
        };
    Ok(NativeResources {
        db,
        store,
        provider_http,
    })
}

async fn run_cli(command: Command) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let resources = open_native_resources()?;
    match command {
        Command::Migrate => {
            print_migration_result(run_migrations(resources.db.as_ref(), MIGRATIONS).await?);
        }
        Command::MigrationStatus => {
            print_migration_status(&migration_status(resources.db.as_ref(), MIGRATIONS).await?);
        }
        Command::MigrateFresh {
            force: true,
            seed,
            demo,
        } => {
            let dropped = drop_all_tables(resources.db.as_ref()).await?;
            println!("Dropped {dropped} database object(s).");
            print_migration_result(run_migrations(resources.db.as_ref(), MIGRATIONS).await?);
            if seed {
                print_seeders_result(
                    wasi_forge::seed::run_seeders(
                        resources.db.as_ref(),
                        resources.store.as_ref(),
                        &[],
                    )
                    .await?,
                );
            }
            if demo {
                run_demo_seeder(resources.db.as_ref(), resources.store.as_ref()).await?;
                print_demo_seed_info();
            }
            println!("Object storage was not changed.");
        }
        Command::Seed { demo } => {
            if demo {
                run_demo_seeder(resources.db.as_ref(), resources.store.as_ref()).await?;
                print_demo_seed_info();
            } else {
                print_seeders_result(
                    wasi_forge::seed::run_seeders(
                        resources.db.as_ref(),
                        resources.store.as_ref(),
                        &[],
                    )
                    .await?,
                );
            }
        }
        Command::Serve | Command::Help | Command::MigrateFresh { force: false, .. } => {}
    }
    Ok(())
}

fn print_migration_result(applied: usize) {
    if applied == 0 {
        println!("Nothing to migrate");
    } else {
        println!("Applied {applied} migration(s)");
    }
}

fn print_migration_status(statuses: &[wasi_forge::db::MigrationStatus]) {
    let version_width = statuses
        .iter()
        .map(|status| status.version.len())
        .max()
        .unwrap_or(7)
        .max(7);
    let name_width = statuses
        .iter()
        .map(|status| status.name.len())
        .max()
        .unwrap_or(4)
        .max(4);
    println!(
        "{:<version_width$}  {:<name_width$}  Status",
        "Version", "Name"
    );
    for status in statuses {
        let state = status
            .applied_at
            .map_or_else(|| "pending".to_owned(), format_applied_at);
        println!(
            "{:<version_width$}  {:<name_width$}  {state}",
            status.version, status.name
        );
    }
}

fn format_applied_at(timestamp: i64) -> String {
    DateTime::<Utc>::from_timestamp(timestamp, 0).map_or_else(
        || "applied (invalid timestamp)".to_owned(),
        |date| format!("applied {}", date.format("%Y-%m-%d %H:%M:%S UTC")),
    )
}

fn print_seeders_result(names: Vec<&'static str>) {
    if names.is_empty() {
        println!("No default seeders registered");
    } else {
        println!("Ran seeders: {}", names.join(", "));
    }
}

async fn run_demo_seeder(
    db: &dyn Database,
    store: &dyn ObjectStore,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let seeder = DemoSeeder;
    wasi_forge::seed::run_seeders(db, store, &[&seeder]).await?;
    Ok(())
}

fn print_demo_seed_info() {
    println!(
        "Demo logins: {DEMO_ALICE_EMAIL} / {DEMO_PASSWORD}, {DEMO_BOB_EMAIL} / {DEMO_PASSWORD}"
    );
    eprintln!(
        "Warning: demo credentials are for local testing only; never use them on a public server."
    );
}

fn demo_seed_enabled() -> bool {
    std::env::var("WASI_MAILER_DEMO_SEED")
        .is_ok_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true"))
}

struct NativeInboundQueueRouter {
    inbound: Arc<MemoryQueue>,
    agent: Arc<MemoryQueue>,
    other: Arc<MemoryQueue>,
}

#[async_trait::async_trait]
impl QueueProducer for NativeInboundQueueRouter {
    async fn enqueue(
        &self,
        queue_name: &str,
        payload: Bytes,
        idempotency_key: Option<&str>,
    ) -> ForgeResult<String> {
        let queue = match queue_name {
            wasi_mailer::inbound::INBOUND_QUEUE_NAME => &self.inbound,
            "agent" => &self.agent,
            _ => &self.other,
        };
        queue.enqueue(queue_name, payload, idempotency_key).await
    }
}

struct NativeAgentQueueConsumer {
    db: Arc<dyn wasi_forge::db::Database>,
    events: Arc<dyn EventPublisher>,
    provider_http: Arc<dyn wasi_forge::http_client::HttpClient>,
    secret_key: [u8; 32],
}

#[async_trait::async_trait]
impl QueueConsumer for NativeAgentQueueConsumer {
    async fn process(&self, message: &QueueMessage) -> ForgeResult<QueueOutcome> {
        let payload: serde_json::Value = serde_json::from_slice(&message.payload)
            .map_err(|error| wasi_forge::error::ForgeError::BadRequest(error.to_string()))?;
        let Some(job_id) = payload["job_id"].as_str() else {
            return Ok(QueueOutcome::DeadLetter {
                reason: "agent job payload omitted job_id".to_owned(),
            });
        };
        wasi_mailer::agent::process_queued_job(
            self.db.as_ref(),
            job_id,
            wasi_mailer::routes::SystemClock.now_unix(),
            Some(self.events.as_ref()),
            self.provider_http.as_ref(),
            &self.secret_key,
        )
        .await?;
        Ok(QueueOutcome::Ack)
    }
}

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let command = match parse_command(&args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    match command {
        Command::Help => {
            println!("{USAGE}");
            return Ok(());
        }
        Command::Serve => {}
        Command::MigrateFresh { force: false, .. } => {
            eprintln!(
                "Refusing to run migrate:fresh without --force: this command deletes all database data."
            );
            eprintln!("Pass --force to confirm.");
            std::process::exit(1);
        }
        command => {
            run_cli(command).await?;
            return Ok(());
        }
    }

    let NativeResources {
        db,
        store,
        provider_http,
    } = open_native_resources()?;
    run_migrations(db.as_ref(), MIGRATIONS).await?;
    if demo_seed_enabled() {
        run_demo_seeder(db.as_ref(), store.as_ref()).await?;
        eprintln!("WASI_MAILER_DEMO_SEED is enabled; demo data was loaded.");
        eprintln!(
            "Warning: demo credentials are for local testing only; never use them on a public server."
        );
    }

    let addr: SocketAddr = std::env::var("WASI_MAILER_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_owned())
        .parse()?;

    let app_secret = std::env::var("WASI_MAILER_APP_SECRET").ok();
    let secret_is_default = app_secret
        .as_deref()
        .is_none_or(|secret| secret.trim().is_empty());
    let secret_key = wasi_mailer::secret_box::key_from_secret(app_secret.as_deref());
    let relay_secret = std::env::var("WASI_MAILER_RELAY_SECRET")
        .ok()
        .map(String::into_bytes);
    let transport_resolver = Arc::new(
        wasi_mailer::providers::DomainTransportResolver::with_runtime(
            Arc::clone(&db) as Arc<dyn wasi_forge::db::Database>,
            Arc::new(MemoryMailTransport::new()),
            Arc::clone(&provider_http),
            secret_key,
        ),
    );
    let inbound_queue = Arc::new(MemoryQueue::new());
    let agent_queue = Arc::new(MemoryQueue::new());
    let other_queue = Arc::new(MemoryQueue::new());
    let vapid_subject = std::env::var("WASI_MAILER_VAPID_SUBJECT").ok();
    let inbound_consumer = Arc::new(wasi_mailer::inbound::InboundConsumer::with_push(
        Arc::clone(&db) as Arc<dyn wasi_forge::db::Database>,
        Arc::clone(&store),
        Arc::clone(&transport_resolver) as Arc<dyn wasi_mailer::providers::MailTransportResolver>,
        Arc::clone(&provider_http),
        secret_key,
        vapid_subject.clone(),
    ));
    let queue_drain = Arc::clone(&inbound_queue);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_millis(250));
        loop {
            timer.tick().await;
            if let Err(error) = queue_drain.drain_with(inbound_consumer.as_ref(), 3).await {
                eprintln!("native inbound queue processing failed: {error}");
            }
        }
    });
    let events = Arc::new(MemoryEventBus::default());
    let agent_consumer = NativeAgentQueueConsumer {
        db: Arc::clone(&db) as Arc<dyn wasi_forge::db::Database>,
        events: Arc::clone(&events) as Arc<dyn EventPublisher>,
        provider_http: Arc::clone(&provider_http),
        secret_key,
    };
    let agent_queue_drain = Arc::clone(&agent_queue);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_millis(250));
        loop {
            timer.tick().await;
            if let Err(error) = agent_queue_drain.drain_with(&agent_consumer, 3).await {
                eprintln!("native agent queue processing failed: {error}");
            }
        }
    });

    let state = Arc::new(AppState {
        db: Arc::clone(&db) as Arc<dyn wasi_forge::db::Database>,
        store,
        queue: Arc::new(NativeInboundQueueRouter {
            inbound: inbound_queue,
            agent: agent_queue,
            other: other_queue,
        }),
        transport_resolver,
        provider_http,
        vapid_subject,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events,
        clock: Arc::new(SystemClock),
        secure_cookies: false,
        secret_key,
        secret_is_default,
        relay_secret,
        allowed_origins: allowed_origins(&addr.to_string()),
    });
    let scheduled_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            timer.tick().await;
            let now = scheduled_state.clock.now_unix();
            if now.div_euclid(60).rem_euclid(5) == 0
                && let Err(error) =
                    wasi_mailer::scheduler::run_scheduled(&scheduled_state, now, "*/5 * * * *")
                        .await
            {
                eprintln!("five-minute scheduled work failed: {error}");
            }
            if now.div_euclid(60).rem_euclid(1_440) == 180
                && let Err(error) =
                    wasi_mailer::scheduler::run_scheduled(&scheduled_state, now, "0 3 * * *").await
            {
                eprintln!("daily scheduled work failed: {error}");
            }
        }
    });
    if let Ok(address) = std::env::var("WASI_MAILER_SMTP_LISTEN") {
        let smtp_state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(error) = wasi_mailer::smtp::listen(smtp_state, &address).await {
                eprintln!("SMTP listener stopped: {error}");
            }
        });
    }
    let router = Arc::new(build_router(state)?);
    eprintln!(
        "WASI Mailer listening on http://{addr} (demo login: alice@example.test / demo-password-123)"
    );
    wasi_forge::runtime::serve::serve(addr, router).await?;
    Ok(())
}

/// Origins trusted for cookie-authenticated writes: the bind address (and
/// `localhost` for loopback binds, which local proxies send), `APP_URL` and
/// comma-separated `WASI_MAILER_ALLOWED_ORIGINS`.
fn allowed_origins(addr: &str) -> Vec<String> {
    let mut origins = vec![format!("http://{addr}")];
    if let Some(port) = addr.strip_prefix("127.0.0.1:") {
        origins.push(format!("http://localhost:{port}"));
    }
    let configured = std::env::var("WASI_MAILER_ALLOWED_ORIGINS").unwrap_or_default();
    let app_url = std::env::var("APP_URL").unwrap_or_default();
    for raw in configured
        .split(',')
        .chain(std::iter::once(app_url.as_str()))
    {
        let origin = raw.trim().trim_end_matches('/');
        if !origin.is_empty() && !origins.iter().any(|o| o == origin) {
            origins.push(origin.to_owned());
        }
    }
    origins
}

#[cfg(test)]
mod tests {
    use super::{Command, parse_command};

    fn parse(args: &[&str]) -> std::result::Result<Command, String> {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        parse_command(&args)
    }

    #[test]
    fn parses_server_and_migration_commands() {
        assert_eq!(parse(&[]), Ok(Command::Serve));
        assert_eq!(parse(&["serve"]), Ok(Command::Serve));
        assert_eq!(parse(&["migrate"]), Ok(Command::Migrate));
        assert_eq!(parse(&["migrate:status"]), Ok(Command::MigrationStatus));
    }

    #[test]
    fn parses_fresh_and_seed_flags() {
        assert_eq!(
            parse(&["migrate:fresh", "--force", "--seed", "--demo"]),
            Ok(Command::MigrateFresh {
                force: true,
                seed: true,
                demo: true,
            })
        );
        assert_eq!(
            parse(&["migrate:fresh"]),
            Ok(Command::MigrateFresh {
                force: false,
                seed: false,
                demo: false,
            })
        );
        assert_eq!(
            parse(&["db:seed", "--demo"]),
            Ok(Command::Seed { demo: true })
        );
        assert_eq!(parse(&["db:seed"]), Ok(Command::Seed { demo: false }));
    }

    #[test]
    fn help_and_unknown_commands_are_distinguished() {
        assert_eq!(parse(&["help"]), Ok(Command::Help));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert!(parse(&["unknown"]).is_err());
        assert!(parse(&["serve", "--demo"]).is_err());
        assert!(parse(&["db:seed", "--force"]).is_err());
    }
}
