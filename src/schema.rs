//! Clean-room 3-dialect (`SQLite`/`D1`, `PostgreSQL`, `MySQL`) embedded forward-only migrations.

use wasi_forge::db::Migration;

/// Embedded forward-only migrations for WASI Mailer.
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
    Migration {
        version: "0011",
        name: "settings_parity",
        sqlite_sql: r"
ALTER TABLE users ADD COLUMN reset_email TEXT;
ALTER TABLE users ADD COLUMN avatar_key TEXT;
ALTER TABLE sessions ADD COLUMN user_agent TEXT;
ALTER TABLE sessions ADD COLUMN ip TEXT;
ALTER TABLE sessions ADD COLUMN last_seen_at INTEGER;
CREATE INDEX IF NOT EXISTS idx_sessions_last_seen ON sessions(user_id, last_seen_at DESC);

CREATE TABLE IF NOT EXISTS api_keys (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    key_prefix TEXT NOT NULL,
    scopes_json TEXT NOT NULL DEFAULT '[]',
    mailbox_ids_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    expires_at INTEGER,
    revoked_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_api_keys_user ON api_keys(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS app_passwords (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    password_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    revoked_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_app_passwords_user ON app_passwords(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS inbox_rules (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 100,
    conditions_json TEXT NOT NULL DEFAULT '[]',
    actions_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_inbox_rules_user ON inbox_rules(user_id, enabled, priority);

CREATE TABLE IF NOT EXISTS auto_replies (
    mailbox_id TEXT PRIMARY KEY NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL DEFAULT 0,
    subject TEXT NOT NULL DEFAULT '',
    body_text TEXT NOT NULL DEFAULT '',
    starts_at INTEGER,
    ends_at INTEGER,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS auto_reply_deliveries (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    recipient_hash TEXT NOT NULL,
    window_start INTEGER NOT NULL,
    sent_at INTEGER NOT NULL,
    UNIQUE(mailbox_id, recipient_hash, window_start)
);
CREATE INDEX IF NOT EXISTS idx_auto_reply_deliveries_sent ON auto_reply_deliveries(mailbox_id, sent_at);

CREATE TABLE IF NOT EXISTS mailbox_aliases (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    address TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mailbox_aliases_mailbox ON mailbox_aliases(mailbox_id);

CREATE TABLE IF NOT EXISTS mailbox_settings (
    mailbox_id TEXT PRIMARY KEY NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    signature TEXT NOT NULL DEFAULT '',
    sharing_enabled INTEGER NOT NULL DEFAULT 0,
    trash_retention_days INTEGER NOT NULL DEFAULT 30,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS import_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    status TEXT NOT NULL,
    filename TEXT,
    progress INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_import_jobs_user ON import_jobs(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_import_jobs_mailbox ON import_jobs(mailbox_id, created_at DESC);
",
        postgres_sql: Some(
            r"
ALTER TABLE users ADD COLUMN IF NOT EXISTS reset_email TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS avatar_key TEXT;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS user_agent TEXT;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS ip TEXT;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS last_seen_at BIGINT;
CREATE INDEX IF NOT EXISTS idx_sessions_last_seen ON sessions(user_id, last_seen_at DESC);

CREATE TABLE IF NOT EXISTS api_keys (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    key_prefix TEXT NOT NULL,
    scopes_json TEXT NOT NULL DEFAULT '[]',
    mailbox_ids_json TEXT NOT NULL DEFAULT '[]',
    created_at BIGINT NOT NULL,
    last_used_at BIGINT,
    expires_at BIGINT,
    revoked_at BIGINT
);
CREATE INDEX IF NOT EXISTS idx_api_keys_user ON api_keys(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS app_passwords (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    password_hash TEXT NOT NULL UNIQUE,
    created_at BIGINT NOT NULL,
    last_used_at BIGINT,
    revoked_at BIGINT
);
CREATE INDEX IF NOT EXISTS idx_app_passwords_user ON app_passwords(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS inbox_rules (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    priority INTEGER NOT NULL DEFAULT 100,
    conditions_json TEXT NOT NULL DEFAULT '[]',
    actions_json TEXT NOT NULL DEFAULT '[]',
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_inbox_rules_user ON inbox_rules(user_id, enabled, priority);

CREATE TABLE IF NOT EXISTS auto_replies (
    mailbox_id TEXT PRIMARY KEY NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    subject TEXT NOT NULL DEFAULT '',
    body_text TEXT NOT NULL DEFAULT '',
    starts_at BIGINT,
    ends_at BIGINT,
    updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS auto_reply_deliveries (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    recipient_hash TEXT NOT NULL,
    window_start BIGINT NOT NULL,
    sent_at BIGINT NOT NULL,
    UNIQUE(mailbox_id, recipient_hash, window_start)
);
CREATE INDEX IF NOT EXISTS idx_auto_reply_deliveries_sent ON auto_reply_deliveries(mailbox_id, sent_at);

CREATE TABLE IF NOT EXISTS mailbox_aliases (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    address TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL DEFAULT '',
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mailbox_aliases_mailbox ON mailbox_aliases(mailbox_id);

CREATE TABLE IF NOT EXISTS mailbox_settings (
    mailbox_id TEXT PRIMARY KEY NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    signature TEXT NOT NULL DEFAULT '',
    sharing_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    trash_retention_days INTEGER NOT NULL DEFAULT 30,
    updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS import_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    status TEXT NOT NULL,
    filename TEXT,
    progress INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_import_jobs_user ON import_jobs(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_import_jobs_mailbox ON import_jobs(mailbox_id, created_at DESC);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE users ADD COLUMN reset_email TEXT NULL;
ALTER TABLE users ADD COLUMN avatar_key TEXT NULL;
ALTER TABLE sessions ADD COLUMN user_agent TEXT NULL;
ALTER TABLE sessions ADD COLUMN ip TEXT NULL;
ALTER TABLE sessions ADD COLUMN last_seen_at BIGINT NULL;
CREATE INDEX idx_sessions_last_seen ON sessions(user_id, last_seen_at DESC);

CREATE TABLE IF NOT EXISTS api_keys (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    name VARCHAR(255) NOT NULL,
    key_hash VARCHAR(128) NOT NULL UNIQUE,
    key_prefix VARCHAR(32) NOT NULL,
    scopes_json LONGTEXT NOT NULL,
    mailbox_ids_json LONGTEXT NOT NULL,
    created_at BIGINT NOT NULL,
    last_used_at BIGINT NULL,
    expires_at BIGINT NULL,
    revoked_at BIGINT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    INDEX idx_api_keys_user (user_id, created_at DESC)
);

CREATE TABLE IF NOT EXISTS app_passwords (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    label VARCHAR(255) NOT NULL,
    password_hash VARCHAR(128) NOT NULL UNIQUE,
    created_at BIGINT NOT NULL,
    last_used_at BIGINT NULL,
    revoked_at BIGINT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    INDEX idx_app_passwords_user (user_id, created_at DESC)
);

CREATE TABLE IF NOT EXISTS inbox_rules (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    name VARCHAR(255) NOT NULL,
    enabled TINYINT(1) NOT NULL DEFAULT 1,
    priority INT NOT NULL DEFAULT 100,
    conditions_json LONGTEXT NOT NULL,
    actions_json LONGTEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    INDEX idx_inbox_rules_user (user_id, enabled, priority)
);

CREATE TABLE IF NOT EXISTS auto_replies (
    mailbox_id VARCHAR(64) PRIMARY KEY NOT NULL,
    enabled TINYINT(1) NOT NULL DEFAULT 0,
    subject TEXT NOT NULL,
    body_text LONGTEXT NOT NULL,
    starts_at BIGINT NULL,
    ends_at BIGINT NULL,
    updated_at BIGINT NOT NULL,
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS auto_reply_deliveries (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    recipient_hash VARCHAR(128) NOT NULL,
    window_start BIGINT NOT NULL,
    sent_at BIGINT NOT NULL,
    UNIQUE KEY uq_auto_reply_window (mailbox_id, recipient_hash, window_start),
    INDEX idx_auto_reply_deliveries_sent (mailbox_id, sent_at),
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS mailbox_aliases (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    address VARCHAR(255) NOT NULL UNIQUE,
    display_name VARCHAR(255) NOT NULL DEFAULT '',
    created_at BIGINT NOT NULL,
    INDEX idx_mailbox_aliases_mailbox (mailbox_id),
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS mailbox_settings (
    mailbox_id VARCHAR(64) PRIMARY KEY NOT NULL,
    signature LONGTEXT NOT NULL,
    sharing_enabled TINYINT(1) NOT NULL DEFAULT 0,
    trash_retention_days INT NOT NULL DEFAULT 30,
    updated_at BIGINT NOT NULL,
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS import_jobs (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    source VARCHAR(32) NOT NULL,
    status VARCHAR(32) NOT NULL,
    filename VARCHAR(255),
    progress INT NOT NULL DEFAULT 0,
    error TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    INDEX idx_import_jobs_user (user_id, created_at DESC),
    INDEX idx_import_jobs_mailbox (mailbox_id, created_at DESC),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);
",
        ),
    },
    Migration {
        version: "0012",
        name: "admin_parity",
        sqlite_sql: r"
ALTER TABLE mailboxes ADD COLUMN catch_all INTEGER NOT NULL DEFAULT 0;
ALTER TABLE routing_rules ADD COLUMN phase TEXT NOT NULL DEFAULT 'primary';

CREATE TABLE IF NOT EXISTS spam_rules (
    id TEXT PRIMARY KEY NOT NULL,
    field TEXT NOT NULL,
    pattern TEXT NOT NULL,
    action TEXT NOT NULL,
    priority INTEGER NOT NULL DEFAULT 100,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_spam_rules_order ON spam_rules(enabled, priority);

CREATE TABLE IF NOT EXISTS spam_training (
    id TEXT PRIMARY KEY NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    trained_by TEXT REFERENCES users(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(message_id)
);

CREATE TABLE IF NOT EXISTS webhooks (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    target_url TEXT NOT NULL,
    secret_box TEXT NOT NULL,
    events_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    retry_limit INTEGER NOT NULL DEFAULT 5,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_webhooks_enabled ON webhooks(enabled, created_at);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
    id TEXT PRIMARY KEY NOT NULL,
    webhook_id TEXT NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER,
    response_code INTEGER,
    response_body TEXT,
    created_at INTEGER NOT NULL,
    delivered_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_retry ON webhook_deliveries(status, next_attempt_at);

CREATE TABLE IF NOT EXISTS admin_api_keys (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    key_prefix TEXT NOT NULL,
    scopes_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    expires_at INTEGER,
    revoked_at INTEGER
);

CREATE TABLE IF NOT EXISTS backup_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    actor_user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
    status TEXT NOT NULL,
    storage_key TEXT,
    checksum TEXT,
    size_bytes INTEGER,
    error TEXT,
    created_at INTEGER NOT NULL,
    completed_at INTEGER
);

CREATE TABLE IF NOT EXISTS ai_usage (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
    model TEXT NOT NULL,
    request_type TEXT NOT NULL,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cost_micros INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ai_usage_created ON ai_usage(created_at DESC);
",
        postgres_sql: Some(
            r"
ALTER TABLE mailboxes ADD COLUMN IF NOT EXISTS catch_all BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE routing_rules ADD COLUMN IF NOT EXISTS phase TEXT NOT NULL DEFAULT 'primary';

CREATE TABLE IF NOT EXISTS spam_rules (
    id TEXT PRIMARY KEY NOT NULL,
    field TEXT NOT NULL,
    pattern TEXT NOT NULL,
    action TEXT NOT NULL,
    priority INTEGER NOT NULL DEFAULT 100,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_spam_rules_order ON spam_rules(enabled, priority);

CREATE TABLE IF NOT EXISTS spam_training (
    id TEXT PRIMARY KEY NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    trained_by TEXT REFERENCES users(id) ON DELETE SET NULL,
    created_at BIGINT NOT NULL,
    UNIQUE(message_id)
);

CREATE TABLE IF NOT EXISTS webhooks (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    target_url TEXT NOT NULL,
    secret_box TEXT NOT NULL,
    events_json TEXT NOT NULL DEFAULT '[]',
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    retry_limit INTEGER NOT NULL DEFAULT 5,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_webhooks_enabled ON webhooks(enabled, created_at);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
    id TEXT PRIMARY KEY NOT NULL,
    webhook_id TEXT NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at BIGINT,
    response_code INTEGER,
    response_body TEXT,
    created_at BIGINT NOT NULL,
    delivered_at BIGINT
);
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_retry ON webhook_deliveries(status, next_attempt_at);

CREATE TABLE IF NOT EXISTS admin_api_keys (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    key_prefix TEXT NOT NULL,
    scopes_json TEXT NOT NULL DEFAULT '[]',
    created_at BIGINT NOT NULL,
    last_used_at BIGINT,
    expires_at BIGINT,
    revoked_at BIGINT
);

CREATE TABLE IF NOT EXISTS backup_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    actor_user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
    status TEXT NOT NULL,
    storage_key TEXT,
    checksum TEXT,
    size_bytes BIGINT,
    error TEXT,
    created_at BIGINT NOT NULL,
    completed_at BIGINT
);

CREATE TABLE IF NOT EXISTS ai_usage (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
    model TEXT NOT NULL,
    request_type TEXT NOT NULL,
    input_tokens BIGINT NOT NULL DEFAULT 0,
    output_tokens BIGINT NOT NULL DEFAULT 0,
    cost_micros BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ai_usage_created ON ai_usage(created_at DESC);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE mailboxes ADD COLUMN catch_all TINYINT(1) NOT NULL DEFAULT 0;
ALTER TABLE routing_rules ADD COLUMN phase VARCHAR(32) NOT NULL DEFAULT 'primary';

CREATE TABLE IF NOT EXISTS spam_rules (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    field VARCHAR(64) NOT NULL,
    pattern VARCHAR(512) NOT NULL,
    action VARCHAR(32) NOT NULL,
    priority INT NOT NULL DEFAULT 100,
    enabled TINYINT(1) NOT NULL DEFAULT 1,
    created_at BIGINT NOT NULL,
    INDEX idx_spam_rules_order (enabled, priority)
);

CREATE TABLE IF NOT EXISTS spam_training (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    message_id VARCHAR(64) NOT NULL UNIQUE,
    mailbox_id VARCHAR(64) NOT NULL,
    label VARCHAR(32) NOT NULL,
    trained_by VARCHAR(64),
    created_at BIGINT NOT NULL,
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE,
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE,
    FOREIGN KEY (trained_by) REFERENCES users(id) ON DELETE SET NULL
);

CREATE TABLE IF NOT EXISTS webhooks (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    target_url VARCHAR(2048) NOT NULL,
    secret_box TEXT NOT NULL,
    events_json LONGTEXT NOT NULL,
    enabled TINYINT(1) NOT NULL DEFAULT 1,
    retry_limit INT NOT NULL DEFAULT 5,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    INDEX idx_webhooks_enabled (enabled, created_at)
);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    webhook_id VARCHAR(64) NOT NULL,
    event_type VARCHAR(128) NOT NULL,
    payload_json LONGTEXT NOT NULL,
    status VARCHAR(32) NOT NULL,
    attempts INT NOT NULL DEFAULT 0,
    next_attempt_at BIGINT NULL,
    response_code INT NULL,
    response_body TEXT,
    created_at BIGINT NOT NULL,
    delivered_at BIGINT NULL,
    INDEX idx_webhook_deliveries_retry (status, next_attempt_at),
    FOREIGN KEY (webhook_id) REFERENCES webhooks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS admin_api_keys (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    key_hash VARCHAR(128) NOT NULL UNIQUE,
    key_prefix VARCHAR(32) NOT NULL,
    scopes_json LONGTEXT NOT NULL,
    created_at BIGINT NOT NULL,
    last_used_at BIGINT NULL,
    expires_at BIGINT NULL,
    revoked_at BIGINT NULL
);

CREATE TABLE IF NOT EXISTS backup_jobs (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    actor_user_id VARCHAR(64),
    status VARCHAR(32) NOT NULL,
    storage_key VARCHAR(512),
    checksum VARCHAR(128),
    size_bytes BIGINT,
    error TEXT,
    created_at BIGINT NOT NULL,
    completed_at BIGINT NULL,
    FOREIGN KEY (actor_user_id) REFERENCES users(id) ON DELETE SET NULL
);

CREATE TABLE IF NOT EXISTS ai_usage (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64),
    model VARCHAR(255) NOT NULL,
    request_type VARCHAR(64) NOT NULL,
    input_tokens BIGINT NOT NULL DEFAULT 0,
    output_tokens BIGINT NOT NULL DEFAULT 0,
    cost_micros BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL,
    INDEX idx_ai_usage_created (created_at DESC),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE SET NULL
);
",
        ),
    },
    Migration {
        version: "0013",
        name: "settings_contracts",
        sqlite_sql: r"
ALTER TABLE api_keys ADD COLUMN kind TEXT NOT NULL DEFAULT 'personal';
ALTER TABLE api_keys ADD COLUMN scopes TEXT NOT NULL DEFAULT '';
ALTER TABLE api_keys ADD COLUMN mailbox_ids TEXT;
CREATE INDEX IF NOT EXISTS idx_api_keys_kind ON api_keys(user_id, kind, created_at DESC);

ALTER TABLE auto_replies ADD COLUMN once_per_days INTEGER NOT NULL DEFAULT 4;
ALTER TABLE auto_reply_deliveries ADD COLUMN sender_address TEXT;
ALTER TABLE auto_reply_deliveries ADD COLUMN last_sent_at INTEGER NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX IF NOT EXISTS idx_auto_reply_sender ON auto_reply_deliveries(mailbox_id, sender_address);
",
        postgres_sql: Some(
            r"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS kind TEXT NOT NULL DEFAULT 'personal';
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS scopes TEXT NOT NULL DEFAULT '';
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS mailbox_ids TEXT;
CREATE INDEX IF NOT EXISTS idx_api_keys_kind ON api_keys(user_id, kind, created_at DESC);

ALTER TABLE auto_replies ADD COLUMN IF NOT EXISTS once_per_days INTEGER NOT NULL DEFAULT 4;
ALTER TABLE auto_reply_deliveries ADD COLUMN IF NOT EXISTS sender_address TEXT;
ALTER TABLE auto_reply_deliveries ADD COLUMN IF NOT EXISTS last_sent_at BIGINT NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX IF NOT EXISTS idx_auto_reply_sender ON auto_reply_deliveries(mailbox_id, sender_address);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE api_keys ADD COLUMN kind VARCHAR(32) NOT NULL DEFAULT 'personal';
ALTER TABLE api_keys ADD COLUMN scopes VARCHAR(512) NOT NULL DEFAULT '';
ALTER TABLE api_keys ADD COLUMN mailbox_ids TEXT NULL;
CREATE INDEX idx_api_keys_kind ON api_keys(user_id, kind, created_at DESC);

ALTER TABLE auto_replies ADD COLUMN once_per_days INT NOT NULL DEFAULT 4;
ALTER TABLE auto_reply_deliveries ADD COLUMN sender_address VARCHAR(255) NULL;
ALTER TABLE auto_reply_deliveries ADD COLUMN last_sent_at BIGINT NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX idx_auto_reply_sender ON auto_reply_deliveries(mailbox_id, sender_address);
",
        ),
    },
    Migration {
        version: "0014",
        name: "realtime_notifications",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS realtime_events (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    timestamp INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_realtime_events_mailbox_time ON realtime_events(mailbox_id, timestamp);
",
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS realtime_events (
    id TEXT PRIMARY KEY NOT NULL,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    timestamp BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_realtime_events_mailbox_time ON realtime_events(mailbox_id, timestamp);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS realtime_events (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    event_type VARCHAR(128) NOT NULL,
    payload_json LONGTEXT NOT NULL,
    timestamp BIGINT NOT NULL,
    INDEX idx_realtime_events_mailbox_time (mailbox_id, timestamp),
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);
",
        ),
    },
    Migration {
        version: "0015",
        name: "mailbox_inbox_rules",
        sqlite_sql: r"
ALTER TABLE inbox_rules ADD COLUMN mailbox_id TEXT REFERENCES mailboxes(id) ON DELETE CASCADE;
ALTER TABLE inbox_rules ADD COLUMN match_mode TEXT NOT NULL DEFAULT 'all';
CREATE INDEX IF NOT EXISTS idx_inbox_rules_mailbox ON inbox_rules(mailbox_id, enabled, priority);
",
        postgres_sql: Some(
            r"
ALTER TABLE inbox_rules ADD COLUMN IF NOT EXISTS mailbox_id TEXT REFERENCES mailboxes(id) ON DELETE CASCADE;
ALTER TABLE inbox_rules ADD COLUMN IF NOT EXISTS match_mode TEXT NOT NULL DEFAULT 'all';
CREATE INDEX IF NOT EXISTS idx_inbox_rules_mailbox ON inbox_rules(mailbox_id, enabled, priority);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE inbox_rules ADD COLUMN mailbox_id VARCHAR(64) NULL;
ALTER TABLE inbox_rules ADD COLUMN match_mode VARCHAR(16) NOT NULL DEFAULT 'all';
ALTER TABLE inbox_rules ADD CONSTRAINT fk_inbox_rules_mailbox FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE;
CREATE INDEX idx_inbox_rules_mailbox ON inbox_rules(mailbox_id, enabled, priority);
",
        ),
    },
    Migration {
        version: "0016",
        name: "mailbox_avatar_storage",
        sqlite_sql: r"
ALTER TABLE mailbox_settings ADD COLUMN avatar_key TEXT;
",
        postgres_sql: Some(
            r"
ALTER TABLE mailbox_settings ADD COLUMN IF NOT EXISTS avatar_key TEXT;
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE mailbox_settings ADD COLUMN avatar_key VARCHAR(255) NULL;
",
        ),
    },
    Migration {
        version: "0017",
        name: "chunked_import_jobs",
        sqlite_sql: r"
ALTER TABLE import_jobs ADD COLUMN cursor INTEGER NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN total INTEGER NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN imported INTEGER NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN skipped INTEGER NOT NULL DEFAULT 0;
",
        postgres_sql: Some(
            r"
ALTER TABLE import_jobs ADD COLUMN IF NOT EXISTS cursor BIGINT NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN IF NOT EXISTS total BIGINT NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN IF NOT EXISTS imported BIGINT NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN IF NOT EXISTS skipped BIGINT NOT NULL DEFAULT 0;
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE import_jobs ADD COLUMN cursor BIGINT NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN total BIGINT NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN imported BIGINT NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN skipped BIGINT NOT NULL DEFAULT 0;
",
        ),
    },
    Migration {
        version: "0018",
        name: "import_failure_counts_and_specs",
        sqlite_sql: r"
ALTER TABLE import_jobs ADD COLUMN failed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN spec_json TEXT;
",
        postgres_sql: Some(
            r"
ALTER TABLE import_jobs ADD COLUMN IF NOT EXISTS failed BIGINT NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN IF NOT EXISTS spec_json TEXT;
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE import_jobs ADD COLUMN failed BIGINT NOT NULL DEFAULT 0;
ALTER TABLE import_jobs ADD COLUMN spec_json LONGTEXT NULL;
",
        ),
    },
    Migration {
        version: "0019",
        name: "import_byte_offset",
        sqlite_sql: r"
ALTER TABLE import_jobs ADD COLUMN cursor_bytes INTEGER NOT NULL DEFAULT 0;
",
        postgres_sql: Some(
            r"
ALTER TABLE import_jobs ADD COLUMN IF NOT EXISTS cursor_bytes BIGINT NOT NULL DEFAULT 0;
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE import_jobs ADD COLUMN cursor_bytes BIGINT NOT NULL DEFAULT 0;
",
        ),
    },
    Migration {
        version: "0020",
        name: "admin_account_lifecycle",
        sqlite_sql: r"
ALTER TABLE users ADD COLUMN deleted_at INTEGER;
ALTER TABLE users ADD COLUMN is_primary INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN permissions TEXT;
UPDATE users SET is_primary = 1 WHERE id = (
    SELECT id FROM users WHERE role = 'admin' AND disabled = FALSE AND deleted_at IS NULL ORDER BY created_at ASC, id ASC LIMIT 1
);
",
        postgres_sql: Some(
            r"
ALTER TABLE users ADD COLUMN IF NOT EXISTS deleted_at BIGINT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS is_primary BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE users ADD COLUMN IF NOT EXISTS permissions TEXT;
UPDATE users SET is_primary = TRUE WHERE id = (
    SELECT id FROM users WHERE role = 'admin' AND disabled = FALSE AND deleted_at IS NULL ORDER BY created_at ASC, id ASC LIMIT 1
);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE users ADD COLUMN deleted_at BIGINT NULL;
ALTER TABLE users ADD COLUMN is_primary TINYINT(1) NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN permissions TEXT NULL;
UPDATE users SET is_primary = 1 WHERE id = (
    SELECT id FROM (SELECT id FROM users WHERE role = 'admin' AND disabled = FALSE AND deleted_at IS NULL ORDER BY created_at ASC, id ASC LIMIT 1) AS first_admin
);
",
        ),
    },
    Migration {
        version: "0021",
        name: "routing_rule_order",
        sqlite_sql: r"
ALTER TABLE routing_rules ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS idx_routing_rules_phase_order ON routing_rules(domain_id, phase, priority DESC, created_at ASC);
",
        postgres_sql: Some(
            r"
ALTER TABLE routing_rules ADD COLUMN IF NOT EXISTS created_at BIGINT NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS idx_routing_rules_phase_order ON routing_rules(domain_id, phase, priority DESC, created_at ASC);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE routing_rules ADD COLUMN created_at BIGINT NOT NULL DEFAULT 0;
CREATE INDEX idx_routing_rules_phase_order ON routing_rules(domain_id, phase, priority DESC, created_at ASC);
",
        ),
    },
    Migration {
        version: "0022",
        name: "domain_mail_providers",
        sqlite_sql: r"
ALTER TABLE domains ADD COLUMN sending_provider TEXT NOT NULL DEFAULT 'none';
ALTER TABLE domains ADD COLUMN receiving_provider TEXT NOT NULL DEFAULT 'none';
ALTER TABLE domains ADD COLUMN dns_mode TEXT NOT NULL DEFAULT 'manual';
ALTER TABLE domains ADD COLUMN cf_zone_id TEXT;
ALTER TABLE domains ADD COLUMN status TEXT NOT NULL DEFAULT 'active';

CREATE TABLE domain_provider_state (
    domain_id TEXT NOT NULL REFERENCES domains(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    state_box TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (domain_id, provider)
);

CREATE TABLE outbound_jobs (
    message_id TEXT PRIMARY KEY NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    provider_message_id TEXT,
    next_attempt_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_outbound_jobs_due ON outbound_jobs(status, next_attempt_at);
",
        postgres_sql: Some(
            r"
ALTER TABLE domains ADD COLUMN IF NOT EXISTS sending_provider TEXT NOT NULL DEFAULT 'none';
ALTER TABLE domains ADD COLUMN IF NOT EXISTS receiving_provider TEXT NOT NULL DEFAULT 'none';
ALTER TABLE domains ADD COLUMN IF NOT EXISTS dns_mode TEXT NOT NULL DEFAULT 'manual';
ALTER TABLE domains ADD COLUMN IF NOT EXISTS cf_zone_id TEXT;
ALTER TABLE domains ADD COLUMN IF NOT EXISTS status TEXT NOT NULL DEFAULT 'active';

CREATE TABLE IF NOT EXISTS domain_provider_state (
    domain_id TEXT NOT NULL REFERENCES domains(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    state_box TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (domain_id, provider)
);

CREATE TABLE IF NOT EXISTS outbound_jobs (
    message_id TEXT PRIMARY KEY NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts BIGINT NOT NULL DEFAULT 0,
    last_error TEXT,
    provider_message_id TEXT,
    next_attempt_at BIGINT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_outbound_jobs_due ON outbound_jobs(status, next_attempt_at);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE domains ADD COLUMN sending_provider VARCHAR(32) NOT NULL DEFAULT 'none';
ALTER TABLE domains ADD COLUMN receiving_provider VARCHAR(32) NOT NULL DEFAULT 'none';
ALTER TABLE domains ADD COLUMN dns_mode VARCHAR(32) NOT NULL DEFAULT 'manual';
ALTER TABLE domains ADD COLUMN cf_zone_id VARCHAR(128) NULL;
ALTER TABLE domains ADD COLUMN status VARCHAR(32) NOT NULL DEFAULT 'active';

CREATE TABLE domain_provider_state (
    domain_id VARCHAR(64) NOT NULL,
    provider VARCHAR(32) NOT NULL,
    state_box LONGTEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (domain_id, provider),
    FOREIGN KEY (domain_id) REFERENCES domains(id) ON DELETE CASCADE
);

CREATE TABLE outbound_jobs (
    message_id VARCHAR(64) PRIMARY KEY NOT NULL,
    provider VARCHAR(32) NOT NULL,
    status VARCHAR(32) NOT NULL DEFAULT 'pending',
    attempts BIGINT NOT NULL DEFAULT 0,
    last_error TEXT NULL,
    provider_message_id VARCHAR(255) NULL,
    next_attempt_at BIGINT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE,
    INDEX idx_outbound_jobs_due (status, next_attempt_at)
);
",
        ),
    },
    Migration {
        version: "0023",
        name: "phase_7_auth_flows",
        sqlite_sql: r"
CREATE TABLE invites (
    id TEXT PRIMARY KEY NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    email TEXT,
    created_by TEXT REFERENCES users(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER
);
CREATE INDEX idx_invites_expiry ON invites(expires_at, used_at);

CREATE TABLE password_reset_tokens (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER
);
CREATE INDEX idx_password_reset_user ON password_reset_tokens(user_id, expires_at);

CREATE TABLE login_mfa_challenges (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE auth_step_ups (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    session_hash TEXT NOT NULL,
    verified_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    UNIQUE(user_id, session_hash)
);
CREATE INDEX idx_auth_step_ups_expiry ON auth_step_ups(expires_at);
",
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS invites (id TEXT PRIMARY KEY NOT NULL, token_hash TEXT NOT NULL UNIQUE, email TEXT, created_by TEXT REFERENCES users(id) ON DELETE SET NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT);
CREATE INDEX IF NOT EXISTS idx_invites_expiry ON invites(expires_at, used_at);
CREATE TABLE IF NOT EXISTS password_reset_tokens (id TEXT PRIMARY KEY NOT NULL, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, token_hash TEXT NOT NULL UNIQUE, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT);
CREATE INDEX IF NOT EXISTS idx_password_reset_user ON password_reset_tokens(user_id, expires_at);
CREATE TABLE IF NOT EXISTS login_mfa_challenges (id TEXT PRIMARY KEY NOT NULL, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, token_hash TEXT NOT NULL UNIQUE, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT, attempts BIGINT NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS auth_step_ups (id TEXT PRIMARY KEY NOT NULL, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, session_hash TEXT NOT NULL, verified_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, UNIQUE(user_id, session_hash));
CREATE INDEX IF NOT EXISTS idx_auth_step_ups_expiry ON auth_step_ups(expires_at);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE invites (id VARCHAR(64) PRIMARY KEY NOT NULL, token_hash VARCHAR(64) NOT NULL UNIQUE, email VARCHAR(255), created_by VARCHAR(64) NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT NULL, INDEX idx_invites_expiry (expires_at, used_at), FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL);
CREATE TABLE password_reset_tokens (id VARCHAR(64) PRIMARY KEY NOT NULL, user_id VARCHAR(64) NOT NULL, token_hash VARCHAR(64) NOT NULL UNIQUE, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT NULL, INDEX idx_password_reset_user (user_id, expires_at), FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE);
CREATE TABLE login_mfa_challenges (id VARCHAR(64) PRIMARY KEY NOT NULL, user_id VARCHAR(64) NOT NULL, token_hash VARCHAR(64) NOT NULL UNIQUE, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, used_at BIGINT NULL, attempts BIGINT NOT NULL DEFAULT 0, FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE);
CREATE TABLE auth_step_ups (id VARCHAR(64) PRIMARY KEY NOT NULL, user_id VARCHAR(64) NOT NULL, session_hash VARCHAR(64) NOT NULL, verified_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, UNIQUE KEY uq_auth_step_up_session (user_id, session_hash), INDEX idx_auth_step_ups_expiry (expires_at), FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE);
",
        ),
    },
    Migration {
        version: "0024",
        name: "email_templates",
        sqlite_sql: r"
CREATE TABLE email_templates (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    subject TEXT NOT NULL,
    body_html TEXT NOT NULL DEFAULT '',
    body_text TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(user_id, name)
);
CREATE INDEX idx_email_templates_user ON email_templates(user_id, updated_at DESC);
",
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS email_templates (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    subject TEXT NOT NULL,
    body_html TEXT NOT NULL DEFAULT '',
    body_text TEXT NOT NULL DEFAULT '',
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE(user_id, name)
);
CREATE INDEX IF NOT EXISTS idx_email_templates_user ON email_templates(user_id, updated_at DESC);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE email_templates (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    name VARCHAR(255) NOT NULL,
    subject TEXT NOT NULL,
    body_html LONGTEXT NOT NULL,
    body_text LONGTEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE KEY uq_email_template_name (user_id, name),
    INDEX idx_email_templates_user (user_id, updated_at),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);
",
        ),
    },
    Migration {
        version: "0025",
        name: "reader_tracking_followups_and_draft_inline_attachments",
        sqlite_sql: r"
ALTER TABLE attachments ADD COLUMN content_id TEXT;
CREATE TABLE message_tracking (
    message_id TEXT PRIMARY KEY NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);
CREATE TABLE message_opens (
    id TEXT PRIMARY KEY NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    opened_at INTEGER NOT NULL,
    user_agent TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_message_opens_message_time ON message_opens(message_id, opened_at);
CREATE TABLE follow_ups (
    id TEXT PRIMARY KEY NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL,
    due_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    created_at INTEGER NOT NULL,
    triggered_at INTEGER
);
CREATE INDEX idx_follow_ups_due ON follow_ups(status, due_at);
",
        postgres_sql: Some(
            r"
ALTER TABLE attachments ADD COLUMN IF NOT EXISTS content_id TEXT;
CREATE TABLE IF NOT EXISTS message_tracking (
    message_id TEXT PRIMARY KEY NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS message_opens (
    id TEXT PRIMARY KEY NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    opened_at BIGINT NOT NULL,
    user_agent TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_message_opens_message_time ON message_opens(message_id, opened_at);
CREATE TABLE IF NOT EXISTS follow_ups (
    id TEXT PRIMARY KEY NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL,
    due_at BIGINT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    created_at BIGINT NOT NULL,
    triggered_at BIGINT
);
CREATE INDEX IF NOT EXISTS idx_follow_ups_due ON follow_ups(status, due_at);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE attachments ADD COLUMN content_id VARCHAR(255) NULL;
CREATE TABLE message_tracking (
    message_id VARCHAR(64) PRIMARY KEY NOT NULL,
    token_hash VARCHAR(64) NOT NULL UNIQUE,
    created_at BIGINT NOT NULL,
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE
);
CREATE TABLE message_opens (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    message_id VARCHAR(64) NOT NULL,
    opened_at BIGINT NOT NULL,
    user_agent VARCHAR(255) NOT NULL DEFAULT '',
    INDEX idx_message_opens_message_time (message_id, opened_at),
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE
);
CREATE TABLE follow_ups (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    message_id VARCHAR(64) NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    thread_id VARCHAR(64) NOT NULL,
    due_at BIGINT NOT NULL,
    status VARCHAR(32) NOT NULL DEFAULT 'pending',
    created_at BIGINT NOT NULL,
    triggered_at BIGINT NULL,
    INDEX idx_follow_ups_due (status, due_at),
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE,
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);
",
        ),
    },
    Migration {
        version: "0026",
        name: "contact_blocking_and_activity",
        sqlite_sql: r"
ALTER TABLE contacts ADD COLUMN is_blocked INTEGER NOT NULL DEFAULT 0;
ALTER TABLE contacts ADD COLUMN avatar_key TEXT;
ALTER TABLE contacts ADD COLUMN last_contacted_at INTEGER;
CREATE INDEX IF NOT EXISTS idx_contacts_email ON contacts(user_id, email);
",
        postgres_sql: Some(
            r"
ALTER TABLE contacts ADD COLUMN IF NOT EXISTS is_blocked BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE contacts ADD COLUMN IF NOT EXISTS avatar_key TEXT;
ALTER TABLE contacts ADD COLUMN IF NOT EXISTS last_contacted_at BIGINT;
CREATE INDEX IF NOT EXISTS idx_contacts_email ON contacts(user_id, email);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE contacts ADD COLUMN is_blocked TINYINT(1) NOT NULL DEFAULT 0;
ALTER TABLE contacts ADD COLUMN avatar_key VARCHAR(512) NULL;
ALTER TABLE contacts ADD COLUMN last_contacted_at BIGINT NULL;
CREATE INDEX idx_contacts_email ON contacts(user_id, email);
",
        ),
    },
    Migration {
        version: "0027",
        name: "calendar_event_reminders",
        sqlite_sql: r"
ALTER TABLE calendar_events ADD COLUMN reminder_minutes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE calendar_events ADD COLUMN reminder_sent_at INTEGER;
",
        postgres_sql: Some(
            r"
ALTER TABLE calendar_events ADD COLUMN IF NOT EXISTS reminder_minutes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE calendar_events ADD COLUMN IF NOT EXISTS reminder_sent_at BIGINT;
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE calendar_events ADD COLUMN reminder_minutes INT NOT NULL DEFAULT 0;
ALTER TABLE calendar_events ADD COLUMN reminder_sent_at BIGINT NULL;
",
        ),
    },
    Migration {
        version: "0028",
        name: "web_push_subscriptions",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS push_subscriptions (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    endpoint TEXT NOT NULL,
    endpoint_hash TEXT NOT NULL UNIQUE,
    p256dh TEXT NOT NULL,
    auth_secret TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_push_subscriptions_user ON push_subscriptions(user_id, created_at);
",
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS push_subscriptions (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    endpoint TEXT NOT NULL,
    endpoint_hash CHAR(64) NOT NULL UNIQUE,
    p256dh TEXT NOT NULL,
    auth_secret TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_push_subscriptions_user ON push_subscriptions(user_id, created_at);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS push_subscriptions (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    endpoint TEXT NOT NULL,
    endpoint_hash CHAR(64) NOT NULL UNIQUE,
    p256dh VARCHAR(128) NOT NULL,
    auth_secret TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    INDEX idx_push_subscriptions_user (user_id, created_at),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);
",
        ),
    },
    Migration {
        version: "0029",
        name: "booking_event_types",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS booking_events (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    slug TEXT NOT NULL,
    duration_minutes INTEGER NOT NULL,
    buffer_minutes INTEGER NOT NULL DEFAULT 0,
    availability TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (user_id, slug)
);
CREATE INDEX IF NOT EXISTS idx_booking_events_user_enabled ON booking_events(user_id, enabled);
",
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS booking_events (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    slug TEXT NOT NULL,
    duration_minutes INTEGER NOT NULL,
    buffer_minutes INTEGER NOT NULL DEFAULT 0,
    availability TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (user_id, slug)
);
CREATE INDEX IF NOT EXISTS idx_booking_events_user_enabled ON booking_events(user_id, enabled);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS booking_events (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    title VARCHAR(255) NOT NULL,
    slug VARCHAR(120) NOT NULL,
    duration_minutes INT NOT NULL,
    buffer_minutes INT NOT NULL DEFAULT 0,
    availability TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE KEY uq_booking_events_user_slug (user_id, slug),
    INDEX idx_booking_events_user_enabled (user_id, enabled),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);
",
        ),
    },
    Migration {
        version: "0030",
        name: "persistent_booking_slugs",
        sqlite_sql: r"
ALTER TABLE users ADD COLUMN booking_slug TEXT;
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_booking_slug_unique ON users(booking_slug);
",
        postgres_sql: Some(
            r"
ALTER TABLE users ADD COLUMN booking_slug TEXT;
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_booking_slug_unique ON users(booking_slug);
",
        ),
        mysql_sql: Some(
            r"
ALTER TABLE users ADD COLUMN booking_slug VARCHAR(191) NULL;
CREATE UNIQUE INDEX idx_users_booking_slug_unique ON users(booking_slug);
",
        ),
    },
    Migration {
        version: "0031",
        name: "drive_folders_shares_and_uploads",
        sqlite_sql: r"
CREATE TABLE IF NOT EXISTS drive_folders (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    parent_id TEXT REFERENCES drive_folders(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drive_folders_parent ON drive_folders(user_id, parent_id, name);
ALTER TABLE drive_files ADD COLUMN parent_id TEXT REFERENCES drive_folders(id) ON DELETE SET NULL;
CREATE TABLE IF NOT EXISTS drive_permissions (
    id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    shared_with_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    file_id TEXT NOT NULL REFERENCES drive_files(id) ON DELETE CASCADE,
    permission TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (shared_with_user_id, file_id)
);
CREATE TABLE IF NOT EXISTS drive_public_shares (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    file_id TEXT NOT NULL REFERENCES drive_files(id) ON DELETE CASCADE,
    token_hash CHAR(64) NOT NULL UNIQUE,
    expires_at INTEGER,
    password_hash TEXT,
    download_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS drive_uploads (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    parent_id TEXT REFERENCES drive_folders(id) ON DELETE SET NULL,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    total_size INTEGER NOT NULL,
    part_size INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS drive_upload_parts (
    upload_id TEXT NOT NULL REFERENCES drive_uploads(id) ON DELETE CASCADE,
    part_number INTEGER NOT NULL,
    storage_key TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    uploaded_at INTEGER NOT NULL,
    PRIMARY KEY (upload_id, part_number)
);
",
        postgres_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS drive_folders (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    parent_id TEXT REFERENCES drive_folders(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drive_folders_parent ON drive_folders(user_id, parent_id, name);
ALTER TABLE drive_files ADD COLUMN parent_id TEXT REFERENCES drive_folders(id) ON DELETE SET NULL;
CREATE TABLE IF NOT EXISTS drive_permissions (
    id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    shared_with_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    file_id TEXT NOT NULL REFERENCES drive_files(id) ON DELETE CASCADE,
    permission TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    UNIQUE (shared_with_user_id, file_id)
);
CREATE TABLE IF NOT EXISTS drive_public_shares (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    file_id TEXT NOT NULL REFERENCES drive_files(id) ON DELETE CASCADE,
    token_hash CHAR(64) NOT NULL UNIQUE,
    expires_at BIGINT,
    password_hash TEXT,
    download_count BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS drive_uploads (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    parent_id TEXT REFERENCES drive_folders(id) ON DELETE SET NULL,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    total_size BIGINT NOT NULL,
    part_size BIGINT NOT NULL,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS drive_upload_parts (
    upload_id TEXT NOT NULL REFERENCES drive_uploads(id) ON DELETE CASCADE,
    part_number INTEGER NOT NULL,
    storage_key TEXT NOT NULL,
    size_bytes BIGINT NOT NULL,
    uploaded_at BIGINT NOT NULL,
    PRIMARY KEY (upload_id, part_number)
);
",
        ),
        mysql_sql: Some(
            r"
CREATE TABLE IF NOT EXISTS drive_folders (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    parent_id VARCHAR(64),
    name VARCHAR(255) NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    INDEX idx_drive_folders_parent (user_id, parent_id, name),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (parent_id) REFERENCES drive_folders(id) ON DELETE SET NULL
);
ALTER TABLE drive_files ADD COLUMN parent_id VARCHAR(64) NULL,
    ADD CONSTRAINT fk_drive_files_parent FOREIGN KEY (parent_id) REFERENCES drive_folders(id) ON DELETE SET NULL;
CREATE TABLE IF NOT EXISTS drive_permissions (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    owner_user_id VARCHAR(64) NOT NULL,
    shared_with_user_id VARCHAR(64) NOT NULL,
    file_id VARCHAR(64) NOT NULL,
    permission VARCHAR(8) NOT NULL,
    created_at BIGINT NOT NULL,
    UNIQUE KEY uq_drive_permission_user_file (shared_with_user_id, file_id),
    FOREIGN KEY (owner_user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (shared_with_user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (file_id) REFERENCES drive_files(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS drive_public_shares (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    file_id VARCHAR(64) NOT NULL,
    token_hash CHAR(64) NOT NULL UNIQUE,
    expires_at BIGINT,
    password_hash VARCHAR(255),
    download_count BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (file_id) REFERENCES drive_files(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS drive_uploads (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    parent_id VARCHAR(64),
    filename VARCHAR(255) NOT NULL,
    content_type VARCHAR(128) NOT NULL,
    total_size BIGINT NOT NULL,
    part_size BIGINT NOT NULL,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (parent_id) REFERENCES drive_folders(id) ON DELETE SET NULL
);
CREATE TABLE IF NOT EXISTS drive_upload_parts (
    upload_id VARCHAR(64) NOT NULL,
    part_number INT NOT NULL,
    storage_key VARCHAR(512) NOT NULL,
    size_bytes BIGINT NOT NULL,
    uploaded_at BIGINT NOT NULL,
    PRIMARY KEY (upload_id, part_number),
    FOREIGN KEY (upload_id) REFERENCES drive_uploads(id) ON DELETE CASCADE
);
",
        ),
    },
    Migration {
        version: "0032",
        name: "ai_agent_conversations_and_settings",
        sqlite_sql: r##"
CREATE TABLE IF NOT EXISTS mailbox_agent_settings (
    mailbox_id TEXT PRIMARY KEY NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL DEFAULT 1,
    instructions TEXT NOT NULL DEFAULT '',
    allowed_tools_json TEXT NOT NULL DEFAULT '[]',
    require_approval_send INTEGER NOT NULL DEFAULT 1,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_conversations (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_conversations_user_updated
    ON agent_conversations(user_id, updated_at DESC);
CREATE TABLE IF NOT EXISTS agent_chat_messages (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES agent_conversations(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    tool_trace_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_messages_conversation
    ON agent_chat_messages(conversation_id, created_at);
CREATE TABLE IF NOT EXISTS agent_send_approvals (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    conversation_id TEXT NOT NULL REFERENCES agent_conversations(id) ON DELETE CASCADE,
    request_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    created_at INTEGER NOT NULL,
    decided_at INTEGER
);
CREATE TABLE IF NOT EXISTS agent_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    conversation_id TEXT NOT NULL REFERENCES agent_conversations(id) ON DELETE CASCADE,
    job_type TEXT NOT NULL,
    input_text TEXT NOT NULL,
    status TEXT NOT NULL,
    progress TEXT NOT NULL DEFAULT '',
    result TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_jobs_status ON agent_jobs(status, created_at);
INSERT INTO app_settings (key, value, updated_at)
VALUES ('ai_model_prices', '{"gpt-4o-mini":{"input_per_million_micros":150000,"output_per_million_micros":600000},"claude-3-5-haiku-latest":{"input_per_million_micros":800000,"output_per_million_micros":4000000},"@cf/meta/llama-3.1-8b-instruct":{"input_per_million_micros":100000,"output_per_million_micros":100000}}', 0)
ON CONFLICT(key) DO NOTHING;
 "##,
        postgres_sql: Some(
            r##"
CREATE TABLE IF NOT EXISTS mailbox_agent_settings (
    mailbox_id TEXT PRIMARY KEY NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    instructions TEXT NOT NULL DEFAULT '',
    allowed_tools_json TEXT NOT NULL DEFAULT '[]',
    require_approval_send BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_conversations (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_conversations_user_updated
    ON agent_conversations(user_id, updated_at DESC);
CREATE TABLE IF NOT EXISTS agent_chat_messages (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES agent_conversations(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    tool_trace_json TEXT NOT NULL DEFAULT '[]',
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_messages_conversation
    ON agent_chat_messages(conversation_id, created_at);
CREATE TABLE IF NOT EXISTS agent_send_approvals (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    conversation_id TEXT NOT NULL REFERENCES agent_conversations(id) ON DELETE CASCADE,
    request_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    created_at BIGINT NOT NULL,
    decided_at BIGINT
);
CREATE TABLE IF NOT EXISTS agent_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    conversation_id TEXT NOT NULL REFERENCES agent_conversations(id) ON DELETE CASCADE,
    job_type TEXT NOT NULL,
    input_text TEXT NOT NULL,
    status TEXT NOT NULL,
    progress TEXT NOT NULL DEFAULT '',
    result TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_jobs_status ON agent_jobs(status, created_at);
INSERT INTO app_settings (key, value, updated_at)
VALUES ('ai_model_prices', '{"gpt-4o-mini":{"input_per_million_micros":150000,"output_per_million_micros":600000},"claude-3-5-haiku-latest":{"input_per_million_micros":800000,"output_per_million_micros":4000000},"@cf/meta/llama-3.1-8b-instruct":{"input_per_million_micros":100000,"output_per_million_micros":100000}}', 0)
ON CONFLICT(key) DO NOTHING;
 "##,
        ),
        mysql_sql: Some(
            r##"
CREATE TABLE IF NOT EXISTS mailbox_agent_settings (
    mailbox_id VARCHAR(64) PRIMARY KEY NOT NULL,
    enabled TINYINT(1) NOT NULL DEFAULT 1,
    instructions TEXT NOT NULL,
    allowed_tools_json TEXT NOT NULL,
    require_approval_send TINYINT(1) NOT NULL DEFAULT 1,
    updated_at BIGINT NOT NULL,
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS agent_conversations (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    mailbox_id VARCHAR(64) NOT NULL,
    title VARCHAR(255) NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    INDEX idx_agent_conversations_user_updated (user_id, updated_at),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (mailbox_id) REFERENCES mailboxes(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS agent_chat_messages (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    conversation_id VARCHAR(64) NOT NULL,
    role VARCHAR(32) NOT NULL,
    content LONGTEXT NOT NULL,
    tool_trace_json LONGTEXT NOT NULL,
    created_at BIGINT NOT NULL,
    INDEX idx_agent_messages_conversation (conversation_id, created_at),
    FOREIGN KEY (conversation_id) REFERENCES agent_conversations(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS agent_send_approvals (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    conversation_id VARCHAR(64) NOT NULL,
    request_json LONGTEXT NOT NULL,
    status VARCHAR(32) NOT NULL DEFAULT 'pending',
    created_at BIGINT NOT NULL,
    decided_at BIGINT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (conversation_id) REFERENCES agent_conversations(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS agent_jobs (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    conversation_id VARCHAR(64) NOT NULL,
    job_type VARCHAR(64) NOT NULL,
    input_text TEXT NOT NULL,
    status VARCHAR(32) NOT NULL,
    progress VARCHAR(512) NOT NULL,
    result LONGTEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    INDEX idx_agent_jobs_status (status, created_at),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (conversation_id) REFERENCES agent_conversations(id) ON DELETE CASCADE
);
INSERT IGNORE INTO app_settings (`key`, `value`, updated_at)
VALUES ('ai_model_prices', '{"gpt-4o-mini":{"input_per_million_micros":150000,"output_per_million_micros":600000},"claude-3-5-haiku-latest":{"input_per_million_micros":800000,"output_per_million_micros":4000000},"@cf/meta/llama-3.1-8b-instruct":{"input_per_million_micros":100000,"output_per_million_micros":100000}}', 0);
"##,
        ),
    },
    Migration {
        version: "0033",
        name: "ai_chat_attachments",
        sqlite_sql: r##"
CREATE TABLE IF NOT EXISTS agent_chat_attachments (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    conversation_id TEXT REFERENCES agent_conversations(id) ON DELETE CASCADE,
    message_id TEXT REFERENCES agent_chat_messages(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    storage_key TEXT,
    source_attachment_id TEXT,
    source_message_id TEXT,
    text_content TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_chat_attachments_message
    ON agent_chat_attachments(message_id);
CREATE INDEX IF NOT EXISTS idx_agent_chat_attachments_user_created
    ON agent_chat_attachments(user_id, created_at);
"##,
        postgres_sql: Some(
            r##"
CREATE TABLE IF NOT EXISTS agent_chat_attachments (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    conversation_id TEXT REFERENCES agent_conversations(id) ON DELETE CASCADE,
    message_id TEXT REFERENCES agent_chat_messages(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes BIGINT NOT NULL,
    storage_key TEXT,
    source_attachment_id TEXT,
    source_message_id TEXT,
    text_content TEXT,
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_chat_attachments_message
    ON agent_chat_attachments(message_id);
CREATE INDEX IF NOT EXISTS idx_agent_chat_attachments_user_created
    ON agent_chat_attachments(user_id, created_at);
"##,
        ),
        mysql_sql: Some(
            r##"
CREATE TABLE IF NOT EXISTS agent_chat_attachments (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id VARCHAR(64) NOT NULL,
    conversation_id VARCHAR(64),
    message_id VARCHAR(64),
    kind VARCHAR(32) NOT NULL,
    filename VARCHAR(255) NOT NULL,
    content_type VARCHAR(128) NOT NULL,
    size_bytes BIGINT NOT NULL,
    storage_key VARCHAR(512),
    source_attachment_id VARCHAR(64),
    source_message_id VARCHAR(64),
    text_content LONGTEXT,
    created_at BIGINT NOT NULL,
    INDEX idx_agent_chat_attachments_message (message_id),
    INDEX idx_agent_chat_attachments_user_created (user_id, created_at),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (conversation_id) REFERENCES agent_conversations(id) ON DELETE CASCADE,
    FOREIGN KEY (message_id) REFERENCES agent_chat_messages(id) ON DELETE CASCADE
);
"##,
        ),
    },
];
