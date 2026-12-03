//! Configurable spam analysis and feedback training.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};

/// Spam analyzer configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpamSettings {
    /// Score at which a message is filed into Spam.
    pub threshold: f64,
    /// Optional score at which inbound delivery is rejected.
    pub reject_threshold: Option<f64>,
    /// Per-analyzer enablement.
    pub analyzers: BTreeMap<String, bool>,
}

impl Default for SpamSettings {
    fn default() -> Self {
        let analyzers = [
            "auth_results",
            "headers",
            "content",
            "sender_reputation",
            "bayesian",
        ]
        .into_iter()
        .map(|name| (name.to_owned(), true))
        .collect();
        Self {
            threshold: 5.0,
            reject_threshold: None,
            analyzers,
        }
    }
}

/// Inputs used by the deterministic spam analyzers.
#[derive(Debug)]
pub struct SpamInput<'a> {
    /// Sender address.
    pub sender: &'a str,
    /// Reply-To address, if present.
    pub reply_to: Option<&'a str>,
    /// Subject.
    pub subject: &'a str,
    /// Plain text body.
    pub body: &'a str,
    /// Whether the message has an HTML body without a text body.
    pub html_only: bool,
    /// Presence of the Date header.
    pub has_date: bool,
    /// Presence of the Message-ID header.
    pub has_message_id: bool,
    /// Authentication results with protocol names mapped to pass/fail/none.
    pub auth_results: &'a serde_json::Value,
    /// Whether a sender allow-list rule matched.
    pub allowlisted: bool,
    /// Whether a sender block-list rule matched.
    pub blocklisted: bool,
    /// Prior spam reports for the sender address.
    pub sender_spam_count: u64,
    /// Prior legitimate-message reports for the sender address.
    pub sender_ham_count: u64,
}

static EMPTY_AUTH_RESULTS: serde_json::Value = serde_json::Value::Null;

impl Default for SpamInput<'_> {
    fn default() -> Self {
        Self {
            sender: "",
            reply_to: None,
            subject: "",
            body: "",
            html_only: false,
            has_date: false,
            has_message_id: false,
            auth_results: &EMPTY_AUTH_RESULTS,
            allowlisted: false,
            blocklisted: false,
            sender_spam_count: 0,
            sender_ham_count: 0,
        }
    }
}

/// One explainable spam signal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpamSignal {
    /// Stable signal identifier.
    pub code: String,
    /// Human-readable explanation.
    pub explanation: String,
    /// Added or subtracted score.
    pub weight: f64,
}

/// Classification result with an explanation for the reader.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpamResult {
    /// Combined numeric score.
    pub score: f64,
    /// Whether the configured threshold is reached.
    pub is_spam: bool,
    /// Individual analyzer findings.
    pub signals: Vec<SpamSignal>,
}

/// Loads spam policy from application settings, falling back to safe defaults.
pub async fn load_settings(db: &dyn Database) -> Result<SpamSettings> {
    let sql = match db.dialect() {
        wasi_forge::db::SqlDialect::Mysql => "SELECT value FROM app_settings WHERE `key` = ?",
        wasi_forge::db::SqlDialect::Sqlite | wasi_forge::db::SqlDialect::Postgres => {
            "SELECT value FROM app_settings WHERE key = ?"
        }
    };
    let Some(row) = db
        .query_one(sql, &[SqlValue::from("spam_settings")])
        .await?
    else {
        return Ok(SpamSettings::default());
    };
    serde_json::from_str(&row.text("value")?)
        .map_err(|error| ForgeError::Internal(format!("invalid spam settings: {error}")))
}

/// Persists spam policy.
pub async fn save_settings(db: &dyn Database, settings: &SpamSettings, now: i64) -> Result<()> {
    let value = serde_json::to_string(settings)
        .map_err(|error| ForgeError::Internal(format!("serialize spam settings: {error}")))?;
    let sql = match db.dialect() {
        wasi_forge::db::SqlDialect::Mysql => {
            "INSERT INTO app_settings (`key`, value, updated_at) VALUES (?, ?, ?) ON DUPLICATE KEY UPDATE value = VALUES(value), updated_at = VALUES(updated_at)"
        }
        wasi_forge::db::SqlDialect::Sqlite | wasi_forge::db::SqlDialect::Postgres => {
            "INSERT INTO app_settings (key, value, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at"
        }
    };
    db.execute(
        sql,
        &[
            SqlValue::from("spam_settings"),
            SqlValue::from(value.as_str()),
            SqlValue::from(now),
        ],
    )
    .await?;
    Ok(())
}

/// Returns the currently configured sender allow/block lists.
pub async fn sender_lists(db: &dyn Database) -> Result<(Vec<String>, Vec<String>)> {
    let rows = db
        .query(
            "SELECT field, pattern FROM spam_rules WHERE enabled = TRUE AND field IN ('allow_sender', 'block_sender') ORDER BY priority DESC, created_at ASC",
            &[],
        )
        .await?;
    let mut allow = Vec::new();
    let mut block = Vec::new();
    for row in rows {
        let field = row.text("field")?;
        let pattern = row.text("pattern")?;
        if field == "allow_sender" {
            allow.push(pattern);
        } else if field == "block_sender" {
            block.push(pattern);
        }
    }
    Ok((allow, block))
}

/// Builds corpus token counts from user feedback.
pub async fn training_counts(db: &dyn Database) -> Result<HashMap<String, (u64, u64)>> {
    let rows = db
        .query(
            "SELECT m.subject, m.body_text, t.label FROM spam_training t JOIN messages m ON m.id = t.message_id",
            &[],
        )
        .await?;
    let mut counts = HashMap::new();
    for row in rows {
        let is_spam = row.text("label")? == "spam";
        let mut unique = HashSet::new();
        unique.extend(tokens(&row.text("subject")?));
        unique.extend(tokens(&row.text("body_text")?));
        for token in unique {
            let count = counts.entry(token).or_insert((0_u64, 0_u64));
            if is_spam {
                count.0 += 1;
            } else {
                count.1 += 1;
            }
        }
    }
    Ok(counts)
}

/// Returns feedback counts for one sender address.
pub async fn sender_reputation(db: &dyn Database, sender: &str) -> Result<(u64, u64)> {
    let row = db
        .query_one(
            "SELECT SUM(CASE WHEN t.label = 'spam' THEN 1 ELSE 0 END) AS spam_count,
                    SUM(CASE WHEN t.label = 'ham' THEN 1 ELSE 0 END) AS ham_count
             FROM spam_training t JOIN messages m ON m.id = t.message_id
             WHERE lower(m.sender_address) = ?",
            &[SqlValue::from(sender.to_ascii_lowercase().as_str())],
        )
        .await?;
    let Some(row) = row else {
        return Ok((0, 0));
    };
    Ok((
        u64::try_from(row.i64("spam_count").unwrap_or(0)).unwrap_or(0),
        u64::try_from(row.i64("ham_count").unwrap_or(0)).unwrap_or(0),
    ))
}

/// Records or updates feedback for a message.
pub async fn train_message(
    db: &dyn Database,
    message_id: &str,
    mailbox_id: &str,
    label: &str,
    now: i64,
) -> Result<()> {
    if !matches!(label, "spam" | "ham") {
        return Err(ForgeError::BadRequest(
            "invalid spam training label".to_owned(),
        ));
    }
    let Some(message) = db
        .query_one(
            "SELECT id FROM messages WHERE id = ? AND mailbox_id = ?",
            &[SqlValue::from(message_id), SqlValue::from(mailbox_id)],
        )
        .await?
    else {
        return Err(ForgeError::NotFound("message not found".to_owned()));
    };
    let id = message.text("id")?;
    db.execute(
        "DELETE FROM spam_training WHERE message_id = ?",
        &[SqlValue::from(id.as_str())],
    )
    .await?;
    let training_id = format!("train_{message_id}");
    db.execute(
        "INSERT INTO spam_training (id, message_id, mailbox_id, label, trained_by, created_at) VALUES (?, ?, ?, ?, NULL, ?)",
        &[
            SqlValue::from(training_id.as_str()),
            SqlValue::from(message_id),
            SqlValue::from(mailbox_id),
            SqlValue::from(label),
            SqlValue::from(now),
        ],
    )
    .await?;
    Ok(())
}

/// Scores a message and retains a compact, human-readable reason list.
pub fn score_message(
    input: &SpamInput<'_>,
    settings: &SpamSettings,
    training: &HashMap<String, (u64, u64)>,
) -> SpamResult {
    let mut signals = Vec::new();
    if input.allowlisted {
        signals.push(signal("allowlist", "Sender is on the allow list.", -100.0));
        return SpamResult {
            score: -100.0,
            is_spam: false,
            signals,
        };
    }
    if input.blocklisted {
        signals.push(signal("blocklist", "Sender is on the block list.", 100.0));
        return SpamResult {
            score: 100.0,
            is_spam: true,
            signals,
        };
    }

    if enabled(settings, "auth_results") {
        for method in ["spf", "dkim", "dmarc"] {
            if input.auth_results[method] == "fail" {
                signals.push(signal(
                    &format!("{method}_fail"),
                    &format!("{} authentication failed.", method.to_uppercase()),
                    3.0,
                ));
            }
        }
    }
    if enabled(settings, "headers") {
        if !input.has_date {
            signals.push(signal("missing_date", "Message has no Date header.", 1.0));
        }
        if !input.has_message_id {
            signals.push(signal(
                "missing_message_id",
                "Message has no Message-ID header.",
                1.0,
            ));
        }
        if input
            .reply_to
            .is_some_and(|reply| !reply.eq_ignore_ascii_case(input.sender))
        {
            signals.push(signal(
                "from_reply_to_mismatch",
                "From and Reply-To addresses differ.",
                2.0,
            ));
        }
        let letters = input.subject.chars().filter(|c| c.is_alphabetic()).count();
        let uppercase = input
            .subject
            .chars()
            .filter(|c| c.is_alphabetic() && c.is_uppercase())
            .count();
        if letters >= 8 && uppercase * 5 >= letters * 4 {
            signals.push(signal(
                "all_caps_subject",
                "Subject is mostly uppercase.",
                1.0,
            ));
        }
        if input.subject.matches('!').count() >= 3 {
            signals.push(signal(
                "excessive_exclamation",
                "Subject contains repeated exclamation marks.",
                1.0,
            ));
        }
    }
    if enabled(settings, "content") {
        let lower = input.body.to_ascii_lowercase();
        for phrase in [
            "act now",
            "risk free",
            "guaranteed winner",
            "claim your prize",
        ] {
            if lower.contains(phrase) {
                signals.push(signal(
                    &format!("phrase_{}", phrase.replace(' ', "_")),
                    &format!("Contains a common spam phrase: {phrase}."),
                    2.0,
                ));
            }
        }
        let urls: Vec<_> = lower
            .split_whitespace()
            .filter(|word| word.contains("://"))
            .collect();
        if urls.len() >= 5 {
            signals.push(signal("many_urls", "Contains five or more URLs.", 1.0));
        }
        if urls.iter().any(|url| {
            ["bit.ly/", "tinyurl.com/", "t.co/", "is.gd/"]
                .iter()
                .any(|shortener| url.contains(shortener))
        }) {
            signals.push(signal("url_shortener", "Contains a shortened URL.", 2.0));
        }
        if urls.iter().any(|url| {
            url.split("://")
                .nth(1)
                .and_then(|host| host.split('/').next())
                .is_some_and(|host| host.chars().all(|c| c.is_ascii_digit() || c == '.'))
        }) {
            signals.push(signal("ip_literal_url", "Contains an IP-literal URL.", 3.0));
        }
        if input.html_only {
            signals.push(signal(
                "html_only",
                "Message contains HTML without plain text.",
                1.0,
            ));
        }
    }
    if enabled(settings, "bayesian") {
        let unique: HashSet<_> = tokens(&format!("{} {}", input.subject, input.body))
            .into_iter()
            .collect();
        let probabilities: Vec<_> = unique
            .iter()
            .filter_map(|token| {
                let (spam, ham) = training.get(token)?;
                if spam + ham < 2 {
                    return None;
                }
                Some((f64::from(*spam as u32) + 1.0) / (f64::from((spam + ham) as u32) + 2.0))
            })
            .collect();
        if probabilities.len() >= 2 {
            let spam_fisher = fisher_probability(&probabilities);
            let ham_fisher =
                fisher_probability(&probabilities.iter().map(|p| 1.0 - p).collect::<Vec<_>>());
            let bayes = ((1.0 + spam_fisher - ham_fisher) / 2.0).clamp(0.0, 1.0);
            if bayes >= 0.9 {
                signals.push(signal(
                    "bayesian_spam",
                    "Bayesian model strongly matches spam.",
                    3.0,
                ));
            } else if bayes <= 0.1 {
                signals.push(signal(
                    "bayesian_ham",
                    "Bayesian model strongly matches legitimate mail.",
                    -2.0,
                ));
            }
        }
    }
    if enabled(settings, "sender_reputation") {
        if input.sender_spam_count >= 2 && input.sender_spam_count > input.sender_ham_count {
            signals.push(signal(
                "sender_reputation",
                "Sender has multiple prior spam reports.",
                2.0,
            ));
        } else if input.sender_ham_count >= 3 && input.sender_ham_count > input.sender_spam_count {
            signals.push(signal(
                "trusted_sender",
                "Sender has a history of legitimate messages.",
                -1.0,
            ));
        }
    }
    let score: f64 = signals.iter().map(|entry| entry.weight).sum();
    SpamResult {
        score,
        is_spam: score >= settings.threshold,
        signals,
    }
}

fn enabled(settings: &SpamSettings, name: &str) -> bool {
    settings.analyzers.get(name).copied().unwrap_or(true)
}

fn signal(code: &str, explanation: &str, weight: f64) -> SpamSignal {
    SpamSignal {
        code: code.to_owned(),
        explanation: explanation.to_owned(),
        weight,
    }
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|token| token.len() >= 3)
        .map(str::to_ascii_lowercase)
        .collect()
}

fn fisher_probability(probabilities: &[f64]) -> f64 {
    if probabilities.is_empty() {
        return 0.5;
    }
    let x = -2.0
        * probabilities
            .iter()
            .map(|probability| probability.clamp(1e-9, 1.0).ln())
            .sum::<f64>();
    let terms = probabilities.len();
    let mut sum = 1.0;
    let mut term = 1.0;
    for index in 1..terms {
        term *= x / (2.0 * index as f64);
        sum += term;
    }
    (sum * (-x / 2.0).exp()).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::{SpamInput, SpamSettings, score_message};

    #[test]
    fn spam_analyzers_explain_findings_and_honor_thresholds() {
        let settings = SpamSettings {
            threshold: 4.0,
            ..SpamSettings::default()
        };
        let auth = serde_json::json!({"spf":"fail","dmarc":"fail"});
        let result = score_message(
            &SpamInput {
                sender: "sender@example.test",
                reply_to: Some("other@example.test"),
                subject: "CLAIM YOUR PRIZE!!!",
                body: "act now",
                has_date: false,
                has_message_id: false,
                auth_results: &auth,
                ..SpamInput::default()
            },
            &settings,
            &Default::default(),
        );
        assert!(result.is_spam);
        assert!(
            result
                .signals
                .iter()
                .any(|entry| entry.code == "dmarc_fail")
        );
        assert!(
            result
                .signals
                .iter()
                .any(|entry| entry.code == "from_reply_to_mismatch")
        );
    }

    #[test]
    fn allow_and_block_lists_override_score() {
        let settings = SpamSettings::default();
        let auth = serde_json::Value::Null;
        let allowed = score_message(
            &SpamInput {
                allowlisted: true,
                blocklisted: true,
                auth_results: &auth,
                ..SpamInput::default()
            },
            &settings,
            &Default::default(),
        );
        let blocked = score_message(
            &SpamInput {
                blocklisted: true,
                auth_results: &auth,
                ..SpamInput::default()
            },
            &settings,
            &Default::default(),
        );
        assert!(!allowed.is_spam);
        assert!(blocked.is_spam);
    }

    #[test]
    fn bayesian_classifier_uses_feedback_token_counts() {
        let settings = SpamSettings {
            threshold: 2.0,
            ..SpamSettings::default()
        };
        let training = [("prize", (20, 0)), ("winner", (20, 0)), ("claim", (20, 0))]
            .into_iter()
            .map(|(token, counts)| (token.to_owned(), counts))
            .collect();
        let result = score_message(
            &SpamInput {
                subject: "prize winner",
                body: "claim",
                ..SpamInput::default()
            },
            &settings,
            &training,
        );
        assert!(result.is_spam);
        assert!(
            result
                .signals
                .iter()
                .any(|entry| entry.code == "bayesian_spam")
        );
    }
}
