//! Mailbox-scoped inbox rules and their pure condition evaluator.

use gol::db::{Database, SqlValue};
use gol::error::{GolError, Result};
use serde::{Deserialize, Serialize};

/// Condition matching mode for a rule.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleMatchMode {
    /// Every condition must match.
    All,
    /// At least one condition must match.
    Any,
}

impl Default for RuleMatchMode {
    fn default() -> Self {
        Self::All
    }
}

/// Message field inspected by a rule condition.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleField {
    /// Sender address.
    From,
    /// To recipients.
    To,
    /// Cc recipients.
    Cc,
    /// Subject line.
    Subject,
    /// Plain-text message body.
    Body,
    /// Whether the message has one or more attachments.
    HasAttachment,
    /// Raw message size in bytes.
    SizeGt,
}

/// Text comparison used by a rule condition.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleOperator {
    /// Contains the configured value.
    #[default]
    Contains,
    /// Does not contain the configured value.
    NotContains,
    /// Equals the configured value.
    Equals,
    /// Starts with the configured value.
    StartsWith,
    /// Ends with the configured value.
    EndsWith,
    /// The sender's domain equals the configured value.
    MatchesDomain,
}

/// One condition in an inbox rule.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RuleCondition {
    /// Message field to inspect.
    pub field: RuleField,
    /// Comparison operation.
    #[serde(default)]
    pub op: RuleOperator,
    /// Text, boolean, or byte-count comparison value.
    pub value: String,
}

/// Action applied when an inbox rule matches.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleActionKind {
    /// Move the message to a mailbox folder.
    MoveToFolder,
    /// Mark the message read.
    MarkRead,
    /// Star the message.
    Star,
    /// Move the message to Spam.
    MarkSpam,
    /// Move the message to Trash.
    Trash,
    /// Skip Inbox by moving the message to Archive.
    SkipInbox,
    /// Store a forwarding address for a later delivery phase.
    ForwardTo,
}

/// One action in an inbox rule.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RuleAction {
    /// Action type.
    pub kind: RuleActionKind,
    /// Folder ID for `move_to_folder` or address for `forward_to`.
    #[serde(default)]
    pub value: String,
}

/// An enabled or disabled mailbox rule.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct InboxRule {
    /// Rule identifier.
    pub id: String,
    /// Mailbox that owns this rule.
    pub mailbox_id: String,
    /// Display name.
    pub name: String,
    /// Whether inbound processing evaluates this rule.
    pub enabled: bool,
    /// Ordering key; lower values run first.
    pub priority: i64,
    /// How conditions are combined.
    pub match_mode: RuleMatchMode,
    /// Conditions evaluated for each message.
    pub conditions: Vec<RuleCondition>,
    /// Actions applied after a match.
    pub actions: Vec<RuleAction>,
}

/// Message attributes used by the pure rule evaluator.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageFacts {
    /// Sender address.
    pub from: String,
    /// To recipients.
    pub to: String,
    /// Cc recipients.
    pub cc: String,
    /// Subject line.
    pub subject: String,
    /// Plain-text body.
    pub body: String,
    /// Whether the message has an attachment.
    pub has_attachment: bool,
    /// Raw message size in bytes.
    pub size_bytes: u64,
}

/// Folder and message flags after applying all matching rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleEffects {
    /// Destination folder ID.
    pub folder_id: String,
    /// Whether the message should be read.
    pub is_read: bool,
    /// Whether the message should be starred.
    pub is_starred: bool,
}

/// Evaluates a rule against one message without database or runtime dependencies.
#[must_use]
pub fn evaluate(rule: &InboxRule, facts: &MessageFacts) -> bool {
    if rule.conditions.is_empty() {
        return false;
    }
    match rule.match_mode {
        RuleMatchMode::All => rule
            .conditions
            .iter()
            .all(|condition| matches(condition, facts)),
        RuleMatchMode::Any => rule
            .conditions
            .iter()
            .any(|condition| matches(condition, facts)),
    }
}

/// Applies all enabled rules for a mailbox in ascending priority order.
pub async fn apply_rules(
    db: &dyn Database,
    mailbox_id: &str,
    facts: &MessageFacts,
    folder_id: &str,
    is_read: bool,
    is_starred: bool,
) -> Result<RuleEffects> {
    let rows = db
        .query(
            "SELECT id, mailbox_id, name, enabled, priority, match_mode, conditions_json, actions_json
             FROM inbox_rules WHERE mailbox_id = ? AND enabled = 1 ORDER BY priority ASC, created_at ASC, id ASC",
            &[SqlValue::from(mailbox_id)],
        )
        .await?;
    let mut effects = RuleEffects {
        folder_id: folder_id.to_owned(),
        is_read,
        is_starred,
    };
    for row in rows {
        let rule = InboxRule {
            id: row.text("id")?,
            mailbox_id: row.text("mailbox_id")?,
            name: row.text("name")?,
            enabled: row.bool("enabled")?,
            priority: row.i64("priority")?,
            match_mode: serde_json::from_str(&row.text("match_mode")?).unwrap_or_default(),
            conditions: serde_json::from_str(&row.text("conditions_json")?).unwrap_or_default(),
            actions: serde_json::from_str(&row.text("actions_json")?).unwrap_or_default(),
        };
        if evaluate(&rule, facts) {
            effects = apply_rule_actions(
                db,
                mailbox_id,
                &rule.actions,
                &effects.folder_id,
                effects.is_read,
                effects.is_starred,
            )
            .await?;
        }
    }
    Ok(effects)
}

/// Applies a rule's actions to a message's current folder and flags.
pub async fn apply_rule_actions(
    db: &dyn Database,
    mailbox_id: &str,
    actions: &[RuleAction],
    folder_id: &str,
    is_read: bool,
    is_starred: bool,
) -> Result<RuleEffects> {
    let mut effects = RuleEffects {
        folder_id: folder_id.to_owned(),
        is_read,
        is_starred,
    };
    for action in actions {
        match action.kind {
            RuleActionKind::MoveToFolder => {
                if let Some(folder) = db
                    .query_one(
                        "SELECT id FROM folders WHERE mailbox_id = ? AND (id = ? OR slug = ?)",
                        &[
                            SqlValue::from(mailbox_id),
                            SqlValue::from(action.value.as_str()),
                            SqlValue::from(action.value.as_str()),
                        ],
                    )
                    .await?
                {
                    effects.folder_id = folder.text("id")?;
                }
            }
            RuleActionKind::MarkRead => effects.is_read = true,
            RuleActionKind::Star => effects.is_starred = true,
            RuleActionKind::MarkSpam => {
                effects.folder_id = system_folder_id(db, mailbox_id, "spam").await?;
            }
            RuleActionKind::Trash => {
                effects.folder_id = system_folder_id(db, mailbox_id, "trash").await?;
            }
            RuleActionKind::SkipInbox => {
                effects.folder_id = system_folder_id(db, mailbox_id, "archive").await?;
            }
            RuleActionKind::ForwardTo => {}
        }
    }
    Ok(effects)
}

async fn system_folder_id(db: &dyn Database, mailbox_id: &str, role: &str) -> Result<String> {
    let Some(folder) = db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = ? AND system_role = ?",
            &[SqlValue::from(mailbox_id), SqlValue::from(role)],
        )
        .await?
    else {
        return Err(GolError::NotFound(format!(
            "mailbox `{mailbox_id}` has no {role} folder"
        )));
    };
    folder.text("id")
}

fn matches(condition: &RuleCondition, facts: &MessageFacts) -> bool {
    let raw = match condition.field {
        RuleField::From => facts.from.as_str(),
        RuleField::To => facts.to.as_str(),
        RuleField::Cc => facts.cc.as_str(),
        RuleField::Subject => facts.subject.as_str(),
        RuleField::Body => facts.body.as_str(),
        RuleField::HasAttachment => {
            return compare(
                if facts.has_attachment {
                    "true"
                } else {
                    "false"
                },
                &condition.value,
                condition.op,
            );
        }
        RuleField::SizeGt => {
            return condition
                .value
                .parse::<u64>()
                .is_ok_and(|threshold| facts.size_bytes > threshold);
        }
    };
    if condition.op == RuleOperator::MatchesDomain {
        let expected = condition.value.trim_start_matches('@').to_ascii_lowercase();
        return raw.split(['<', '>', ',', ';', ' ']).any(|part| {
            part.rsplit_once('@').is_some_and(|(_, domain)| {
                domain
                    .trim_matches(['.', '>'])
                    .eq_ignore_ascii_case(&expected)
            })
        });
    }
    compare(raw, &condition.value, condition.op)
}

fn compare(raw: &str, expected: &str, op: RuleOperator) -> bool {
    let raw = raw.to_ascii_lowercase();
    let expected = expected.to_ascii_lowercase();
    match op {
        RuleOperator::Contains => raw.contains(&expected),
        RuleOperator::NotContains => !raw.contains(&expected),
        RuleOperator::Equals => raw.trim() == expected.trim(),
        RuleOperator::StartsWith => raw.starts_with(&expected),
        RuleOperator::EndsWith => raw.ends_with(&expected),
        RuleOperator::MatchesDomain => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_all_any_attachment_and_size_conditions() {
        let facts = MessageFacts {
            from: "Ada <ada@sample.test>".to_owned(),
            subject: "Build report".to_owned(),
            has_attachment: true,
            size_bytes: 2048,
            ..MessageFacts::default()
        };
        let rule = InboxRule {
            id: "rule".to_owned(),
            mailbox_id: "mailbox".to_owned(),
            name: "reports".to_owned(),
            enabled: true,
            priority: 1,
            match_mode: RuleMatchMode::All,
            conditions: vec![
                RuleCondition {
                    field: RuleField::From,
                    op: RuleOperator::MatchesDomain,
                    value: "sample.test".to_owned(),
                },
                RuleCondition {
                    field: RuleField::HasAttachment,
                    op: RuleOperator::Equals,
                    value: "true".to_owned(),
                },
                RuleCondition {
                    field: RuleField::SizeGt,
                    op: RuleOperator::Equals,
                    value: "1024".to_owned(),
                },
            ],
            actions: Vec::new(),
        };
        assert!(evaluate(&rule, &facts));
        let mut any = rule.clone();
        any.match_mode = RuleMatchMode::Any;
        any.conditions[0].value = "missing.test".to_owned();
        assert!(evaluate(&any, &facts));
    }
}
