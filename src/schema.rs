//! Clean-room 3-dialect (`SQLite`/`D1`, `PostgreSQL`, `MySQL`) embedded forward-only migrations.

use gol::db::Migration;

/// Embedded forward-only migrations (`0001`–`0010`) for `mail-gol`.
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
CREATE INDEX IF NOT EXISTS idx_messages_mailbox_folder ON messages(mailbox_id, folder_id, received_at DESC);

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
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    email TEXT UNIQUE NOT NULL,
    display_name TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'member',
    disabled BOOLEAN NOT NULL DEFAULT FALSE,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT UNIQUE NOT NULL,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS domains (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT UNIQUE NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS mailboxes (
    id TEXT PRIMARY KEY NOT NULL,
    domain_id TEXT NOT NULL REFERENCES domains(id) ON DELETE CASCADE,
    address TEXT UNIQUE NOT NULL,
    display_name TEXT NOT NULL,
    is_shared BOOLEAN NOT NULL DEFAULT FALSE,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS mailbox_members (
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    permission TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (mailbox_id, user_id)
);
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
    is_read BOOLEAN NOT NULL DEFAULT FALSE,
    is_starred BOOLEAN NOT NULL DEFAULT FALSE,
    received_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS attachments (
    id TEXT PRIMARY KEY NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes BIGINT NOT NULL,
    storage_key TEXT NOT NULL,
    created_at BIGINT NOT NULL
);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS users (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    email VARCHAR(255) UNIQUE NOT NULL,
    display_name VARCHAR(255) NOT NULL,
    password_hash VARCHAR(255) NOT NULL,
    role VARCHAR(32) NOT NULL DEFAULT 'member',
    disabled TINYINT(1) NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    token_hash VARCHAR(128) UNIQUE NOT NULL,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS domains (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    name VARCHAR(255) UNIQUE NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS mailboxes (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    domain_id VARCHAR(64) NOT NULL,
    address VARCHAR(255) UNIQUE NOT NULL,
    display_name VARCHAR(255) NOT NULL,
    is_shared TINYINT(1) NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL,
    FOREIGN KEY (domain_id) REFERENCES domains(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS mailbox_members (
    mailbox_id VARCHAR(64) NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    permission VARCHAR(32) NOT NULL,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (mailbox_id, user_id)
);
CREATE TABLE IF NOT EXISTS folders (
    id VARCHAR(128) PRIMARY KEY NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    slug VARCHAR(64) NOT NULL,
    name VARCHAR(128) NOT NULL,
    system_role VARCHAR(32),
    sort_order INT NOT NULL DEFAULT 0,
    UNIQUE (mailbox_id, slug)
);
CREATE TABLE IF NOT EXISTS messages (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    folder_id VARCHAR(128) NOT NULL,
    thread_id VARCHAR(64) NOT NULL,
    rfc_message_id VARCHAR(255),
    sender_name VARCHAR(255) NOT NULL,
    sender_address VARCHAR(255) NOT NULL,
    recipient_addresses TEXT NOT NULL,
    subject TEXT NOT NULL,
    snippet TEXT NOT NULL,
    body_text MEDIUMTEXT NOT NULL,
    body_html MEDIUMTEXT,
    is_read TINYINT(1) NOT NULL DEFAULT 0,
    is_starred TINYINT(1) NOT NULL DEFAULT 0,
    received_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS attachments (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    message_id VARCHAR(64) NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    filename VARCHAR(255) NOT NULL,
    content_type VARCHAR(128) NOT NULL,
    size_bytes BIGINT NOT NULL,
    storage_key VARCHAR(512) NOT NULL,
    created_at BIGINT NOT NULL
);
",
        ),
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
        postgres_sql: Some(
            r"
ALTER TABLE messages ADD COLUMN IF NOT EXISTS cc_addresses TEXT NOT NULL DEFAULT '';
ALTER TABLE messages ADD COLUMN IF NOT EXISTS bcc_addresses TEXT NOT NULL DEFAULT '';
ALTER TABLE messages ADD COLUMN IF NOT EXISTS in_reply_to TEXT;
ALTER TABLE messages ADD COLUMN IF NOT EXISTS references_header TEXT;
ALTER TABLE messages ADD COLUMN IF NOT EXISTS raw_storage_key TEXT;
CREATE INDEX IF NOT EXISTS idx_messages_rfc_id ON messages(mailbox_id, rfc_message_id);
CREATE INDEX IF NOT EXISTS idx_messages_thread ON messages(mailbox_id, thread_id, received_at ASC);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE messages ADD COLUMN cc_addresses TEXT NOT NULL;
ALTER TABLE messages ADD COLUMN bcc_addresses TEXT NOT NULL;
ALTER TABLE messages ADD COLUMN in_reply_to VARCHAR(255);
ALTER TABLE messages ADD COLUMN references_header TEXT;
ALTER TABLE messages ADD COLUMN raw_storage_key VARCHAR(512);
CREATE INDEX idx_messages_rfc_id ON messages(mailbox_id, rfc_message_id);
CREATE INDEX idx_messages_thread ON messages(mailbox_id, thread_id, received_at);
",
        ),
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
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS routing_rules (
    id TEXT PRIMARY KEY NOT NULL,
    domain_id TEXT REFERENCES domains(id) ON DELETE CASCADE,
    mailbox_id TEXT REFERENCES mailboxes(id) ON DELETE CASCADE,
    match_field TEXT NOT NULL,
    match_value TEXT NOT NULL,
    action TEXT NOT NULL,
    action_value TEXT,
    priority INTEGER NOT NULL DEFAULT 100,
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE TABLE IF NOT EXISTS inbound_events (
    idempotency_key TEXT PRIMARY KEY NOT NULL,
    raw_storage_key TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 1,
    last_error TEXT,
    created_at BIGINT NOT NULL
);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS routing_rules (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    domain_id VARCHAR(64),
    mailbox_id VARCHAR(64),
    match_field VARCHAR(32) NOT NULL,
    match_value VARCHAR(255) NOT NULL,
    action VARCHAR(32) NOT NULL,
    action_value VARCHAR(255),
    priority INT NOT NULL DEFAULT 100,
    enabled TINYINT(1) NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS inbound_events (
    idempotency_key VARCHAR(128) PRIMARY KEY NOT NULL,
    raw_storage_key VARCHAR(512) NOT NULL,
    status VARCHAR(32) NOT NULL,
    attempts INT NOT NULL DEFAULT 1,
    last_error TEXT,
    created_at BIGINT NOT NULL
);
",
        ),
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
        postgres_sql: Some(
            r"
ALTER TABLE messages ADD COLUMN IF NOT EXISTS search_tsv tsvector
    GENERATED ALWAYS AS (to_tsvector('english', coalesce(subject,'') || ' ' || coalesce(sender_name,'') || ' ' || coalesce(body_text,''))) STORED;
CREATE INDEX IF NOT EXISTS idx_messages_search_tsv ON messages USING GIN (search_tsv);
",
        ),
        mysql_sql: Some(
            r"
CREATE FULLTEXT INDEX idx_messages_fulltext ON messages (subject, sender_name, body_text);
",
        ),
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
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS domain_branding (
    domain_id TEXT PRIMARY KEY NOT NULL REFERENCES domains(id) ON DELETE CASCADE,
    app_name TEXT NOT NULL,
    logo_url TEXT,
    accent_color TEXT NOT NULL DEFAULT '#2563eb',
    updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS forwarding_rules (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    forward_to TEXT NOT NULL,
    keep_copy BOOLEAN NOT NULL DEFAULT TRUE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at BIGINT NOT NULL
);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS domain_branding (
    domain_id VARCHAR(64) PRIMARY KEY NOT NULL,
    app_name VARCHAR(255) NOT NULL,
    logo_url VARCHAR(512),
    accent_color VARCHAR(32) NOT NULL DEFAULT '#2563eb',
    updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS forwarding_rules (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    forward_to VARCHAR(255) NOT NULL,
    keep_copy TINYINT(1) NOT NULL DEFAULT 1,
    enabled TINYINT(1) NOT NULL DEFAULT 1,
    created_at BIGINT NOT NULL
);
",
        ),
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
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS contacts (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    full_name TEXT NOT NULL,
    email TEXT,
    phone TEXT,
    organization TEXT,
    notes TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS calendar_events (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    uid TEXT UNIQUE NOT NULL,
    title TEXT NOT NULL,
    description TEXT,
    location TEXT,
    starts_at BIGINT NOT NULL,
    ends_at BIGINT NOT NULL,
    all_day BOOLEAN NOT NULL DEFAULT FALSE,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS contacts (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    full_name VARCHAR(255) NOT NULL,
    email VARCHAR(255),
    phone VARCHAR(64),
    organization VARCHAR(255),
    notes TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS calendar_events (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    uid VARCHAR(255) UNIQUE NOT NULL,
    title VARCHAR(255) NOT NULL,
    description TEXT,
    location VARCHAR(255),
    starts_at BIGINT NOT NULL,
    ends_at BIGINT NOT NULL,
    all_day TINYINT(1) NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
",
        ),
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
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS user_mfa (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    totp_secret_b32 TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    created_at BIGINT NOT NULL,
    verified_at BIGINT
);
CREATE TABLE IF NOT EXISTS mfa_recovery_codes (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    used_at BIGINT
);
CREATE TABLE IF NOT EXISTS passkey_credentials (
    credential_id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    public_key_cose TEXT NOT NULL,
    sign_count BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS webauthn_challenges (
    challenge TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    purpose TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS user_mfa (
    user_id VARCHAR(64) PRIMARY KEY NOT NULL,
    totp_secret_b32 VARCHAR(128) NOT NULL,
    enabled TINYINT(1) NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL,
    verified_at BIGINT
);
CREATE TABLE IF NOT EXISTS mfa_recovery_codes (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    code_hash VARCHAR(128) NOT NULL,
    used_at BIGINT
);
CREATE TABLE IF NOT EXISTS passkey_credentials (
    credential_id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    label VARCHAR(255) NOT NULL,
    public_key_cose TEXT NOT NULL,
    sign_count BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS webauthn_challenges (
    challenge VARCHAR(128) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    purpose VARCHAR(32) NOT NULL,
    expires_at BIGINT NOT NULL
);
",
        ),
    },
    Migration {
        version: "0008",
        name: "drive_file_vault",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS drive_files (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    storage_key TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drive_files_user ON drive_files(user_id, created_at DESC);
",
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS drive_files (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes BIGINT NOT NULL,
    storage_key TEXT NOT NULL,
    created_at BIGINT NOT NULL
);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS drive_files (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    filename VARCHAR(255) NOT NULL,
    content_type VARCHAR(128) NOT NULL,
    size_bytes BIGINT NOT NULL,
    storage_key VARCHAR(512) NOT NULL,
    created_at BIGINT NOT NULL
);
",
        ),
    },
    Migration {
        version: "0009",
        name: "settings_audit_prefs",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_logs (
    id TEXT PRIMARY KEY NOT NULL,
    actor_user_id TEXT,
    action TEXT NOT NULL,
    target_type TEXT,
    target_id TEXT,
    meta_json TEXT NOT NULL DEFAULT '{}',
    ip TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_logs_created_at ON audit_logs(created_at DESC);

CREATE TABLE IF NOT EXISTS user_preferences (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    prefs_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
",
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_logs (
    id TEXT PRIMARY KEY NOT NULL,
    actor_user_id TEXT,
    action TEXT NOT NULL,
    target_type TEXT,
    target_id TEXT,
    meta_json TEXT NOT NULL DEFAULT '{}',
    ip TEXT,
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_logs_created_at ON audit_logs(created_at DESC);

CREATE TABLE IF NOT EXISTS user_preferences (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    prefs_json TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS app_settings (
    `key` VARCHAR(255) PRIMARY KEY NOT NULL,
    `value` TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_logs (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    actor_user_id VARCHAR(64),
    action VARCHAR(255) NOT NULL,
    target_type VARCHAR(255),
    target_id VARCHAR(255),
    meta_json TEXT NOT NULL DEFAULT '{}',
    ip VARCHAR(255),
    created_at BIGINT NOT NULL,
    INDEX idx_audit_logs_created_at (created_at DESC)
);

CREATE TABLE IF NOT EXISTS user_preferences (
    user_id VARCHAR(64) PRIMARY KEY NOT NULL,
    prefs_json TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);
",
        ),
    },
    Migration {
        version: "0010",
        name: "mail_views",
        sqlite_sql: r"
ALTER TABLE messages ADD COLUMN snoozed_until INTEGER;
ALTER TABLE messages ADD COLUMN trashed_at INTEGER;
ALTER TABLE messages ADD COLUMN spam_score INTEGER;
ALTER TABLE messages ADD COLUMN auth_results TEXT;
ALTER TABLE folders ADD COLUMN color TEXT;

UPDATE folders SET system_role = 'inbox' WHERE slug = 'inbox' AND system_role IS NULL;
UPDATE folders SET system_role = 'sent' WHERE slug = 'sent' AND system_role IS NULL;
UPDATE folders SET system_role = 'drafts' WHERE slug = 'drafts' AND system_role IS NULL;
UPDATE folders SET system_role = 'archive' WHERE slug = 'archive' AND system_role IS NULL;
UPDATE folders SET system_role = 'trash' WHERE slug = 'trash' AND system_role IS NULL;

INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order)
SELECT 'fld_' || mb.id || '_spam', mb.id, 'spam', 'Spam', 'spam', 6
FROM mailboxes mb
WHERE NOT EXISTS (SELECT 1 FROM folders f WHERE f.mailbox_id = mb.id AND f.slug = 'spam');

INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order)
SELECT 'fld_' || mb.id || '_scheduled', mb.id, 'scheduled', 'Scheduled', 'scheduled', 7
FROM mailboxes mb
WHERE NOT EXISTS (SELECT 1 FROM folders f WHERE f.mailbox_id = mb.id AND f.slug = 'scheduled');
",
        postgres_sql: Some(
            r"
ALTER TABLE messages ADD COLUMN IF NOT EXISTS snoozed_until BIGINT;
ALTER TABLE messages ADD COLUMN IF NOT EXISTS trashed_at BIGINT;
ALTER TABLE messages ADD COLUMN IF NOT EXISTS spam_score INTEGER;
ALTER TABLE messages ADD COLUMN IF NOT EXISTS auth_results TEXT;
ALTER TABLE folders ADD COLUMN IF NOT EXISTS color TEXT;

UPDATE folders SET system_role = 'inbox' WHERE slug = 'inbox' AND system_role IS NULL;
UPDATE folders SET system_role = 'sent' WHERE slug = 'sent' AND system_role IS NULL;
UPDATE folders SET system_role = 'drafts' WHERE slug = 'drafts' AND system_role IS NULL;
UPDATE folders SET system_role = 'archive' WHERE slug = 'archive' AND system_role IS NULL;
UPDATE folders SET system_role = 'trash' WHERE slug = 'trash' AND system_role IS NULL;

INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order)
SELECT 'fld_' || mb.id || '_spam', mb.id, 'spam', 'Spam', 'spam', 6
FROM mailboxes mb
WHERE NOT EXISTS (SELECT 1 FROM folders f WHERE f.mailbox_id = mb.id AND f.slug = 'spam');

INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order)
SELECT 'fld_' || mb.id || '_scheduled', mb.id, 'scheduled', 'Scheduled', 'scheduled', 7
FROM mailboxes mb
WHERE NOT EXISTS (SELECT 1 FROM folders f WHERE f.mailbox_id = mb.id AND f.slug = 'scheduled');
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE messages ADD COLUMN snoozed_until BIGINT NULL;
ALTER TABLE messages ADD COLUMN trashed_at BIGINT NULL;
ALTER TABLE messages ADD COLUMN spam_score INT NULL;
ALTER TABLE messages ADD COLUMN auth_results TEXT NULL;
ALTER TABLE folders ADD COLUMN color TEXT NULL;

UPDATE folders SET system_role = 'inbox' WHERE slug = 'inbox' AND system_role IS NULL;
UPDATE folders SET system_role = 'sent' WHERE slug = 'sent' AND system_role IS NULL;
UPDATE folders SET system_role = 'drafts' WHERE slug = 'drafts' AND system_role IS NULL;
UPDATE folders SET system_role = 'archive' WHERE slug = 'archive' AND system_role IS NULL;
UPDATE folders SET system_role = 'trash' WHERE slug = 'trash' AND system_role IS NULL;

INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order)
SELECT CONCAT('fld_', mb.id, '_spam'), mb.id, 'spam', 'Spam', 'spam', 6
FROM mailboxes mb
WHERE NOT EXISTS (SELECT 1 FROM folders f WHERE f.mailbox_id = mb.id AND f.slug = 'spam');

INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order)
SELECT CONCAT('fld_', mb.id, '_scheduled'), mb.id, 'scheduled', 'Scheduled', 'scheduled', 7
FROM mailboxes mb
WHERE NOT EXISTS (SELECT 1 FROM folders f WHERE f.mailbox_id = mb.id AND f.slug = 'scheduled');
",
        ),
    },
];
