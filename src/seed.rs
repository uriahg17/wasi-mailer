//! Deterministic Milestone A demo fixtures for local development and feature tests.

use bytes::Bytes;
use gol::auth::password::{PASSKEY_ONLY_SENTINEL, hash_password};
use gol::db::{Database, SqlValue};
use gol::error::Result;
use gol::storage::ObjectStore;

/// Demo admin email seeded by [`seed_demo_data`].
pub const DEMO_ALICE_EMAIL: &str = "alice@example.test";
/// Demo member email seeded by [`seed_demo_data`].
pub const DEMO_BOB_EMAIL: &str = "bob@example.test";
/// Demo passkey-only email seeded by [`seed_demo_data`].
pub const DEMO_PASSKEY_EMAIL: &str = "passkey@example.test";
/// Demo password shared by Alice and Bob in local fixtures.
pub const DEMO_PASSWORD: &str = "demo-password-123";

/// Idempotently seeds demo domain, users, personal/shared mailboxes, folders, messages, and an attachment.
pub async fn seed_demo_data(db: &dyn Database, store: &dyn ObjectStore) -> Result<()> {
    let existing = db
        .query_one("SELECT id FROM domains WHERE id = 'dom_demo'", &[])
        .await?;
    if existing.is_some() {
        return Ok(());
    }

    let now: i64 = 1_764_670_000;
    let pw_hash = hash_password(DEMO_PASSWORD, 4)?;

    db.execute(
        "INSERT INTO domains (id, name, created_at) VALUES ('dom_demo', 'example.test', ?)",
        &[SqlValue::from(now)],
    )
    .await?;

    // Users: Alice (admin), Bob (member), Passkey User (passwordless sentinel)
    for (id, email, name, hash, role) in [
        (
            "usr_alice",
            DEMO_ALICE_EMAIL,
            "Alice Chen",
            pw_hash.as_str(),
            "admin",
        ),
        (
            "usr_bob",
            DEMO_BOB_EMAIL,
            "Bob Rivera",
            pw_hash.as_str(),
            "member",
        ),
        (
            "usr_passkey",
            DEMO_PASSKEY_EMAIL,
            "Passkey Only",
            PASSKEY_ONLY_SENTINEL,
            "member",
        ),
    ] {
        db.execute(
            "INSERT INTO users (id, email, display_name, password_hash, role, disabled, created_at)
             VALUES (?, ?, ?, ?, ?, 0, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(email),
                SqlValue::from(name),
                SqlValue::from(hash),
                SqlValue::from(role),
                SqlValue::from(now),
            ],
        )
        .await?;
    }

    // Mailboxes: Alice personal, Bob personal, Team shared
    for (id, addr, name, shared) in [
        ("mb_alice", DEMO_ALICE_EMAIL, "Alice Chen", false),
        ("mb_bob", DEMO_BOB_EMAIL, "Bob Rivera", false),
        ("mb_team", "team@example.test", "Team Shared", true),
    ] {
        db.execute(
            "INSERT INTO mailboxes (id, domain_id, address, display_name, is_shared, created_at)
             VALUES (?, 'dom_demo', ?, ?, ?, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(addr),
                SqlValue::from(name),
                SqlValue::from(shared),
                SqlValue::from(now),
            ],
        )
        .await?;
    }

    // Memberships
    for (mb, usr, perm) in [
        ("mb_alice", "usr_alice", "full_access"),
        ("mb_bob", "usr_bob", "full_access"),
        ("mb_team", "usr_alice", "full_access"),
        ("mb_team", "usr_bob", "read_only"),
    ] {
        db.execute(
            "INSERT INTO mailbox_members (mailbox_id, user_id, permission, created_at)
             VALUES (?, ?, ?, ?)",
            &[
                SqlValue::from(mb),
                SqlValue::from(usr),
                SqlValue::from(perm),
                SqlValue::from(now),
            ],
        )
        .await?;
    }

    // Folders for each mailbox
    for mb in ["mb_alice", "mb_bob", "mb_team"] {
        for (idx, (slug, name)) in [
            ("inbox", "Inbox"),
            ("sent", "Sent"),
            ("drafts", "Drafts"),
            ("archive", "Archive"),
            ("trash", "Trash"),
        ]
        .iter()
        .enumerate()
        {
            let fid = format!("fld_{mb}_{slug}");
            db.execute(
                "INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order)
                 VALUES (?, ?, ?, ?, ?, ?)",
                &[
                    SqlValue::from(fid),
                    SqlValue::from(mb),
                    SqlValue::from(*slug),
                    SqlValue::from(*name),
                    SqlValue::from(*slug),
                    SqlValue::from(idx as i64),
                ],
            )
            .await?;
        }
    }

    // Messages:
    // 1. Private message in Alice's inbox with XSS + tracking pixel + attachment
    db.execute(
        "INSERT INTO messages
            (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
             recipient_addresses, subject, snippet, body_text, body_html, is_read, is_starred, received_at)
         VALUES
            ('msg_alice_1', 'mb_alice', 'fld_mb_alice_inbox', 'thr_1', '<m1@example.test>',
             'Security Audit', 'audit@partner.test', 'alice@example.test',
             'Q4 Architecture Notes (with attachment)',
             'Attached is the architecture checklist for Milestone A.',
             'Attached is the architecture checklist for Milestone A.',
             '<p>Attached is the <strong>architecture checklist</strong>.</p><script>alert(1)</script><img src=\"https://tracker.evil/pixel.gif\" width=\"1\" height=\"1\"><a href=\"https://example.org\">Spec</a>',
             0, 1, ?)",
        &[SqlValue::from(now + 100)],
    )
    .await?;

    // 2. Shared team message accessible to both Alice and Bob
    db.execute(
        "INSERT INTO messages
            (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
             recipient_addresses, subject, snippet, body_text, body_html, is_read, is_starred, received_at)
         VALUES
            ('msg_team_1', 'mb_team', 'fld_mb_team_inbox', 'thr_2', '<m2@example.test>',
             'Ops Bot', 'ops@example.test', 'team@example.test',
             'Weekly deployment digest',
             'All Wasm workers are healthy on local emulation.',
             'All Wasm workers are healthy on local emulation.',
             '<p>All <em>Wasm workers</em> are healthy on local emulation.</p>',
             0, 0, ?)",
        &[SqlValue::from(now + 200)],
    )
    .await?;

    // 3. Read message in Alice's archive
    db.execute(
        "INSERT INTO messages
            (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name, sender_address,
             recipient_addresses, subject, snippet, body_text, body_html, is_read, is_starred, received_at)
         VALUES
            ('msg_alice_2', 'mb_alice', 'fld_mb_alice_archive', 'thr_3', '<m3@example.test>',
             'Alice Chen', 'alice@example.test', 'alice@example.test',
             'Welcome to mail-gol',
             'Clean-room Rust WebAssembly webmail.',
             'Clean-room Rust WebAssembly webmail.',
             NULL,
             1, 0, ?)",
        &[SqlValue::from(now + 50)],
    )
    .await?;

    // Sample attachment in Alice's private message
    let att_bytes =
        Bytes::from_static(b"mail-gol Milestone A checklist\n- D1/SQLite\n- R2/FS\n- ammonia\n");
    let storage_key = "attachments/mb_alice/msg_alice_1/checklist.txt";
    store
        .put(
            storage_key,
            att_bytes.clone(),
            Some("text/plain; charset=utf-8"),
        )
        .await?;

    db.execute(
        "INSERT INTO attachments
            (id, message_id, mailbox_id, filename, content_type, size_bytes, storage_key, created_at)
         VALUES
            ('att_alice_1', 'msg_alice_1', 'mb_alice', 'checklist.txt', 'text/plain; charset=utf-8', ?, ?, ?)",
        &[
            SqlValue::from(att_bytes.len() as i64),
            SqlValue::from(storage_key),
            SqlValue::from(now + 100),
        ],
    )
    .await?;

    Ok(())
}
