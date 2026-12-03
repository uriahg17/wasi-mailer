#![allow(missing_docs)]
#![allow(
    clippy::expect_used,
    reason = "feature test fixture failures should be actionable"
)]

use bytes::Bytes;
use http::{Method, StatusCode};
use serde_json::Value;
use std::io::{Cursor, Read};
use wasi_forge::db::run_migrations;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::testing::TestApp;
use wasi_mailer::backup::{export_backup, restore_backup};
use wasi_mailer::drive::create_drive_folder;
use wasi_mailer::repo::find_user_by_id;
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL};

#[path = "support/phase5.rs"]
mod support;

async fn upload(app: &TestApp, cookie: &str, filename: &str, body: Bytes) -> String {
    let response = app
        .request(
            Method::POST,
            "/api/drive/files",
            &[
                ("cookie", cookie),
                ("origin", "http://localhost:8787"),
                ("x-filename", filename),
                ("content-type", "application/octet-stream"),
            ],
            body,
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let value: Value = serde_json::from_slice(response.body()).expect("upload metadata");
    value["id"].as_str().expect("file ID").to_owned()
}

#[tokio::test]
async fn public_and_workspace_shares_enforce_ownership_password_expiry_and_count() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let bob = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    let file_id = upload(
        &harness.app,
        &alice,
        "share.txt",
        Bytes::from_static(b"shared payload"),
    )
    .await;

    let foreign = harness
        .app
        .post_json(
            &format!("/api/drive/files/{file_id}/shares"),
            &serde_json::json!({"visibility":"public"}),
            &[("cookie", &bob), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);

    let workspace = harness
        .app
        .post_json(
            &format!("/api/drive/files/{file_id}/shares"),
            &serde_json::json!({"visibility":"workspace","user_id":"usr_bob","permission":"write"}),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(workspace.status(), StatusCode::OK);
    let bob_download = harness
        .app
        .get(&format!("/api/drive/files/{file_id}"), &[("cookie", &bob)])
        .await;
    assert_eq!(bob_download.status(), StatusCode::OK);
    assert_eq!(bob_download.body().as_ref(), b"shared payload");
    let updated = harness
        .app
        .request(
            Method::PUT,
            &format!("/api/drive/files/{file_id}"),
            &[
                ("cookie", &bob),
                ("origin", "http://localhost:8787"),
                ("content-type", "text/plain"),
            ],
            Bytes::from_static(b"updated by recipient"),
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let owner_download = harness
        .app
        .get(
            &format!("/api/drive/files/{file_id}"),
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(owner_download.body().as_ref(), b"updated by recipient");

    let now = harness.state.clock.now_unix();
    let preview_share = harness
        .app
        .post_json(
            &format!("/api/drive/files/{file_id}/shares"),
            &serde_json::json!({"visibility":"public","expires_at":now + 3600}),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(preview_share.status(), StatusCode::OK);
    let preview_share: Value = serde_json::from_slice(preview_share.body()).expect("preview share");
    let preview_token = preview_share["token"].as_str().expect("preview token");
    let preview_page = harness.app.get(&format!("/s/{preview_token}"), &[]).await;
    let preview_html = String::from_utf8_lossy(preview_page.body());
    assert!(preview_html.contains(r#"<pre class="public-share-text-preview">"#));
    assert!(preview_html.contains("updated by recipient"));
    assert!(!preview_html.contains("<iframe"));
    let preview = harness
        .app
        .get(&format!("/s/{preview_token}/preview"), &[])
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    assert_eq!(preview.body().as_ref(), b"updated by recipient");

    let image_file_id = upload(
        &harness.app,
        &alice,
        "preview.png",
        Bytes::from_static(b"preview bytes"),
    )
    .await;
    let image_update = harness
        .app
        .request(
            Method::PUT,
            &format!("/api/drive/files/{image_file_id}"),
            &[
                ("cookie", &alice),
                ("origin", "http://localhost:8787"),
                ("content-type", "image/png"),
            ],
            Bytes::from_static(b"preview image bytes"),
        )
        .await;
    assert_eq!(image_update.status(), StatusCode::OK);
    let image_share = harness
        .app
        .post_json(
            &format!("/api/drive/files/{image_file_id}/shares"),
            &serde_json::json!({"visibility":"public"}),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(
        image_share.status(),
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(image_share.body())
    );
    let image_share: Value = serde_json::from_slice(image_share.body()).expect("image share");
    let image_token = image_share["token"].as_str().expect("image token");
    let image_page = harness.app.get(&format!("/s/{image_token}"), &[]).await;
    let image_html = String::from_utf8_lossy(image_page.body());
    assert!(image_html.contains(&format!(
        r#"<img class="public-share-preview" src="/s/{image_token}/preview""#
    )));
    assert!(!image_html.contains("<iframe"));

    let public = harness
        .app
        .post_json(
            &format!("/api/drive/files/{file_id}/shares"),
            &serde_json::json!({
                "visibility":"public",
                "expires_at":now + 3600,
                "password":"correct horse"
            }),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(public.status(), StatusCode::OK);
    let public: Value = serde_json::from_slice(public.body()).expect("public share");
    let token = public["token"].as_str().expect("public token");
    let page = harness.app.get(&format!("/s/{token}"), &[]).await;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(page.body()).contains("type=\"password\""));
    let anonymous = harness.app.get(&format!("/s/{token}/download"), &[]).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let wrong = harness
        .app
        .request(
            Method::POST,
            &format!("/s/{token}/download"),
            &[("content-type", "application/x-www-form-urlencoded")],
            Bytes::from_static(b"password=wrong-password"),
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let unlocked = harness
        .app
        .request(
            Method::POST,
            &format!("/s/{token}/download"),
            &[("content-type", "application/x-www-form-urlencoded")],
            Bytes::from_static(b"password=correct+horse"),
        )
        .await;
    assert_eq!(unlocked.status(), StatusCode::OK);
    assert_eq!(unlocked.body().as_ref(), b"updated by recipient");
    let hash = wasi_forge::auth::password::hash_token_sha256(token);
    let count = harness
        .db
        .query_one(
            "SELECT download_count FROM drive_public_shares WHERE token_hash = ?",
            &[SqlValue::from(hash.as_str())],
        )
        .await
        .expect("share count query")
        .expect("share count");
    assert_eq!(count.i64("download_count").expect("download count"), 1);

    harness
        .db
        .execute(
            "UPDATE drive_public_shares SET expires_at = ? WHERE token_hash = ?",
            &[SqlValue::from(now - 1), SqlValue::from(hash.as_str())],
        )
        .await
        .expect("expire share");
    let expired = harness.app.get(&format!("/s/{token}"), &[]).await;
    assert_eq!(expired.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn multipart_upload_orders_parts_and_bulk_zip_is_store_only() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let origin = "http://localhost:8787";
    let total = 8 * 1024 * 1024 + 1;
    let init = harness
        .app
        .post_json(
            "/api/drive/uploads",
            &serde_json::json!({
                "filename":"large.bin",
                "content_type":"application/octet-stream",
                "size_bytes":total
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(init.status(), StatusCode::CREATED);
    let plan: Value = serde_json::from_slice(init.body()).expect("upload plan");
    let upload_id = plan["id"].as_str().expect("upload id");
    let part_size = plan["part_size"].as_u64().expect("part size") as usize;
    let part_count = plan["part_count"].as_u64().expect("part count") as usize;
    assert_eq!(part_count, 5);
    let incomplete = harness
        .app
        .post_json(
            &format!("/api/drive/uploads/{upload_id}/complete"),
            &serde_json::json!({}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(incomplete.status(), StatusCode::CONFLICT);

    let expected = (0..total)
        .map(|index| b'A' + u8::try_from(index / part_size).unwrap_or(0))
        .collect::<Vec<_>>();
    for part in (0..part_count).rev() {
        let start = part * part_size;
        let end = (start + part_size).min(total);
        let response = harness
            .app
            .request(
                Method::PUT,
                &format!("/api/drive/uploads/{upload_id}/parts/{part}"),
                &[("cookie", &alice), ("origin", origin)],
                Bytes::copy_from_slice(&expected[start..end]),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let complete = harness
        .app
        .post_json(
            &format!("/api/drive/uploads/{upload_id}/complete"),
            &serde_json::json!({}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(complete.status(), StatusCode::CREATED);
    let file: Value = serde_json::from_slice(complete.body()).expect("completed file");
    let file_id = file["id"].as_str().expect("file ID");
    let downloaded = harness
        .app
        .get(
            &format!("/api/drive/files/{file_id}"),
            &[("cookie", &alice)],
        )
        .await;
    assert_eq!(downloaded.status(), StatusCode::OK);
    assert_eq!(downloaded.body().as_ref(), expected.as_slice());

    let archive_response = harness
        .app
        .post_json(
            "/api/drive/bulk.zip",
            &serde_json::json!({"file_ids":[file_id]}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(archive_response.status(), StatusCode::OK);
    assert!(archive_response.body().starts_with(b"PK"));
    let mut archive =
        zip::ZipArchive::new(Cursor::new(archive_response.body().clone())).expect("zip archive");
    let mut zipped_file = archive.by_index(0).expect("zip entry");
    assert_eq!(zipped_file.compression(), zip::CompressionMethod::Stored);
    let mut restored = Vec::new();
    zipped_file
        .read_to_end(&mut restored)
        .expect("read zip entry");
    assert_eq!(restored, expected);

    let cancelled_plan = harness
        .app
        .post_json(
            "/api/drive/uploads",
            &serde_json::json!({
                "filename":"cancelled.bin",
                "content_type":"application/octet-stream",
                "size_bytes":total
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    let cancelled_plan: Value =
        serde_json::from_slice(cancelled_plan.body()).expect("cancelled upload plan");
    let cancelled_id = cancelled_plan["id"].as_str().expect("cancelled upload ID");
    let cancel = harness
        .app
        .delete(
            &format!("/api/drive/uploads/{cancelled_id}"),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(cancel.status(), StatusCode::OK);
    let cancelled_part = harness
        .app
        .request(
            Method::PUT,
            &format!("/api/drive/uploads/{cancelled_id}/parts/0"),
            &[("cookie", &alice), ("origin", origin)],
            Bytes::from(vec![b'X'; part_size]),
        )
        .await;
    assert_eq!(cancelled_part.status(), StatusCode::NOT_FOUND);

    let bob = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    let foreign_zip = harness
        .app
        .post_json(
            "/api/drive/bulk.zip",
            &serde_json::json!({"file_ids":[file_id]}),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(foreign_zip.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn workspace_read_share_allows_download_but_not_replacement() {
    let harness = support::setup().await;
    let alice = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let bob = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    let file_id = upload(
        &harness.app,
        &alice,
        "read-only.txt",
        Bytes::from_static(b"original"),
    )
    .await;
    let share = harness
        .app
        .post_json(
            &format!("/api/drive/files/{file_id}/shares"),
            &serde_json::json!({"visibility":"workspace","user_id":"usr_bob","permission":"read"}),
            &[("cookie", &alice), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(share.status(), StatusCode::OK);
    let download = harness
        .app
        .get(&format!("/api/drive/files/{file_id}"), &[("cookie", &bob)])
        .await;
    assert_eq!(download.status(), StatusCode::OK);
    let replace = harness
        .app
        .request(
            Method::PUT,
            &format!("/api/drive/files/{file_id}"),
            &[("cookie", &bob), ("origin", "http://localhost:8787")],
            Bytes::from_static(b"unauthorized replacement"),
        )
        .await;
    assert_eq!(replace.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn backup_restore_recreates_nested_drive_folders_even_when_rows_are_unordered() {
    let harness = support::setup().await;
    let admin = find_user_by_id(harness.db.as_ref(), "usr_alice")
        .await
        .expect("find admin")
        .expect("admin user");
    let now = harness.state.clock.now_unix();
    let parent = create_drive_folder(harness.db.as_ref(), &admin.id, None, "parent", now)
        .await
        .expect("create parent folder");
    let child = create_drive_folder(
        harness.db.as_ref(),
        &admin.id,
        Some(&parent.id),
        "child",
        now,
    )
    .await
    .expect("create child folder");
    let mut backup = export_backup(harness.db.as_ref(), &admin, now)
        .await
        .expect("export backup");
    let folders = backup
        .additional_tables
        .iter_mut()
        .find(|table| table.table == "drive_folders")
        .expect("drive folders backup table");
    folders.rows.reverse();

    let fresh_db = SqliteDatabase::in_memory().expect("fresh database");
    run_migrations(&fresh_db, MIGRATIONS)
        .await
        .expect("run fresh migrations");
    restore_backup(&fresh_db, &admin, &backup)
        .await
        .expect("restore backup");
    let restored_child = fresh_db
        .query_one(
            "SELECT parent_id FROM drive_folders WHERE id = ?",
            &[SqlValue::from(child.id.as_str())],
        )
        .await
        .expect("query restored child")
        .expect("restored child");
    assert_eq!(
        restored_child
            .opt_text("parent_id")
            .expect("parent ID")
            .as_deref(),
        Some(parent.id.as_str())
    );
}
