//! Clean-room Milestone A database schema and embedded forward-only migrations.

use gol::db::Migration;

/// Embedded forward-only migrations for `mail-gol` Milestone A.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: "0001",
        name: "initial_mail_core",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    email TEXT UNIQUE NOT NULL,
    display_name TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'member',
    disabled INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT UNIQUE NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sessions_user_id ON sessions(user_id);

CREATE TABLE IF NOT EXISTS domains (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT UNIQUE NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS mailboxes (
    id TEXT PRIMARY KEY NOT NULL,
    domain_id TEXT NOT NULL REFERENCES domains(id) ON DELETE CASCADE,
    address TEXT UNIQUE NOT NULL,
    display_name TEXT NOT NULL,
    is_shared INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS mailbox_members (
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    permission TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (mailbox_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_mailbox_members_user ON mailbox_members(user_id);

CREATE TABLE IF NOT EXISTS folders (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    system_role TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0,
    UNIQUE (mailbox_id, slug)
);

CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    folder_id TEXT NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL,
    rfc_message_id TEXT,
    sender_name TEXT NOT NULL,
    sender_address TEXT NOT NULL,
    recipient_addresses TEXT NOT NULL,
    subject TEXT NOT NULL,
    snippet TEXT NOT NULL,
    body_text TEXT NOT NULL,
    body_html TEXT,
    is_read INTEGER NOT NULL DEFAULT 0,
    is_starred INTEGER NOT NULL DEFAULT 0,
    received_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_mailbox_folder_date
    ON messages(mailbox_id, folder_id, received_at DESC);

CREATE TABLE IF NOT EXISTS attachments (
    id TEXT PRIMARY KEY NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    storage_key TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_attachments_message ON attachments(message_id);
",
        postgres_sql: None,
        mysql_sql: None,
    },
    Migration {
        version: "0002",
        name: "outbound_drafts_threading",
        sqlite_sql: r"
ALTER TABLE messages ADD COLUMN cc_addresses TEXT NOT NULL DEFAULT '';
ALTER TABLE messages ADD COLUMN bcc_addresses TEXT NOT NULL DEFAULT '';
ALTER TABLE messages ADD COLUMN in_reply_to TEXT;
ALTER TABLE messages ADD COLUMN references_header TEXT;
ALTER TABLE messages ADD COLUMN raw_storage_key TEXT;
CREATE INDEX IF NOT EXISTS idx_messages_rfc_id ON messages(mailbox_id, rfc_message_id);
CREATE INDEX IF NOT EXISTS idx_messages_thread ON messages(mailbox_id, thread_id, received_at ASC);
",
        postgres_sql: None,
        mysql_sql: None,
    },
    Migration {
        version: "0003",
        name: "inbound_routing_rules",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS routing_rules (
    id TEXT PRIMARY KEY NOT NULL,
    domain_id TEXT REFERENCES domains(id) ON DELETE CASCADE,
    mailbox_id TEXT REFERENCES mailboxes(id) ON DELETE CASCADE,
    match_field TEXT NOT NULL,
    match_value TEXT NOT NULL,
    action TEXT NOT NULL,
    action_value TEXT,
    priority INTEGER NOT NULL DEFAULT 100,
    enabled INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_routing_rules_scope ON routing_rules(enabled, priority ASC);

CREATE TABLE IF NOT EXISTS inbound_events (
    idempotency_key TEXT PRIMARY KEY NOT NULL,
    raw_storage_key TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 1,
    last_error TEXT,
    created_at INTEGER NOT NULL
);
",
        postgres_sql: None,
        mysql_sql: None,
    },
    Migration {
        version: "0004",
        name: "fts5_search",
        sqlite_sql: r"
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    message_id UNINDEXED,
    mailbox_id UNINDEXED,
    subject,
    sender_name,
    sender_address,
    body_text
);

INSERT INTO messages_fts (message_id, mailbox_id, subject, sender_name, sender_address, body_text)
SELECT id, mailbox_id, subject, sender_name, sender_address, body_text FROM messages;

CREATE TRIGGER IF NOT EXISTS trg_messages_fts_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts (message_id, mailbox_id, subject, sender_name, sender_address, body_text)
    VALUES (new.id, new.mailbox_id, new.subject, new.sender_name, new.sender_address, new.body_text);
END;

CREATE TRIGGER IF NOT EXISTS trg_messages_fts_delete AFTER DELETE ON messages BEGIN
    DELETE FROM messages_fts WHERE message_id = old.id;
END;

CREATE TRIGGER IF NOT EXISTS trg_messages_fts_update AFTER UPDATE ON messages BEGIN
    DELETE FROM messages_fts WHERE message_id = old.id;
    INSERT INTO messages_fts (message_id, mailbox_id, subject, sender_name, sender_address, body_text)
    VALUES (new.id, new.mailbox_id, new.subject, new.sender_name, new.sender_address, new.body_text);
END;
",
        postgres_sql: None,
        mysql_sql: None,
    },
    Migration {
        version: "0005",
        name: "admin_branding_forwarding",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS domain_branding (
    domain_id TEXT PRIMARY KEY NOT NULL REFERENCES domains(id) ON DELETE CASCADE,
    app_name TEXT NOT NULL,
    logo_url TEXT,
    accent_color TEXT NOT NULL DEFAULT '#2563eb',
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS forwarding_rules (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    forward_to TEXT NOT NULL,
    keep_copy INTEGER NOT NULL DEFAULT 1,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_forwarding_mailbox ON forwarding_rules(mailbox_id, enabled);
",
        postgres_sql: None,
        mysql_sql: None,
    },
    Migration {
        version: "0006",
        name: "contacts_calendar",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS contacts (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    full_name TEXT NOT NULL,
    email TEXT,
    phone TEXT,
    organization TEXT,
    notes TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_contacts_user ON contacts(user_id, full_name ASC);

CREATE TABLE IF NOT EXISTS calendar_events (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    uid TEXT UNIQUE NOT NULL,
    title TEXT NOT NULL,
    description TEXT,
    location TEXT,
    starts_at INTEGER NOT NULL,
    ends_at INTEGER NOT NULL,
    all_day INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_calendar_user_time ON calendar_events(user_id, starts_at ASC);
",
        postgres_sql: None,
        mysql_sql: None,
    },
    Migration {
        version: "0007",
        name: "jmap_mfa_passkeys",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS user_mfa (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    totp_secret_b32 TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    verified_at INTEGER
);

CREATE TABLE IF NOT EXISTS mfa_recovery_codes (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    used_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_mfa_recovery_user ON mfa_recovery_codes(user_id);

CREATE TABLE IF NOT EXISTS passkey_credentials (
    credential_id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    public_key_cose TEXT NOT NULL,
    sign_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_passkey_user ON passkey_credentials(user_id);

CREATE TABLE IF NOT EXISTS webauthn_challenges (
    challenge TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    purpose TEXT NOT NULL,
    expires_at INTEGER NOT NULL
);
",
        postgres_sql: None,
        mysql_sql: None,
    },
];
