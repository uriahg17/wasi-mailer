//! Domain-scoped inbound routing with reject, exact-delivery, and fallback phases.

use serde::Serialize;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::{ForgeError, Result};

/// Result of applying the ordered domain routing phases to an envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoutingDecision {
    /// `reject`, `deliver`, `forward`, or `unmatched`.
    pub decision: String,
    /// Destination mailbox for a stored message.
    pub mailbox_id: Option<String>,
    /// Rule ID when a routing rule made the decision.
    pub matched_rule: Option<String>,
    /// Explanation such as `mailbox`, `alias`, or `catch_all`.
    pub matched_by: Option<String>,
    /// Forwarding target retained for the later delivery phase.
    pub forward_to: Option<String>,
}

struct Rule {
    id: String,
    match_field: String,
    match_value: String,
    action: String,
    action_value: Option<String>,
    mailbox_id: Option<String>,
}

/// Resolves an inbound recipient using reject rules, exact addresses, then catch-all rules.
pub async fn evaluate(db: &dyn Database, sender: &str, recipient: &str) -> Result<RoutingDecision> {
    let recipient = recipient.trim().to_ascii_lowercase();
    let Some((_, recipient_domain)) = recipient.split_once('@') else {
        return Ok(unmatched());
    };
    let domain = db
        .query_one(
            "SELECT id FROM domains WHERE lower(name) = ?",
            &[SqlValue::from(recipient_domain)],
        )
        .await?;
    let Some(domain) = domain else {
        return Ok(unmatched());
    };
    let domain_id = domain.text("id")?;

    for rule in load_rules(db, &domain_id, "reject").await? {
        if rule_matches(&rule, sender, &recipient) {
            return Ok(RoutingDecision {
                decision: "reject".to_owned(),
                mailbox_id: None,
                matched_rule: Some(rule.id),
                matched_by: Some("reject_rule".to_owned()),
                forward_to: None,
            });
        }
    }

    if let Some(mailbox) = db
        .query_one(
            "SELECT id FROM mailboxes WHERE domain_id = ? AND lower(address) = ?",
            &[
                SqlValue::from(domain_id.as_str()),
                SqlValue::from(recipient.as_str()),
            ],
        )
        .await?
    {
        return Ok(RoutingDecision {
            decision: "deliver".to_owned(),
            mailbox_id: Some(mailbox.text("id")?),
            matched_rule: None,
            matched_by: Some("mailbox".to_owned()),
            forward_to: None,
        });
    }

    if let Some(mailbox) = db
        .query_one(
            "SELECT m.id FROM mailbox_aliases a
             JOIN mailboxes m ON m.id = a.mailbox_id
             WHERE lower(a.address) = ?",
            &[SqlValue::from(recipient.as_str())],
        )
        .await?
    {
        return Ok(RoutingDecision {
            decision: "deliver".to_owned(),
            mailbox_id: Some(mailbox.text("id")?),
            matched_rule: None,
            matched_by: Some("alias".to_owned()),
            forward_to: None,
        });
    }

    for rule in load_rules(db, &domain_id, "fallback").await? {
        if !rule_matches(&rule, sender, &recipient) {
            continue;
        }
        match rule.action.as_str() {
            "forward" => {
                return Ok(RoutingDecision {
                    decision: "forward".to_owned(),
                    mailbox_id: None,
                    matched_rule: Some(rule.id),
                    matched_by: Some("fallback_rule".to_owned()),
                    forward_to: rule.action_value,
                });
            }
            "store" => {
                if let Some(mailbox_id) = rule.mailbox_id {
                    return Ok(RoutingDecision {
                        decision: "deliver".to_owned(),
                        mailbox_id: Some(mailbox_id),
                        matched_rule: Some(rule.id),
                        matched_by: Some("fallback_rule".to_owned()),
                        forward_to: None,
                    });
                }
            }
            _ => {}
        }
    }

    if let Some(mailbox) = db
        .query_one(
            "SELECT id FROM mailboxes WHERE domain_id = ? AND catch_all = TRUE
             ORDER BY created_at ASC, id ASC",
            &[SqlValue::from(domain_id.as_str())],
        )
        .await?
    {
        return Ok(RoutingDecision {
            decision: "deliver".to_owned(),
            mailbox_id: Some(mailbox.text("id")?),
            matched_rule: None,
            matched_by: Some("catch_all".to_owned()),
            forward_to: None,
        });
    }

    Ok(unmatched())
}

async fn load_rules(db: &dyn Database, domain_id: &str, phase: &str) -> Result<Vec<Rule>> {
    let rows = db
        .query(
            "SELECT id, match_field, match_value, action, action_value, mailbox_id
             FROM routing_rules
             WHERE domain_id = ? AND enabled = TRUE AND phase = ?
             ORDER BY priority DESC, created_at ASC, id ASC",
            &[SqlValue::from(domain_id), SqlValue::from(phase)],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Rule {
                id: row.text("id")?,
                match_field: row.text("match_field")?,
                match_value: row.text("match_value")?,
                action: row.text("action")?,
                action_value: row.opt_text("action_value")?,
                mailbox_id: row.opt_text("mailbox_id")?,
            })
        })
        .collect()
}

fn rule_matches(rule: &Rule, sender: &str, recipient: &str) -> bool {
    let value = match rule.match_field.as_str() {
        "sender" | "from" => sender,
        "recipient" | "to" => recipient,
        _ => return false,
    };
    pattern_matches(&rule.match_value, value)
}

fn pattern_matches(pattern: &str, value: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    let value = value.to_ascii_lowercase();
    if pattern == "*" {
        return true;
    }
    let mut remaining = value.as_str();
    for (index, part) in pattern.split('*').enumerate() {
        if part.is_empty() {
            continue;
        }
        let Some(found) = remaining.find(part) else {
            return false;
        };
        if index == 0 && !pattern.starts_with('*') && found != 0 {
            return false;
        }
        remaining = &remaining[found + part.len()..];
    }
    pattern.ends_with('*') || pattern.contains('*') || remaining.is_empty()
}

fn unmatched() -> RoutingDecision {
    RoutingDecision {
        decision: "unmatched".to_owned(),
        mailbox_id: None,
        matched_rule: None,
        matched_by: None,
        forward_to: None,
    }
}

/// Converts a routing decision into the error used when no domain route is configured.
pub fn unmatched_error(recipient: &str) -> ForgeError {
    ForgeError::NotFound(format!("unknown recipient mailbox `{recipient}`"))
}
