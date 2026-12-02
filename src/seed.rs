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

/// Seeds realistic demo data for Contacts, Calendar, and Drive (idempotent, safe to run on startup).
pub async fn seed_workspace_demo_data(db: &dyn Database, store: &dyn ObjectStore) -> Result<()> {
    let now: i64 = 1_764_670_000;

    // Contacts for Alice
    for (id, name, email, phone, org, notes) in [
        (
            "cnt_demo_1",
            "Dana Reyes",
            "dana@partner.test",
            "+1 415-555-0142",
            "Partner Cloud",
            "Primary design partner",
        ),
        (
            "cnt_demo_2",
            "Marcus Lin",
            "marcus@acme.test",
            "+1 415-555-0188",
            "Acme Systems",
            "Infrastructure & WASI lead",
        ),
        (
            "cnt_demo_3",
            "Priya Nair",
            "priya@example.test",
            "+1 650-555-0193",
            "Example Org",
            "Product engineering",
        ),
        (
            "cnt_demo_4",
            "Security Ops",
            "security@example.test",
            "+1 650-555-0100",
            "Example Org",
            "Incident response & passkey rollouts",
        ),
    ] {
        db.execute(
            "INSERT OR IGNORE INTO contacts (id, user_id, full_name, email, phone, organization, notes, created_at, updated_at)
             VALUES (?, 'usr_alice', ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(name),
                SqlValue::from(email),
                SqlValue::from(phone),
                SqlValue::from(org),
                SqlValue::from(notes),
                SqlValue::from(now),
                SqlValue::from(now),
            ],
        )
        .await?;
    }

    // Calendar events for Alice
    for (id, title, loc, desc, start_off, dur) in [
        (
            "evt_demo_1",
            "Q4 Architecture & Wasm Review",
            "Room 4 / Video",
            "Review Cloudflare Workers + WASI bundle budget and latency.",
            3_600_i64,
            3_600_i64,
        ),
        (
            "evt_demo_2",
            "UI/UX Polish & Theme Critique",
            "Design Studio",
            "Walk through Warm Alabaster & Deep Teal light/dark contrast.",
            14_400,
            2_700,
        ),
        (
            "evt_demo_3",
            "Passkey & TOTP Security Rollout",
            "Security Bridge",
            "Verify WebAuthn registration and recovery code UX.",
            86_400,
            3_600,
        ),
        (
            "evt_demo_4",
            "Weekly Engineering Standup",
            "Main Huddle",
            "Quick sync on inbound MIME queues and JMAP tests.",
            172_800,
            1_800,
        ),
    ] {
        let uid = format!("{id}@example.test");
        db.execute(
            "INSERT OR IGNORE INTO calendar_events (id, user_id, uid, title, location, description, starts_at, ends_at, all_day, created_at, updated_at)
             VALUES (?, 'usr_alice', ?, ?, ?, ?, ?, ?, 0, ?, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(uid.as_str()),
                SqlValue::from(title),
                SqlValue::from(loc),
                SqlValue::from(desc),
                SqlValue::from(now + start_off),
                SqlValue::from(now + start_off + dur),
                SqlValue::from(now),
                SqlValue::from(now),
            ],
        )
        .await?;
    }

    // Drive files for Alice (text/markdown, CSV, JSON, and a valid 1x1 teal PNG for Lightbox preview)
    const TEAL_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0x18,
        0xA6, 0x68, 0x00, 0x00, 0x00, 0x82, 0x00, 0x81, 0x9E, 0x9F, 0x4E, 0x57, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let drive_samples: [(&str, &str, &str, &[u8]); 4] = [
        (
            "drv_demo_1",
            "release-notes.md",
            "text/markdown; charset=utf-8",
            b"# mail-gol v0.1 Release Notes\n\n- Pure-Rust WebAssembly webmail on gol\n- Warm Alabaster & Deep Teal Light/Dark theme\n- Cmd+K Account Switcher & Cmd+F / Cmd+Shift+F Search\n- Privacy-first opt-in remote images & Lightbox previews\n",
        ),
        (
            "drv_demo_2",
            "q4-budget.csv",
            "text/csv; charset=utf-8",
            b"Category,Owner,Q4_Budget_USD,Status\nCloudflare Workers,Alice,120,Approved\nObject Storage (R2),Marcus,45,Approved\nResend Outbound,Priya,80,Pending\nSecurity Audits,Security Ops,400,Approved\n",
        ),
        (
            "drv_demo_3",
            "runtime-config.json",
            "application/json",
            b"{\n  \"app\": \"mail-gol\",\n  \"runtime\": [\"serve\", \"workers\", \"wasip2\"],\n  \"privacy\": { \"blockRemoteImages\": true, \"inlineSafeMimeOnly\": true }\n}\n",
        ),
        ("drv_demo_4", "brand-swatch.png", "image/png", TEAL_PNG),
    ];

    for (id, filename, content_type, data) in drive_samples {
        let key = format!("drive/usr_alice/{id}/{filename}");
        if store.get(&key).await?.is_none() {
            store
                .put(&key, Bytes::copy_from_slice(data), Some(content_type))
                .await?;
        }
        db.execute(
            "INSERT OR IGNORE INTO drive_files (id, user_id, filename, content_type, size_bytes, storage_key, created_at)
             VALUES (?, 'usr_alice', ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(filename),
                SqlValue::from(content_type),
                SqlValue::from(data.len() as i64),
                SqlValue::from(key.as_str()),
                SqlValue::from(now),
            ],
        )
        .await?;
    }

    Ok(())
}
