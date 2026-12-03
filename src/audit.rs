//! Best-effort audit event recording for security-relevant actions.

use serde_json::Value;
use wasi_forge::auth::password::generate_opaque_token;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::Result;

/// Records an audit event without allowing storage failures to fail the request.
pub async fn record(
    db: &dyn Database,
    actor: Option<&str>,
    action: &str,
    target: Option<(&str, &str)>,
    meta: Value,
    ip: Option<&str>,
    now: i64,
) -> Result<()> {
    let id = match generate_opaque_token("aud") {
        Ok(id) => id,
        Err(error) => {
            tracing::warn!(%error, action, "could not generate audit event id");
            return Ok(());
        }
    };
    let meta_json = match serde_json::to_string(&meta) {
        Ok(meta) => meta,
        Err(error) => {
            tracing::warn!(%error, action, "could not serialize audit event metadata");
            return Ok(());
        }
    };
    let result = db
        .execute(
            "INSERT INTO audit_logs
                (id, actor_user_id, action, target_type, target_id, meta_json, ip, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(id.as_str()),
                SqlValue::from(actor),
                SqlValue::from(action),
                SqlValue::from(target.map(|(kind, _)| kind)),
                SqlValue::from(target.map(|(_, id)| id)),
                SqlValue::from(meta_json),
                SqlValue::from(ip),
                SqlValue::from(now),
            ],
        )
        .await;
    if let Err(error) = result {
        tracing::warn!(%error, action, "could not persist audit event");
    }
    Ok(())
}
