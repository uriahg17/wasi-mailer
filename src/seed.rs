//! Demo fixtures for local development and feature tests.

use bytes::Bytes;
use wasi_forge::auth::password::{PASSKEY_ONLY_SENTINEL, hash_password};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::error::Result;
use wasi_forge::seed::Seeder;
use wasi_forge::storage::ObjectStore;

/// Demo admin email seeded by [`seed_demo_data`].
pub const DEMO_ALICE_EMAIL: &str = "alice@example.test";
/// Demo member email seeded by [`seed_demo_data`].
pub const DEMO_BOB_EMAIL: &str = "bob@example.test";
/// Demo passkey-only email seeded by [`seed_demo_data`].
pub const DEMO_PASSKEY_EMAIL: &str = "passkey@example.test";
/// Demo password shared by Alice and Bob in local fixtures.
pub const DEMO_PASSWORD: &str = "demo-password-123";

/// Seeds the complete local demo workspace.
pub struct DemoSeeder;

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl Seeder for DemoSeeder {
    fn name(&self) -> &'static str {
        "demo"
    }

    async fn run(&self, db: &dyn Database, store: &dyn ObjectStore) -> Result<()> {
        seed_demo_data(db, store).await?;
        seed_workspace_demo_data(db, store).await
    }
}

/// Idempotently seeds demo domain, users, personal/shared mailboxes, folders, messages, and an attachment.
pub async fn seed_demo_data(db: &dyn Database, store: &dyn ObjectStore) -> Result<()> {
    let existing = db
        .query_one("SELECT id FROM domains WHERE id = 'dom_demo'", &[])
        .await?;
    if existing.is_some() {
        return seed_mail_view_demo_data(db, store).await;
    }

    let now: i64 = 1_764_670_000;
    let pw_hash = hash_password(DEMO_PASSWORD, 4)?;

    db.execute(
        "INSERT INTO domains (id, name, sending_provider, receiving_provider, created_at)
         VALUES ('dom_demo', 'example.test', 'memory', 'memory', ?)",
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
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(email),
                SqlValue::from(name),
                SqlValue::from(hash),
                SqlValue::from(role),
                SqlValue::from(false),
                SqlValue::from(now),
            ],
        )
        .await?;
    }
    db.execute(
        "UPDATE users SET is_primary = TRUE WHERE id = 'usr_alice'",
        &[],
    )
    .await?;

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
    for mb in ["mb_alice", "mb_bob", "mb_team"] {
        crate::repo::ensure_system_folders(db, mb).await?;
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
             'Welcome to WASI Mailer',
             'Clean-room Rust WebAssembly webmail.',
             'Clean-room Rust WebAssembly webmail.',
             NULL,
             1, 0, ?)",
        &[SqlValue::from(now + 50)],
    )
    .await?;

    // Sample attachment in Alice's private message
    let att_bytes =
        Bytes::from_static(b"WASI Mailer Milestone A checklist\n- D1/SQLite\n- R2/FS\n- ammonia\n");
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

    seed_mail_view_demo_data(db, store).await
}

async fn seed_mail_view_demo_data(db: &dyn Database, store: &dyn ObjectStore) -> Result<()> {
    let now = if std::env::var_os("WASI_MAILER_REALISTIC_SEED").is_some() {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| {
                i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
            })
    } else {
        1_764_670_000
    };
    for mailbox_id in ["mb_alice", "mb_bob", "mb_team"] {
        crate::repo::ensure_system_folders(db, mailbox_id).await?;
    }

    let receipts = db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND slug = 'receipts'",
            &[],
        )
        .await?;
    if receipts.is_none() {
        db.execute(
            "INSERT INTO folders (id, mailbox_id, slug, name, system_role, sort_order, color)
             VALUES ('fld_mb_alice_receipts', 'mb_alice', 'receipts', 'Receipts', NULL, 100, '#22c55e')",
            &[],
        )
        .await?;
    } else {
        db.execute(
            "UPDATE folders SET color = '#22c55e' WHERE mailbox_id = 'mb_alice' AND slug = 'receipts'",
            &[],
        )
        .await?;
    }

    let inbox = db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND system_role = 'inbox'",
            &[],
        )
        .await?
        .ok_or_else(|| {
            wasi_forge::error::ForgeError::Internal("Alice inbox folder missing".to_owned())
        })?
        .text("id")?;
    let spam = db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND system_role = 'spam'",
            &[],
        )
        .await?
        .ok_or_else(|| {
            wasi_forge::error::ForgeError::Internal("Alice spam folder missing".to_owned())
        })?
        .text("id")?;
    let receipts = db
        .query_one(
            "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND slug = 'receipts'",
            &[],
        )
        .await?
        .ok_or_else(|| {
            wasi_forge::error::ForgeError::Internal("Alice Receipts folder missing".to_owned())
        })?
        .text("id")?;

    for (id, folder_id, subject, body, auth, raw_key, received_at, snoozed_until) in [
        (
            "msg_alice_spam_1",
            spam.as_str(),
            "Special offer waiting",
            "An unsolicited offer.",
            r#"{"spf":"fail","dkim":"none","dmarc":"fail"}"#,
            Some("seed/original/msg_alice_spam_1.eml"),
            now + 40,
            None,
        ),
        (
            "msg_alice_spam_2",
            spam.as_str(),
            "Account verification required",
            "Verify your account immediately.",
            r#"{"spf":"pass","dkim":"pass","dmarc":"fail"}"#,
            None,
            now + 30,
            None,
        ),
        (
            "msg_alice_snoozed",
            inbox.as_str(),
            "Follow up tomorrow",
            "A snoozed message for the demo.",
            r#"{"spf":"pass","dkim":"pass","dmarc":"pass"}"#,
            None,
            now + 20,
            Some(now + 86_400),
        ),
        (
            "msg_alice_receipt",
            receipts.as_str(),
            "Receipt for your order",
            "Your purchase receipt is attached.",
            r#"{"spf":"pass","dkim":"pass","dmarc":"pass"}"#,
            None,
            now + 10,
            None,
        ),
    ] {
        if db
            .query_one(
                "SELECT id FROM messages WHERE id = ?",
                &[SqlValue::from(id)],
            )
            .await?
            .is_some()
        {
            continue;
        }
        if let Some(raw_key) = raw_key {
            store
                .put(
                    raw_key,
                    Bytes::from_static(
                        b"From: Bulk Offers <offers@spam.test>\r\nTo: alice@example.test\r\nSubject: Special offer waiting\r\nX-Spam-Flag: YES\r\n\r\nAn unsolicited offer.\r\n",
                    ),
                    Some("message/rfc822"),
                )
                .await?;
        }
        db.execute(
            "INSERT INTO messages
                (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name,
                 sender_address, recipient_addresses, subject, snippet, body_text,
                 body_html, is_read, is_starred, snoozed_until, trashed_at,
                 spam_score, auth_results, raw_storage_key, received_at)
             VALUES (?, 'mb_alice', ?, ?, ?, ?, ?, 'alice@example.test', ?, ?, ?, NULL,
                     0, 0, ?, NULL, NULL, ?, ?, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(folder_id),
                SqlValue::from(format!("thread_{id}")),
                SqlValue::from(format!("<{id}@example.test>")),
                SqlValue::from("Demo Sender"),
                SqlValue::from("demo@sender.test"),
                SqlValue::from(subject),
                SqlValue::from(body),
                SqlValue::from(body),
                SqlValue::from(snoozed_until),
                SqlValue::from(auth),
                SqlValue::from(raw_key),
                SqlValue::from(received_at),
            ],
        )
        .await?;
    }
    if std::env::var_os("WASI_MAILER_REALISTIC_SEED").is_some() {
        for (id, sender, subject, thread, read) in [
            (
                "msg_seed_01",
                "dana@partner.test",
                "Design review notes",
                "thread_design",
                false,
            ),
            (
                "msg_seed_02",
                "dana@partner.test",
                "Re: Design review notes",
                "thread_design",
                false,
            ),
            (
                "msg_seed_03",
                "marcus@acme.test",
                "WASI release checklist",
                "thread_wasi",
                false,
            ),
            (
                "msg_seed_04",
                "marcus@acme.test",
                "Re: WASI release checklist",
                "thread_wasi",
                true,
            ),
            (
                "msg_seed_05",
                "priya@example.test",
                "Sprint planning agenda",
                "thread_sprint",
                false,
            ),
            (
                "msg_seed_06",
                "priya@example.test",
                "Re: Sprint planning agenda",
                "thread_sprint",
                true,
            ),
            (
                "msg_seed_07",
                "billing@cloudhost.test",
                "Your CloudHost invoice",
                "thread_invoice",
                false,
            ),
            (
                "msg_seed_08",
                "billing@cloudhost.test",
                "Payment receipt",
                "thread_receipts",
                true,
            ),
            (
                "msg_seed_09",
                "security@partner.test",
                "Quarterly security review",
                "thread_security",
                false,
            ),
            (
                "msg_seed_10",
                "security@partner.test",
                "Re: Quarterly security review",
                "thread_security",
                false,
            ),
            (
                "msg_seed_11",
                "news@rustweekly.test",
                "Rust Weekly: async runtimes",
                "thread_news",
                true,
            ),
            (
                "msg_seed_12",
                "ops@example.test",
                "Service health report",
                "thread_ops",
                false,
            ),
            (
                "msg_seed_13",
                "ops@example.test",
                "Re: Service health report",
                "thread_ops",
                true,
            ),
            (
                "msg_seed_14",
                "events@community.test",
                "Rust meetup next week",
                "thread_meetup",
                false,
            ),
        ] {
            db.execute(
                "INSERT OR IGNORE INTO messages
                (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name,
                 sender_address, recipient_addresses, subject, snippet, body_text,
                 is_read, is_starred, received_at)
             VALUES (?, 'mb_alice', ?, ?, ?, ?, ?, 'alice@example.test', ?, ?, ?, ?, 0, ?)",
                &[
                    SqlValue::from(id),
                    SqlValue::from(inbox.as_str()),
                    SqlValue::from(thread),
                    SqlValue::from(format!("<{id}@example.test>")),
                    SqlValue::from(sender.split('@').next().unwrap_or("Sender")),
                    SqlValue::from(sender),
                    SqlValue::from(subject),
                    SqlValue::from(format!("A note from {sender} about {subject}.")),
                    SqlValue::from(format!("Hello Alice, here are the details for {subject}.")),
                    SqlValue::from(read),
                    SqlValue::from(now - 86_400 + i64::from(id.as_bytes()[9])),
                ],
            )
            .await?;
        }
        let sent = db
            .query_one(
                "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND slug = 'sent'",
                &[],
            )
            .await?
            .ok_or_else(|| {
                wasi_forge::error::ForgeError::Internal("Alice Sent folder missing".to_owned())
            })?
            .text("id")?;
        let drafts = db
            .query_one(
                "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND slug = 'drafts'",
                &[],
            )
            .await?
            .ok_or_else(|| {
                wasi_forge::error::ForgeError::Internal("Alice Drafts folder missing".to_owned())
            })?
            .text("id")?;
        let scheduled = db
            .query_one(
                "SELECT id FROM folders WHERE mailbox_id = 'mb_alice' AND slug = 'scheduled'",
                &[],
            )
            .await?
            .ok_or_else(|| {
                wasi_forge::error::ForgeError::Internal("Alice Scheduled folder missing".to_owned())
            })?
            .text("id")?;
        for (id, folder, sender, recipient, subject, body) in [
            (
                "msg_seed_draft_1",
                drafts.as_str(),
                "alice@example.test",
                "dana@partner.test",
                "Design handoff",
                "Sharing the updated mockups shortly.",
            ),
            (
                "msg_seed_draft_2",
                drafts.as_str(),
                "alice@example.test",
                "marcus@acme.test",
                "Runtime notes",
                "A few follow-up notes for the release.",
            ),
            (
                "msg_seed_scheduled",
                scheduled.as_str(),
                "alice@example.test",
                "team@example.test",
                "Monday project update",
                "The latest project status and next steps.",
            ),
            (
                "msg_seed_sent_1",
                sent.as_str(),
                "alice@example.test",
                "dana@partner.test",
                "Re: Design review",
                "Thanks for the thoughtful feedback.",
            ),
            (
                "msg_seed_sent_2",
                sent.as_str(),
                "alice@example.test",
                "priya@example.test",
                "Sprint recap",
                "Here are the action items from today.",
            ),
        ] {
            db.execute(
            "INSERT OR IGNORE INTO messages
                (id, mailbox_id, folder_id, thread_id, rfc_message_id, sender_name,
                 sender_address, recipient_addresses, subject, snippet, body_text, is_read, received_at)
             VALUES (?, 'mb_alice', ?, ?, ?, 'Alice Chen', ?, ?, ?, ?, ?, 1, ?)",
            &[
                SqlValue::from(id),
                SqlValue::from(folder),
                SqlValue::from(format!("thread_{id}")),
                SqlValue::from(format!("<{id}@example.test>")),
                SqlValue::from(sender),
                SqlValue::from(recipient),
                SqlValue::from(subject),
                SqlValue::from(body),
                SqlValue::from(body),
                SqlValue::from(now + 200),
            ],
        )
        .await?;
        }
        for (id, token_hash) in [
            ("msg_seed_sent_1", "seed-tracking-1"),
            ("msg_seed_sent_2", "seed-tracking-2"),
        ] {
            db.execute(
            "INSERT OR IGNORE INTO message_tracking (message_id, token_hash, created_at) VALUES (?, ?, ?)",
            &[SqlValue::from(id), SqlValue::from(token_hash), SqlValue::from(now)],
        )
        .await?;
        }
    }
    db.execute(
        "UPDATE messages SET auth_results = ?
         WHERE id IN ('msg_alice_1', 'msg_alice_2')",
        &[SqlValue::from(
            r#"{"spf":"pass","dkim":"pass","dmarc":"pass"}"#,
        )],
    )
    .await?;
    db.execute(
        "UPDATE messages SET is_read = 1 WHERE id = 'msg_alice_snoozed'",
        &[],
    )
    .await?;
    Ok(())
}

/// Seeds realistic demo data for Contacts, Calendar, and Drive (idempotent, safe to run on startup).
pub async fn seed_workspace_demo_data(db: &dyn Database, store: &dyn ObjectStore) -> Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
        });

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
    if let Some(contact) = db
        .query_one(
            "SELECT avatar_key FROM contacts WHERE id = 'cnt_demo_1' AND user_id = 'usr_alice'",
            &[],
        )
        .await?
        && let Some(key) = contact.opt_text("avatar_key")?
    {
        let _ = store.delete(&key).await;
    }
    db.execute(
        "UPDATE contacts SET avatar_key = NULL WHERE id = 'cnt_demo_1' AND user_id = 'usr_alice'",
        &[],
    )
    .await?;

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

    // Drive files for Alice (text/markdown, CSV, JSON, and a valid 64x64 deep-teal PNG for Lightbox preview)
    const TEAL_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x40, 0x08, 0x02, 0x00, 0x00, 0x00, 0x25,
        0x0B, 0xE6, 0x89, 0x00, 0x00, 0x01, 0x8D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0xD5, 0xCF,
        0x87, 0x51, 0x02, 0x61, 0x14, 0x00, 0xE1, 0xD7, 0x80, 0x09, 0xF4, 0xE0, 0x80, 0xBB, 0x12,
        0xCD, 0x01, 0x90, 0x8C, 0x82, 0x92, 0xA3, 0x18, 0x11, 0xAC, 0xD4, 0xF7, 0x87, 0x63, 0x68,
        0x61, 0x67, 0xB6, 0x80, 0x6F, 0xE5, 0xE0, 0xFE, 0xDC, 0xF7, 0xA0, 0x5D, 0x98, 0x8A, 0xDA,
        0xE5, 0xA1, 0x56, 0xD2, 0xAE, 0x4C, 0x65, 0xED, 0x5A, 0x3B, 0x7A, 0xD4, 0x6E, 0x4C, 0x15,
        0x5B, 0xF5, 0x56, 0x3B, 0xD6, 0x6A, 0x77, 0xBE, 0xFA, 0xBD, 0xEB, 0xA4, 0xF1, 0xE0, 0x6B,
        0x16, 0x7D, 0xAD, 0x62, 0xAA, 0x55, 0x4A, 0xB5, 0x5D, 0xE5, 0xD4, 0x93, 0xEB, 0x31, 0xFD,
        0xEC, 0xAA, 0xA4, 0x3B, 0xAE, 0x6A, 0xBA, 0x5B, 0x3D, 0x75, 0xBD, 0xD4, 0x7C, 0xAF, 0x75,
        0xED, 0xAC, 0xA7, 0x35, 0x4C, 0x7D, 0xAD, 0x69, 0x1A, 0x34, 0x05, 0xAD, 0x0F, 0x06, 0x2D,
        0x41, 0xEB, 0xED, 0x00, 0x59, 0x1F, 0x0C, 0xCD, 0x00, 0x58, 0x9F, 0x0C, 0x60, 0xF5, 0xC1,
        0xB0, 0x2D, 0x68, 0x7D, 0x30, 0x32, 0x03, 0x60, 0xBD, 0x19, 0x40, 0xEB, 0x83, 0xD1, 0x93,
        0xA0, 0xF5, 0x99, 0xB1, 0x19, 0x00, 0xEB, 0x93, 0x01, 0xAC, 0x3E, 0x33, 0x79, 0x16, 0xB4,
        0xDE, 0x0D, 0x80, 0xF5, 0x7E, 0x80, 0xAB, 0xCF, 0x4C, 0x3B, 0x82, 0xD6, 0xBB, 0x01, 0xB0,
        0x3E, 0xEB, 0x07, 0xB0, 0xFA, 0xEC, 0xAC, 0x2B, 0x68, 0x7D, 0x32, 0x80, 0xD5, 0xDB, 0x01,
        0xB2, 0x3E, 0x3B, 0xB7, 0x03, 0x5C, 0x7D, 0x76, 0xFE, 0x22, 0x68, 0xBD, 0x1D, 0x20, 0xEB,
        0xC3, 0xC5, 0x6E, 0x80, 0xA9, 0x0F, 0x17, 0xAF, 0x82, 0xD6, 0xDB, 0x01, 0xB2, 0x3E, 0x5C,
        0x26, 0x03, 0x50, 0x7D, 0xB8, 0xEC, 0x09, 0x5A, 0x6F, 0x06, 0xD0, 0xFA, 0xF0, 0x6D, 0x37,
        0xC0, 0xD4, 0xE7, 0xDE, 0xFA, 0x82, 0xD6, 0xE7, 0x56, 0x3A, 0x40, 0xD6, 0xEF, 0x0D, 0x30,
        0xF5, 0xB9, 0xD5, 0x40, 0xD0, 0xFA, 0xDC, 0xBB, 0x0E, 0x90, 0xF5, 0x66, 0x00, 0xAD, 0xB7,
        0x03, 0x64, 0x7D, 0xFE, 0x63, 0x28, 0x68, 0xBD, 0x1B, 0x00, 0xEB, 0xED, 0x00, 0x59, 0x9F,
        0xFF, 0x1C, 0x09, 0x5A, 0xEF, 0x06, 0xC0, 0x7A, 0x33, 0x80, 0xD6, 0xE7, 0xBF, 0xC6, 0x82,
        0xD6, 0x17, 0xEC, 0x00, 0x58, 0x6F, 0x07, 0xC8, 0xFA, 0xC2, 0xF7, 0x44, 0xD0, 0x7A, 0x37,
        0x00, 0xD6, 0x17, 0x7E, 0x74, 0x80, 0xAC, 0x2F, 0xFC, 0x4C, 0x05, 0xAD, 0x4F, 0x06, 0xB0,
        0xFA, 0x68, 0xAD, 0x03, 0x64, 0xFD, 0xDE, 0x00, 0x53, 0x1F, 0xAD, 0x67, 0x82, 0xD6, 0x47,
        0xBF, 0x3A, 0x40, 0xD6, 0xFB, 0x01, 0xAE, 0x3E, 0xFA, 0x9D, 0x0B, 0x5A, 0x1F, 0x6D, 0xCC,
        0x00, 0x58, 0x1F, 0xFB, 0x01, 0xAC, 0x3E, 0xDE, 0x2C, 0x04, 0xAD, 0x8F, 0xB7, 0x66, 0x00,
        0xAC, 0x4F, 0x06, 0xB0, 0xFA, 0x78, 0xBB, 0x14, 0xB4, 0x3E, 0xFE, 0x5B, 0xFE, 0x03, 0xC3,
        0x8B, 0x24, 0xD1, 0xCA, 0x53, 0x1D, 0xED, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
        0xAE, 0x42, 0x60, 0x82,
    ];
    let drive_samples: [(&str, &str, &str, &[u8]); 4] = [
        (
            "drv_demo_1",
            "release-notes.md",
            "text/markdown; charset=utf-8",
            b"# WASI Mailer v0.1 Release Notes\n\n- Pure-Rust WebAssembly webmail on wasi-forge\n- Warm Alabaster & Deep Teal Light/Dark theme\n- Cmd+K Account Switcher & Cmd+F / Cmd+Shift+F Search\n- Privacy-first opt-in remote images & Lightbox previews\n",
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
            b"{\n  \"app\": \"wasi-mailer\",\n  \"runtime\": [\"serve\", \"workers\", \"wasip2\"],\n  \"privacy\": { \"blockRemoteImages\": true, \"inlineSafeMimeOnly\": true }\n}\n",
        ),
        ("drv_demo_4", "brand-swatch.png", "image/png", TEAL_PNG),
    ];

    for (id, filename, content_type, data) in drive_samples {
        let key = format!("drive/usr_alice/{id}/{filename}");
        let needs_put = match store.get(&key).await? {
            Some(existing) => existing.bytes.len() != data.len(),
            None => true,
        };
        if needs_put {
            store
                .put(&key, Bytes::copy_from_slice(data), Some(content_type))
                .await?;
            let _ = db
                .execute(
                    "UPDATE drive_files SET size_bytes = ? WHERE id = ?",
                    &[SqlValue::from(data.len() as i64), SqlValue::from(id)],
                )
                .await;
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

    for (id, name) in [
        ("drv_folder_projects", "Projects"),
        ("drv_folder_finance", "Finance"),
        ("drv_folder_brand", "Brand assets"),
    ] {
        db.execute(
            "INSERT OR IGNORE INTO drive_folders (id, user_id, name, created_at, updated_at) VALUES (?, 'usr_alice', ?, ?, ?)",
            &[SqlValue::from(id), SqlValue::from(name), SqlValue::from(now), SqlValue::from(now)],
        )
        .await?;
    }
    for (file_id, folder_id) in [
        ("drv_demo_3", "drv_folder_projects"),
        ("drv_demo_2", "drv_folder_finance"),
    ] {
        db.execute(
            "UPDATE drive_files SET parent_id = ? WHERE id = ? AND user_id = 'usr_alice'",
            &[SqlValue::from(folder_id), SqlValue::from(file_id)],
        )
        .await?;
    }
    let availability = r#"{"monday":[{"start":"09:00","end":"17:00"}],"tuesday":[{"start":"09:00","end":"17:00"}],"wednesday":[{"start":"09:00","end":"17:00"}],"thursday":[{"start":"09:00","end":"17:00"}],"friday":[{"start":"09:00","end":"17:00"}]}"#;
    db.execute(
        "INSERT OR IGNORE INTO booking_events
            (id, user_id, title, slug, duration_minutes, buffer_minutes, availability, enabled, created_at, updated_at)
         VALUES ('booking_demo_intro', 'usr_alice', 'Introductory call', 'intro', 30, 10, ?, 1, ?, ?)",
        &[SqlValue::from(availability), SqlValue::from(now), SqlValue::from(now)],
    )
    .await?;

    Ok(())
}
