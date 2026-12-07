use std::{
    fs,
    io::{self, ErrorKind},
    path::Path,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use http::{HeaderMap, Method};
use kuvo_server::{
    Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Pairing, Registry, Transport,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::{
    Backups, STAGED_TTL,
    format::{
        self, BackupGrant, BackupItem, BackupPayload, CHECKSUM_LEN, FORMAT_VERSION, KdfParams,
        MAGIC, Password, TAG_LEN, map_write_io_error, open_bytes, open_file, seal_bytes,
        seal_bytes_with_params, set_backup_cut, write_verified_file,
    },
    set_snapshot_hook,
};
use crate::vault::{How, Kind, Resident, Secret, Values, Vault, Who};

const FAST_KDF: KdfParams = KdfParams {
    m_kib: 8_192,
    t: 1,
    p: 1,
};

fn app_request(method: Method, path: &str, body: Value) -> DispatchRequest {
    let bytes = if body.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(&body).unwrap()
    };
    DispatchRequest {
        method,
        path: path.into(),
        headers: HeaderMap::new(),
        body: bytes.into(),
        caller: Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            internal: false,
        }),
    }
}

fn dispatch_with(home: &Path, name: &str) -> (Arc<Resident>, Dispatcher) {
    let resident = Resident::new_fixture(home, home.to_path_buf(), home, Some(name.into()));
    let mut registry = Registry::new();
    resident.register(&mut registry);
    let dispatcher = registry.build(LineTiming::default());
    (resident, dispatcher)
}

async fn call_checked(dispatcher: &Dispatcher, request: DispatchRequest) -> (u16, Value, String) {
    let method = request.method.as_str().to_owned();
    let path = request.path.clone();
    let reply = dispatcher.dispatch(request, CancellationToken::new()).await;
    let status = reply.status.as_u16();
    let bytes = reply.checked_body(&method, &path).await;
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let json = serde_json::from_str(&text).unwrap();
    (status, json, text)
}

fn sample_item(id: &str, kind: Kind, name: &str, field: &str, secret: &str) -> BackupItem {
    let mut values = Values::new();
    values.insert(field.into(), Secret::new(secret.into()));
    BackupItem {
        id: id.into(),
        kind,
        name: name.into(),
        sites: if kind == Kind::Login {
            vec!["example.test".into()]
        } else {
            Vec::new()
        },
        username: (kind == Kind::Login).then(|| "alice@example.test".into()),
        ssh_public_key: None,
        file_name: (kind == Kind::File).then(|| "cert.pem".into()),
        readable: (kind == Kind::Note).then_some(true),
        sign_in_only: None,
        only_here: false,
        created: Some(1_765_000_000_000),
        changed: Some(1_765_000_000_000),
        values,
        grants: vec![BackupGrant {
            who: Who::Bots { bots: true },
            how: How::Own,
        }],
    }
}

fn sample_payload(items: Vec<BackupItem>) -> BackupPayload {
    BackupPayload {
        version: 1,
        created_at: 1_765_000_000_000,
        computer: Some("Source Mac".into()),
        items,
    }
}

fn recompute_trailing_sha256(bytes: &mut [u8]) {
    let body_end = bytes.len() - CHECKSUM_LEN;
    let digest: [u8; 32] = Sha256::digest(&bytes[..body_end]).into();
    bytes[body_end..].copy_from_slice(&digest);
}

fn create_bot(home: &Path, id: &str, name: &str) {
    let dir = home.join("bots").join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("bot.json"),
        json!({ "kuvo": 1, "id": id, "name": name }).to_string(),
    )
    .unwrap();
    fs::write(dir.join("session"), format!("ses_{id}\n")).unwrap();
}

fn create_projects(home: &Path, entries: &[(&str, bool)]) {
    let box_dir = home.join("box");
    fs::create_dir_all(&box_dir).unwrap();
    let projects: Vec<Value> = entries
        .iter()
        .map(|(dir, removed)| {
            if *removed {
                json!({ "directory": dir, "removed": true })
            } else {
                json!({ "directory": dir })
            }
        })
        .collect();
    fs::write(
        box_dir.join("projects.json"),
        json!({ "version": 1, "projects": projects }).to_string(),
    )
    .unwrap();
}

// ============================================================================
// File format & cryptography tests
// ============================================================================

#[test]
fn default_argon2id_round_trip_wrong_password_and_no_plaintext_in_file() {
    let secret_pw = "vault-backup-fixture-secret-value-998877";
    let payload = sample_payload(vec![sample_item(
        "v_0123456789",
        Kind::Login,
        "GitHub",
        "password",
        secret_pw,
    )]);
    let password = Password::new("correct-horse-battery");
    let normalized = password.validate_for_backup().unwrap();

    let started = Instant::now();
    let (sealed, _key) = seal_bytes(&payload, &normalized).unwrap();
    let seal_ms = started.elapsed().as_millis();
    eprintln!("Argon2id (64 MiB, t=3, p=1) seal+encrypt took {seal_ms} ms");

    // No plaintext secret or password in the sealed bytes.
    assert!(!sealed.windows(secret_pw.len()).any(|w| w == secret_pw.as_bytes()));
    assert!(!sealed.windows(b"GitHub".len()).any(|w| w == b"GitHub"));
    assert!(!sealed.windows(b"correct-horse".len()).any(|w| w == b"correct-horse"));

    // Correct password opens it.
    let open_started = Instant::now();
    let opened = open_bytes(&sealed, &password).unwrap();
    let open_ms = open_started.elapsed().as_millis();
    eprintln!("Argon2id (64 MiB, t=3, p=1) open+decrypt took {open_ms} ms");
    assert_eq!(opened.items.len(), 1);
    assert_eq!(opened.items[0].name, "GitHub");
    assert_eq!(opened.items[0].values["password"].expose(), secret_pw);

    // Wrong password returns wrong_password with plain message.
    let err = open_bytes(&sealed, &Password::new("wrong-horse-battery")).err().unwrap();
    assert_eq!(err.status, 400);
    assert_eq!(err.code, "wrong_password");
    assert_eq!(err.message, format::WRONG_PASSWORD_MESSAGE);
}

#[test]
fn flipping_any_single_byte_in_file_causes_rejection_and_header_aad_holds_even_with_valid_checksum() {
    let payload = sample_payload(vec![sample_item(
        "v_abcdefghij",
        Kind::Key,
        "Stripe",
        "key",
        "sk_fixture_test_key_0001",
    )]);
    let password = Password::new("unit-test-pass-1234");
    let normalized = password.validate_for_backup().unwrap();
    let (sealed, _) = seal_bytes_with_params(&payload, &normalized, FAST_KDF).unwrap();

    // Flip EVERY single byte position in the file and assert open_bytes rejects it.
    for index in 0..sealed.len() {
        let mut tampered = sealed.clone();
        tampered[index] ^= 0x01;
        let err = open_bytes(&tampered, &password)
            .err()
            .unwrap_or_else(|| panic!("byte flip at offset {index} should have been rejected"));
        assert_eq!(err.status, 400);
        // Flipping version bytes (12..14) may turn version 1 into >1 -> unsupported_version;
        // every other byte must fail as damaged_file.
        if !(12..14).contains(&index) {
            assert_eq!(
                err.code, "damaged_file",
                "expected damaged_file at offset {index}, got {}",
                err.code
            );
        }
    }

    // Even if an attacker mutates a byte in the header JSON AND recomputes the trailing SHA-256,
    // AES-256-GCM AAD authentication MUST still reject it!
    let header_len = u16::from_be_bytes([sealed[14], sealed[15]]) as usize;
    let header_end = 16 + header_len;
    let mut header_tampered = sealed.clone();
    // Change `"t":1` to `"t":2` inside the header JSON (same length, valid JSON & bounds).
    let header_str = std::str::from_utf8(&header_tampered[16..header_end]).unwrap();
    let t_pos = header_str.find("\"t\":1").expect("t:1 in header") + 4;
    header_tampered[16 + t_pos] = b'2';
    recompute_trailing_sha256(&mut header_tampered);
    let err = open_bytes(&header_tampered, &password).err().unwrap();
    assert_eq!(err.status, 400);
    assert_eq!(err.code, "wrong_password");

    // Mutate a byte in the ciphertext AND recompute trailing SHA-256 -> GCM tag must reject it!
    let mut body_tampered = sealed.clone();
    body_tampered[header_end] ^= 0x80;
    recompute_trailing_sha256(&mut body_tampered);
    let err = open_bytes(&body_tampered, &password).err().unwrap();
    assert_eq!(err.status, 400);
    assert_eq!(err.code, "wrong_password");

    // Mutate a byte in the GCM tag AND recompute trailing SHA-256 -> GCM tag must reject it!
    let mut tag_tampered = sealed.clone();
    let tag_offset = sealed.len() - CHECKSUM_LEN - TAG_LEN;
    tag_tampered[tag_offset] ^= 0x40;
    recompute_trailing_sha256(&mut tag_tampered);
    let err = open_bytes(&tag_tampered, &password).err().unwrap();
    assert_eq!(err.status, 400);
    assert_eq!(err.code, "wrong_password");
}

#[test]
fn header_kdf_bounds_newer_version_and_cut_files_are_refused_safely() {
    let payload = sample_payload(vec![sample_item(
        "v_boundstest",
        Kind::Note,
        "Recovery",
        "note",
        "fixture-note-text",
    )]);
    let password = Password::new("bounds-test-password");
    let normalized = password.validate_for_backup().unwrap();
    let (sealed, _) = seal_bytes_with_params(&payload, &normalized, FAST_KDF).unwrap();

    // 1. Cut files at various offsets
    for cut_len in [0, 5, 12, 16, 30, sealed.len() - 40, sealed.len() - 1] {
        let err = open_bytes(&sealed[..cut_len], &password).err().unwrap();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "damaged_file", "cut_len={cut_len}");
    }

    // 2. Newer version (v2 and v99) says so plainly.
    for newer in [FORMAT_VERSION + 1, 99] {
        let mut future = sealed.clone();
        future[12..14].copy_from_slice(&newer.to_be_bytes());
        let err = open_bytes(&future, &password).err().unwrap();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "unsupported_version");
        assert!(err.message.contains("newer version"));
    }

    // 3. Crafted headers with out-of-bounds Argon2id parameters must be rejected BEFORE KDF runs.
    let crafted_headers = [
        // 1 GiB memory attack
        json!({"kdf":"argon2id","mKiB":1_048_576,"t":3,"p":1,"salt":"AAAAAAAAAAAAAAAAAAAAAA","cipher":"aes-256-gcm","nonce":"AAAAAAAAAAAAAAAA","compression":"gzip"}),
        // Memory too small
        json!({"kdf":"argon2id","mKiB":64,"t":3,"p":1,"salt":"AAAAAAAAAAAAAAAAAAAAAA","cipher":"aes-256-gcm","nonce":"AAAAAAAAAAAAAAAA","compression":"gzip"}),
        // Iterations too high (CPU DoS)
        json!({"kdf":"argon2id","mKiB":65536,"t":99,"p":1,"salt":"AAAAAAAAAAAAAAAAAAAAAA","cipher":"aes-256-gcm","nonce":"AAAAAAAAAAAAAAAA","compression":"gzip"}),
        // Iterations zero
        json!({"kdf":"argon2id","mKiB":65536,"t":0,"p":1,"salt":"AAAAAAAAAAAAAAAAAAAAAA","cipher":"aes-256-gcm","nonce":"AAAAAAAAAAAAAAAA","compression":"gzip"}),
        // Lanes too high
        json!({"kdf":"argon2id","mKiB":65536,"t":3,"p":16,"salt":"AAAAAAAAAAAAAAAAAAAAAA","cipher":"aes-256-gcm","nonce":"AAAAAAAAAAAAAAAA","compression":"gzip"}),
        // Unknown KDF
        json!({"kdf":"pbkdf2","mKiB":65536,"t":3,"p":1,"salt":"AAAAAAAAAAAAAAAAAAAAAA","cipher":"aes-256-gcm","nonce":"AAAAAAAAAAAAAAAA","compression":"gzip"}),
        // Bad salt length
        json!({"kdf":"argon2id","mKiB":65536,"t":3,"p":1,"salt":"AAAA","cipher":"aes-256-gcm","nonce":"AAAAAAAAAAAAAAAA","compression":"gzip"}),
    ];

    for bad_header in crafted_headers {
        let header_bytes = serde_json::to_vec(&bad_header).unwrap();
        let mut crafted = Vec::new();
        crafted.extend_from_slice(MAGIC);
        crafted.extend_from_slice(&FORMAT_VERSION.to_be_bytes());
        crafted.extend_from_slice(&(header_bytes.len() as u16).to_be_bytes());
        crafted.extend_from_slice(&header_bytes);
        crafted.extend_from_slice(&[0u8; 32 + TAG_LEN + CHECKSUM_LEN]);
        recompute_trailing_sha256(&mut crafted);

        let started = Instant::now();
        let err = open_bytes(&crafted, &password).err().unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "out-of-bounds header must reject before running Argon2id"
        );
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "damaged_file");
    }
}

#[test]
fn password_unicode_nfc_normalization_and_end_spaces_work_cross_platform() {
    // Password < 8 chars rejected
    let short = Password::new("1234567").validate_for_backup().err().unwrap();
    assert_eq!(short.code, "password_too_short");

    // 8 spaces accepted ("at least 8 characters, no other rules")
    assert!(Password::new("        ").validate_for_backup().is_ok());

    // NFC vs NFD: "café-123" in NFC (8 chars) vs NFD (9 code points -> normalizes to 8 NFC chars!)
    let nfc = Password::new("caf\u{00E9}-123");
    let nfd = Password::new("cafe\u{0301}-123");
    let payload = sample_payload(vec![sample_item(
        "v_unicode123",
        Kind::Note,
        "Unicode Note",
        "note",
        "unicode-secret-value",
    )]);
    let (sealed, _) =
        seal_bytes_with_params(&payload, &nfc.validate_for_backup().unwrap(), FAST_KDF).unwrap();
    let opened = open_bytes(&sealed, &nfd).unwrap();
    assert_eq!(opened.items[0].values["note"].expose(), "unicode-secret-value");

    // Leading and trailing spaces are preserved verbatim!
    let spaced = Password::new("  my pass  ");
    let (sealed_spaced, _) =
        seal_bytes_with_params(&payload, &spaced.validate_for_backup().unwrap(), FAST_KDF).unwrap();
    assert!(open_bytes(&sealed_spaced, &Password::new("  my pass  ")).is_ok());
    let err = open_bytes(&sealed_spaced, &Password::new("my pass")).err().unwrap();
    assert_eq!(err.code, "wrong_password");
}

#[test]
fn ten_mb_file_item_and_five_thousand_items_seal_verify_and_open() {
    let dir = TempDir::new().unwrap();
    let password = Password::new("large-scale-pass");
    let normalized = password.validate_for_backup().unwrap();

    // 1. 10 MB file item (pseudo-random base64-like text so it doesn't compress away trivially)
    let mut big_text = String::with_capacity(10 * 1024 * 1024);
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for _ in 0..(10 * 1024 * 1024) {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        big_text.push(alphabet[((state >> 58) & 63) as usize] as char);
    }
    let payload_10mb = sample_payload(vec![sample_item(
        "v_tenmegfile",
        Kind::File,
        "Large Bundle",
        "file",
        &big_text,
    )]);
    let (sealed_10mb, key_10mb) =
        seal_bytes_with_params(&payload_10mb, &normalized, FAST_KDF).unwrap();
    let out_10mb = dir.path().join("ten-mb.kuvobackup");
    let size = write_verified_file(&out_10mb, &sealed_10mb, &key_10mb, 1, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(size, sealed_10mb.len() as u64);
    let opened_10mb = open_file(&out_10mb, &password).unwrap();
    assert_eq!(opened_10mb.items.len(), 1);
    assert_eq!(opened_10mb.items[0].values["file"].expose().len(), 10 * 1024 * 1024);
    assert_eq!(opened_10mb.items[0].values["file"].expose(), big_text);

    // 2. 5,000 items
    let items_5k: Vec<BackupItem> = (0..5_000)
        .map(|i| {
            sample_item(
                &format!("v_{i:010}"),
                Kind::Login,
                &format!("Service {i}"),
                "password",
                &format!("fixture-pw-for-service-{i:05}"),
            )
        })
        .collect();
    let payload_5k = sample_payload(items_5k);
    let (sealed_5k, key_5k) = seal_bytes_with_params(&payload_5k, &normalized, FAST_KDF).unwrap();
    let out_5k = dir.path().join("five-thousand.kuvobackup");
    write_verified_file(&out_5k, &sealed_5k, &key_5k, 5_000, &AtomicBool::new(false)).unwrap();
    let opened_5k = open_file(&out_5k, &password).unwrap();
    assert_eq!(opened_5k.items.len(), 5_000);
    assert_eq!(opened_5k.items[4_999].name, "Service 4999");
    assert_eq!(
        opened_5k.items[4_999].values["password"].expose(),
        "fixture-pw-for-service-04999"
    );
}

#[test]
fn mid_backup_stop_or_cancel_leaves_nothing_and_preserves_existing_file() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("vault.kuvobackup");
    fs::write(&target, b"previous-complete-backup").unwrap();

    let payload = sample_payload(vec![sample_item(
        "v_stoptest01",
        Kind::Key,
        "API Key",
        "key",
        "fixture-api-secret",
    )]);
    let password = Password::new("stop-test-password");
    let normalized = password.validate_for_backup().unwrap();
    let (sealed, key) = seal_bytes_with_params(&payload, &normalized, FAST_KDF).unwrap();

    // Stop after write (before verification/rename)
    set_backup_cut(Some("after-write"));
    let err = write_verified_file(&target, &sealed, &key, 1, &AtomicBool::new(false)).unwrap_err();
    assert_eq!(err.code, "write_failed");
    assert_eq!(fs::read(&target).unwrap(), b"previous-complete-backup");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    // Stop before rename (after verification)
    set_backup_cut(Some("before-rename"));
    let err = write_verified_file(&target, &sealed, &key, 1, &AtomicBool::new(false)).unwrap_err();
    assert_eq!(err.code, "write_failed");
    assert_eq!(fs::read(&target).unwrap(), b"previous-complete-backup");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    // Cancelled backup on a brand-new target leaves zero files in folder
    let fresh_target = dir.path().join("fresh.kuvobackup");
    let err = write_verified_file(&fresh_target, &sealed, &key, 1, &AtomicBool::new(true))
        .unwrap_err();
    assert_eq!(err.code, "backup_cancelled");
    assert!(!fresh_target.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    // No-space IO error maps to 507 no_space
    let nospace = map_write_io_error(io::Error::from(ErrorKind::StorageFull));
    assert_eq!(nospace.status, 507);
    assert_eq!(nospace.code, "no_space");
}

// ============================================================================
// Route, restore rules & edge-case tests
// ============================================================================

#[tokio::test]
async fn backup_and_restore_all_kinds_permissions_only_here_excludes_integrations_and_works_on_fresh_vault() {
    let src_dir = TempDir::new().unwrap();
    let dst_dir = TempDir::new().unwrap();
    let backup_dir = TempDir::new().unwrap();
    let backup_path = backup_dir.path().join("my-vault.kuvobackup");

    // Source computer has 2 bots and 2 projects.
    create_bot(src_dir.path(), "bot_kept", "Kept Bot");
    create_bot(src_dir.path(), "bot_gone", "Old Bot");
    let kept_project = dst_dir.path().join("proj-kept");
    let gone_project = src_dir.path().join("proj-gone");
    fs::create_dir_all(&kept_project).unwrap();
    fs::create_dir_all(&gone_project).unwrap();
    create_projects(
        src_dir.path(),
        &[
            (kept_project.to_str().unwrap(), false),
            (gone_project.to_str().unwrap(), false),
        ],
    );

    let (src_resident, src_disp) = dispatch_with(src_dir.path(), "Source Mac");

    // Last backup starts as null.
    let (status, last0, _) =
        call_checked(&src_disp, app_request(Method::GET, "kuvo/vault/backup/last", Value::Null))
            .await;
    assert_eq!(status, 200);
    assert!(last0["last"].is_null());

    // Empty vault refuses backup cleanly.
    let (status, empty_err, _) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup",
            json!({ "path": backup_path.to_str().unwrap(), "password": "backup-password-123" }),
        ),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(empty_err["code"], "vault_empty");
    assert!(!backup_path.exists());

    // Populate source vault with all 5 item types + Only on This Computer + integration credential.
    let secrets = [
        "fixture-login-pw-001",
        "fixture-api-key-002",
        "fixture-file-payload-004",
        "fixture-note-content-005",
        "fixture-only-here-pw-006",
        "fixture-integration-oauth-007",
    ];

    // 1. Website sign-in: My Bots + Asks First
    let (_, r1, _) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "login",
                "name": "GitHub",
                "sites": ["https://github.com"],
                "username": "octo@example.test",
                "values": { "password": secrets[0] }
            }),
        ),
    )
    .await;
    let id_login = r1["item"]["id"].as_str().unwrap().to_owned();
    call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/grants",
            json!({ "item": id_login, "who": { "bots": true }, "how": "ask" }),
        ),
    )
    .await;

    // 2. API key: granted to bot_kept (exists on dst) and bot_gone (missing on dst)
    let (_, r2, _) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "key",
                "name": "Stripe API",
                "values": { "key": secrets[1] }
            }),
        ),
    )
    .await;
    let id_apikey = r2["item"]["id"].as_str().unwrap().to_owned();
    call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/grants",
            json!({ "item": id_apikey, "who": { "bot": "bot_kept" }, "how": "own" }),
        ),
    )
    .await;
    call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/grants",
            json!({ "item": id_apikey, "who": { "bot": "bot_gone" }, "how": "ask" }),
        ),
    )
    .await;

    // 3. SSH key: granted ONLY to bot_gone (missing on dst -> must become NOBODY!)
    let (_, r3, _) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "key",
                "name": "Deploy SSH",
                "generate": "ed25519"
            }),
        ),
    )
    .await;
    let id_ssh = r3["item"]["id"].as_str().unwrap().to_owned();
    let orig_ssh_pub = r3["item"]["sshPublicKey"].as_str().unwrap().to_owned();
    call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/grants",
            json!({ "item": id_ssh, "who": { "bot": "bot_gone" }, "how": "own", "replaceScope": true }),
        ),
    )
    .await;

    // 4. File item: granted to kept_project and gone_project
    let (_, r4, _) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "file",
                "name": "TLS Cert",
                "fileName": "server.pem",
                "values": { "file": secrets[2] }
            }),
        ),
    )
    .await;
    let id_file = r4["item"]["id"].as_str().unwrap().to_owned();
    call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/grants",
            json!({ "item": id_file, "who": { "project": kept_project.to_str().unwrap() }, "how": "ask" }),
        ),
    )
    .await;
    call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/grants",
            json!({ "item": id_file, "who": { "project": gone_project.to_str().unwrap() }, "how": "own" }),
        ),
    )
    .await;

    // 5. Note item: readable = true, My Bots Own
    let (_, r5, _) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "note",
                "name": "Recovery Codes",
                "readable": true,
                "values": { "note": secrets[3] }
            }),
        ),
    )
    .await;
    let id_note = r5["item"]["id"].as_str().unwrap().to_owned();
    call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/grants",
            json!({ "item": id_note, "who": { "bots": true }, "how": "own" }),
        ),
    )
    .await;

    // 6. Only on This Computer login
    call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "login",
                "name": "Local Router",
                "sites": ["router.local"],
                "username": "admin",
                "onlyHere": true,
                "values": { "password": secrets[4] }
            }),
        ),
    )
    .await;

    // 7. Integration credential (must NOT be backed up!)
    src_resident
        .with_vault_now(|vault| {
            let mut given = serde_json::Map::new();
            given.insert("kind".into(), json!("key"));
            given.insert("name".into(), json!("Marketplace · github · 0123456789abcdef"));
            given.insert("values".into(), json!({ "oauth": secrets[5] }));
            vault.add(given, 1_765_000_000_000)?;
            Ok(())
        })
        .unwrap();

    // Perform backup!
    let backup_pw = "  My-Backup-Pass-caf\u{00E9}  ";
    let (status, b_json, b_text) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup",
            json!({ "path": backup_path.to_str().unwrap(), "password": backup_pw }),
        ),
    )
    .await;
    assert_eq!(status, 200, "{b_text}");
    assert_eq!(b_json["items"], 6); // 6 user items; integration token excluded
    assert_eq!(b_json["excluded"], json!([]));
    assert!(b_json["size"].as_u64().unwrap() > 100);
    for s in &secrets {
        assert!(!b_text.contains(s), "secret leaked in backup reply");
    }
    assert!(!b_text.contains(backup_pw), "password leaked in backup reply");

    // Check file permissions (0600 on Unix) and zero plaintext inside the file.
    let raw_file = fs::read(&backup_path).unwrap();
    for s in &secrets {
        assert!(
            !raw_file.windows(s.len()).any(|w| w == s.as_bytes()),
            "plaintext secret leaked into backup file"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&backup_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "backup file must have private 0600 permissions");
    }

    // Check GET kuvo/vault/backup/last and verify backup-last.json has no password.
    let (status, last_json, last_text) =
        call_checked(&src_disp, app_request(Method::GET, "kuvo/vault/backup/last", Value::Null))
            .await;
    assert_eq!(status, 200);
    assert_eq!(last_json["last"]["path"], backup_path.to_str().unwrap());
    assert_eq!(last_json["last"]["items"], 6);
    assert_eq!(last_json["last"]["size"], b_json["size"]);
    assert!(!last_text.contains(backup_pw));
    let last_disk = fs::read_to_string(src_dir.path().join("box/vault/backup-last.json")).unwrap();
    assert!(!last_disk.contains(backup_pw));

    // Now set up a BRAND-NEW computer (no Vault made yet!) with only bot_kept and kept_project.
    create_bot(dst_dir.path(), "bot_kept", "Kept Bot");
    create_projects(dst_dir.path(), &[(kept_project.to_str().unwrap(), false)]);
    let (_dst_resident, dst_disp) = dispatch_with(dst_dir.path(), "Fresh Mac");

    // Confirm vault is not made yet.
    let (_, initial_vault, _) =
        call_checked(&dst_disp, app_request(Method::GET, "kuvo/vault", Value::Null)).await;
    assert_eq!(initial_vault["state"]["made"], false);

    // Open the backup using NFD Unicode form of the same password!
    let backup_pw_nfd = "  My-Backup-Pass-cafe\u{0301}  ";
    let (status, open_json, open_text) = call_checked(
        &dst_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/open",
            json!({ "path": backup_path.to_str().unwrap(), "password": backup_pw_nfd }),
        ),
    )
    .await;
    assert_eq!(status, 200, "{open_text}");
    assert_eq!(open_json["computer"], "Source Mac");
    assert_eq!(open_json["total"], 6);
    assert_eq!(open_json["toAdd"], 6);
    assert_eq!(open_json["alreadyInVault"], 0);
    assert_eq!(open_json["onlyHereCount"], 1);
    assert_eq!(open_json["byKind"]["signIns"], 2);
    assert_eq!(open_json["byKind"]["apiKeys"], 1);
    assert_eq!(open_json["byKind"]["sshKeys"], 1);
    assert_eq!(open_json["byKind"]["files"], 1);
    assert_eq!(open_json["byKind"]["notes"], 1);
    for s in &secrets {
        assert!(!open_text.contains(s), "secret leaked in open reply");
    }

    // Restore onto fresh Vault!
    let token = open_json["token"].as_str().unwrap().to_owned();
    let (status, rest_json, rest_text) = call_checked(
        &dst_disp,
        app_request(Method::POST, "kuvo/vault/backup/restore", json!({ "token": token })),
    )
    .await;
    assert_eq!(status, 200, "{rest_text}");
    assert_eq!(rest_json["added"].as_array().unwrap().len(), 6);
    assert_eq!(rest_json["alreadyInVault"].as_array().unwrap().len(), 0);
    assert_eq!(rest_json["failed"].as_array().unwrap().len(), 0);
    for s in &secrets {
        assert!(!rest_text.contains(s), "secret leaked in restore reply");
    }

    // Token is consumed immediately after restore.
    let (status, replay_json, _) = call_checked(
        &dst_disp,
        app_request(Method::POST, "kuvo/vault/backup/restore", json!({ "token": token })),
    )
    .await;
    assert_eq!(status, 410);
    assert_eq!(replay_json["code"], "token_expired");

    // Verify restored Vault contents, values, onlyHere, and exact permissions!
    let (_, dst_vault, _) =
        call_checked(&dst_disp, app_request(Method::GET, "kuvo/vault", Value::Null)).await;
    assert_eq!(dst_vault["state"]["made"], true);
    let items = dst_vault["items"].as_array().unwrap();
    let grants = dst_vault["grants"].as_array().unwrap();
    assert_eq!(items.len(), 6);

    let find = |name: &str| items.iter().find(|i| i["name"] == name).unwrap();
    let grants_for = |id: &str| -> Vec<&Value> {
        grants.iter().filter(|g| g["item"] == id).collect()
    };

    // 1. GitHub: My Bots + Ask
    let gh = find("GitHub");
    let gh_grants = grants_for(gh["id"].as_str().unwrap());
    assert_eq!(gh_grants.len(), 1);
    assert_eq!(gh_grants[0]["who"], json!({ "bots": true }));
    assert_eq!(gh_grants[0]["how"], "ask");
    let (_, same, _) = call_checked(
        &dst_disp,
        app_request(
            Method::POST,
            &format!("kuvo/vault/items/{}/same", gh["id"].as_str().unwrap()),
            json!({ "values": { "password": secrets[0] } }),
        ),
    )
    .await;
    assert_eq!(same["same"], true);

    // 2. Stripe API: only bot_kept survived (bot_gone dropped)
    let stripe = find("Stripe API");
    let stripe_grants = grants_for(stripe["id"].as_str().unwrap());
    assert_eq!(stripe_grants.len(), 1);
    assert_eq!(stripe_grants[0]["who"], json!({ "bot": "bot_kept" }));
    assert_eq!(stripe_grants[0]["how"], "own");

    // 3. Deploy SSH: bot_gone didn't exist -> NOBODY may use it (0 grants, default Bots removed!)
    let ssh = find("Deploy SSH");
    assert_eq!(ssh["sshPublicKey"].as_str(), Some(orig_ssh_pub.as_str()));
    let ssh_grants = grants_for(ssh["id"].as_str().unwrap());
    assert_eq!(
        ssh_grants.len(),
        0,
        "item with only missing bot grants must have nobody allowed"
    );

    // 4. TLS Cert (file): only kept_project survived (gone_project dropped)
    let cert = find("TLS Cert");
    assert_eq!(cert["fileName"], "server.pem");
    let cert_grants = grants_for(cert["id"].as_str().unwrap());
    assert_eq!(cert_grants.len(), 1);
    assert_eq!(cert_grants[0]["how"], "ask");
    assert!(cert_grants[0]["who"]["project"].is_string());

    // 5. Recovery Codes (note): readable=true, My Bots Own
    let note = find("Recovery Codes");
    assert_eq!(note["readable"], true);
    let note_grants = grants_for(note["id"].as_str().unwrap());
    assert_eq!(note_grants.len(), 1);
    assert_eq!(note_grants[0]["who"], json!({ "bots": true }));
    assert_eq!(note_grants[0]["how"], "own");

    // 6. Local Router: onlyOnComputer comes back as "here"
    let router = find("Local Router");
    assert_eq!(router["onlyOnComputer"], "here");

    // Re-opening and restoring the SAME backup a second time on dst adds 0 items (all 6 alreadyInVault)!
    let (status, open2, _) = call_checked(
        &dst_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/open",
            json!({ "path": backup_path.to_str().unwrap(), "password": backup_pw }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(open2["toAdd"], 0);
    assert_eq!(open2["alreadyInVault"], 6);

    let (status, rest2, _) = call_checked(
        &dst_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/restore",
            json!({ "token": open2["token"].as_str().unwrap() }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(rest2["added"].as_array().unwrap().len(), 0);
    assert_eq!(rest2["alreadyInVault"].as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn restore_dedup_rules_and_next_free_name_never_overwrites() {
    let dir = TempDir::new().unwrap();
    let backup_dir = TempDir::new().unwrap();
    let (_resident, disp) = dispatch_with(dir.path(), "Test Mac");

    // Create existing items in vault:
    // 1. "GitHub" (login, www.github.com, Alice@Example.com)
    let (_, r1, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "login",
                "name": "GitHub",
                "sites": ["https://www.github.com"],
                "username": "Alice@Example.com",
                "values": { "password": "existing-github-password" }
            }),
        ),
    )
    .await;
    let existing_gh_id = r1["item"]["id"].as_str().unwrap().to_owned();

    // 2. "Stripe" (key, existing value)
    let (_, r2, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "key",
                "name": "Stripe",
                "values": { "key": "sk_existing_value_1111" }
            }),
        ),
    )
    .await;
    let existing_stripe_id = r2["item"]["id"].as_str().unwrap().to_owned();

    // 3. "Same Key" (key, identical value)
    call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "key",
                "name": "Same Key",
                "values": { "key": "sk_identical_value_2222" }
            }),
        ),
    )
    .await;

    // 4. "ById Item" (note, will be matched purely by item id even though backup has a different name/value)
    let (_, r4, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "note",
                "name": "Local Renamed Note",
                "values": { "note": "updated-local-note-value" }
            }),
        ),
    )
    .await;
    let existing_by_id = r4["item"]["id"].as_str().unwrap().to_owned();

    // Craft a backup testing all 4 cases + one bad item:
    let mut backup_items = Vec::new();
    // Case A: Same item id -> skipped, local item untouched
    backup_items.push(sample_item(
        &existing_by_id,
        Kind::Note,
        "Old Note Name",
        "note",
        "old-note-value-from-backup",
    ));
    // Case B: Login with same canonical site (`github.com` vs `www.github.com`) & normalized username (`alice@example.com`)
    let mut gh_backup = sample_item(
        "v_otherid001",
        Kind::Login,
        "GitHub Work",
        "password",
        "different-backup-password",
    );
    gh_backup.sites = vec!["github.com".into()];
    gh_backup.username = Some("  alice@example.com ".into());
    backup_items.push(gh_backup);
    // Case C: Same kind, name (case-insensitive), and exact value -> skipped
    backup_items.push(sample_item(
        "v_otherid002",
        Kind::Key,
        "same key",
        "key",
        "sk_identical_value_2222",
    ));
    // Case D: Same name "Stripe", DIFFERENT value -> added as "Stripe (2)"!
    backup_items.push(sample_item(
        "v_otherid003",
        Kind::Key,
        "Stripe",
        "key",
        "sk_different_backup_value_3333",
    ));
    // Case E: Another "Stripe" with another different value -> added as "Stripe (3)"!
    backup_items.push(sample_item(
        "v_otherid004",
        Kind::Key,
        "Stripe",
        "key",
        "sk_another_backup_value_4444",
    ));
    // Case F: One bad item (value < 4 chars) -> fails individually without stopping others!
    backup_items.push(sample_item(
        "v_baditem005",
        Kind::Key,
        "Too Short",
        "key",
        "abc",
    ));

    let pw = Password::new("dedup-test-pass");
    let (sealed, key) = seal_bytes_with_params(
        &sample_payload(backup_items),
        &pw.validate_for_backup().unwrap(),
        FAST_KDF,
    )
    .unwrap();
    let file = backup_dir.path().join("dedup.kuvobackup");
    write_verified_file(&file, &sealed, &key, 6, &AtomicBool::new(false)).unwrap();

    // Open preview
    let (status, open_json, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/open",
            json!({ "path": file.to_str().unwrap(), "password": "dedup-test-pass" }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(open_json["alreadyInVault"], 3);
    assert_eq!(open_json["toAdd"], 3);
    assert_eq!(open_json["willRename"], 2); // Stripe (2) and Stripe (3)

    // Restore
    let (status, rest_json, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/restore",
            json!({ "token": open_json["token"].as_str().unwrap() }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(rest_json["alreadyInVault"].as_array().unwrap().len(), 3);
    assert_eq!(rest_json["failed"].as_array().unwrap().len(), 1);
    assert_eq!(rest_json["failed"][0]["name"], "Too Short");

    let added = rest_json["added"].as_array().unwrap();
    assert_eq!(added.len(), 2);
    assert_eq!(added[0]["name"], "Stripe (2)");
    assert_eq!(added[0]["originalName"], "Stripe");
    assert_eq!(added[0]["renamed"], true);
    assert_eq!(added[1]["name"], "Stripe (3)");
    assert_eq!(added[1]["renamed"], true);

    // Confirm existing items were NOT overwritten!
    let (_, same_stripe, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            &format!("kuvo/vault/items/{existing_stripe_id}/same"),
            json!({ "values": { "key": "sk_existing_value_1111" } }),
        ),
    )
    .await;
    assert_eq!(same_stripe["same"], true);

    let (_, same_gh, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            &format!("kuvo/vault/items/{existing_gh_id}/same"),
            json!({ "values": { "password": "existing-github-password" } }),
        ),
    )
    .await;
    assert_eq!(same_gh["same"], true);

    let (_, same_note, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            &format!("kuvo/vault/items/{existing_by_id}/same"),
            json!({ "values": { "note": "updated-local-note-value" } }),
        ),
    )
    .await;
    assert_eq!(same_note["same"], true);
}

#[tokio::test]
async fn edge_cases_paths_vault_changed_concurrency_forget_ttl_paused_locked_and_relay_refusal() {
    let dir = TempDir::new().unwrap();
    let scratch = TempDir::new().unwrap();
    let (_resident, disp) = dispatch_with(dir.path(), "Edge Mac");

    // Add one item so backup has something to save.
    call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({
                "kind": "key",
                "name": "Edge Key",
                "values": { "key": "fixture-edge-secret-999" }
            }),
        ),
    )
    .await;

    // 1. Path is a folder -> refused on backup and open.
    let (status, j, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup",
            json!({ "path": scratch.path().to_str().unwrap(), "password": "edge-password-1" }),
        ),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(j["code"], "path_is_folder");

    let (status, j, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/open",
            json!({ "path": scratch.path().to_str().unwrap(), "password": "edge-password-1" }),
        ),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(j["code"], "path_is_folder");

    // 2. Path is a symlink -> refused on backup and open.
    #[cfg(unix)]
    {
        let real_file = scratch.path().join("real.kuvobackup");
        fs::write(&real_file, b"untouched").unwrap();
        let link = scratch.path().join("link.kuvobackup");
        std::os::unix::fs::symlink(&real_file, &link).unwrap();

        let (status, j, _) = call_checked(
            &disp,
            app_request(
                Method::POST,
                "kuvo/vault/backup",
                json!({ "path": link.to_str().unwrap(), "password": "edge-password-1" }),
            ),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(j["code"], "path_is_link");
        assert_eq!(fs::read(&real_file).unwrap(), b"untouched");

        let (status, j, _) = call_checked(
            &disp,
            app_request(
                Method::POST,
                "kuvo/vault/backup/open",
                json!({ "path": link.to_str().unwrap(), "password": "edge-password-1" }),
            ),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(j["code"], "path_is_link");

        // 3. Non-writable folder -> 403 path_not_writable
        use std::os::unix::fs::PermissionsExt;
        let ro_dir = scratch.path().join("readonly");
        fs::create_dir(&ro_dir).unwrap();
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o500)).unwrap();
        let ro_target = ro_dir.join("out.kuvobackup");
        let (status, j, _) = call_checked(
            &disp,
            app_request(
                Method::POST,
                "kuvo/vault/backup",
                json!({ "path": ro_target.to_str().unwrap(), "password": "edge-password-1" }),
            ),
        )
        .await;
        let _ = fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o700));
        assert_eq!(status, 403);
        assert_eq!(j["code"], "path_not_writable");
        assert!(!ro_target.exists());
    }

    // 4. Vault changes while backed up -> 409 vault_changed, nothing written!
    let changed_path = scratch.path().join("changed.kuvobackup");
    set_snapshot_hook(Box::new(|resident| {
        resident
            .with_vault_now(|vault| {
                let mut given = serde_json::Map::new();
                given.insert("kind".into(), json!("note"));
                given.insert("name".into(), json!("Concurrent Note"));
                given.insert("values".into(), json!({ "note": "added-mid-backup" }));
                vault.add(given, 1_765_000_000_123)?;
                Ok(())
            })
            .unwrap();
    }));
    let (status, j, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup",
            json!({ "path": changed_path.to_str().unwrap(), "password": "edge-password-1" }),
        ),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(j["code"], "vault_changed");
    assert!(!changed_path.exists());

    // 5. Two backups at once to the same destination -> both succeed, destination is valid, no temp files.
    let concurrent_dir = TempDir::new().unwrap();
    let concurrent_path = concurrent_dir.path().join("same.kuvobackup");
    let req_a = app_request(
        Method::POST,
        "kuvo/vault/backup",
        json!({ "path": concurrent_path.to_str().unwrap(), "password": "edge-password-1" }),
    );
    let req_b = app_request(
        Method::POST,
        "kuvo/vault/backup",
        json!({ "path": concurrent_path.to_str().unwrap(), "password": "edge-password-1" }),
    );
    let ((s_a, _, _), (s_b, _, _)) = tokio::join!(
        call_checked(&disp, req_a),
        call_checked(&disp, req_b),
    );
    assert_eq!(s_a, 200);
    assert_eq!(s_b, 200);
    assert_eq!(fs::read_dir(concurrent_dir.path()).unwrap().count(), 1);
    let opened_concurrent = open_file(&concurrent_path, &Password::new("edge-password-1")).unwrap();
    assert_eq!(opened_concurrent.items.len(), 2);

    // 6. Forget wipes staged preview; TTL expiry wipes staged preview.
    let (status, opened, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/open",
            json!({ "path": concurrent_path.to_str().unwrap(), "password": "edge-password-1" }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let token = opened["token"].as_str().unwrap().to_owned();
    let (status, _, _) = call_checked(
        &disp,
        app_request(Method::POST, "kuvo/vault/backup/forget", json!({ "token": token })),
    )
    .await;
    assert_eq!(status, 200);
    let (status, j, _) = call_checked(
        &disp,
        app_request(Method::POST, "kuvo/vault/backup/restore", json!({ "token": token })),
    )
    .await;
    assert_eq!(status, 410);
    assert_eq!(j["code"], "token_expired");

    // Direct TTL check on Backups staging store
    let store = Backups::new();
    let t0 = Instant::now();
    let tok = store
        .insert(
            vec![sample_item("v_ttltest001", Kind::Note, "T", "note", "secret-ttl")],
            t0,
        )
        .unwrap();
    assert_eq!(store.len(), 1);
    assert!(store.take(&tok, t0 + STAGED_TTL).unwrap().is_none());
    assert_eq!(store.len(), 0);

    // 7. Two concurrent restores of the same token -> exactly one succeeds, one gets 410.
    let fresh_dir = TempDir::new().unwrap();
    let (_, fresh_disp) = dispatch_with(fresh_dir.path(), "Concurrent Restore Mac");
    let (_, open_c, _) = call_checked(
        &fresh_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/open",
            json!({ "path": concurrent_path.to_str().unwrap(), "password": "edge-password-1" }),
        ),
    )
    .await;
    let tok_c = open_c["token"].as_str().unwrap().to_owned();
    let ((r1_s, _, _), (r2_s, _, _)) = tokio::join!(
        call_checked(
            &fresh_disp,
            app_request(Method::POST, "kuvo/vault/backup/restore", json!({ "token": tok_c })),
        ),
        call_checked(
            &fresh_disp,
            app_request(Method::POST, "kuvo/vault/backup/restore", json!({ "token": tok_c })),
        ),
    );
    let mut statuses = [r1_s, r2_s];
    statuses.sort();
    assert_eq!(statuses, [200, 410]);

    // 8. Paused vault allows backup, open, and restore and stays paused.
    call_checked(
        &disp,
        app_request(Method::POST, "kuvo/vault/pause", json!({ "paused": true })),
    )
    .await;
    let paused_path = scratch.path().join("paused.kuvobackup");
    let (status, _, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup",
            json!({ "path": paused_path.to_str().unwrap(), "password": "edge-password-1" }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let (_, state_after, _) =
        call_checked(&disp, app_request(Method::GET, "kuvo/vault", Value::Null)).await;
    assert_eq!(state_after["state"]["paused"], true);

    // 9. Locked vault refuses backup, open, restore with 423 vault_locked, while last & forget work.
    let locked_dir = TempDir::new().unwrap();
    {
        let mut vault = Vault::open(locked_dir.path(), false, crate::vault::Launch::default());
        vault.make().unwrap();
        let _ = fs::remove_file(locked_dir.path().join("box/vault/unlock.key"));
    }
    let locked_res = Resident::new_without_safe_store(
        locked_dir.path(),
        locked_dir.path().to_path_buf(),
        locked_dir.path(),
        Some("Locked Mac".into()),
    );
    let mut reg = Registry::new();
    locked_res.register(&mut reg);
    let locked_disp = reg.build(LineTiming::default());

    for (route, body) in [
        ("kuvo/vault/backup", json!({ "path": scratch.path().join("x.kuvobackup").to_str().unwrap(), "password": "edge-password-1" })),
        ("kuvo/vault/backup/open", json!({ "path": paused_path.to_str().unwrap(), "password": "edge-password-1" })),
        ("kuvo/vault/backup/restore", json!({ "token": "bkp_locked" })),
    ] {
        let (status, jl, _) = call_checked(&locked_disp, app_request(Method::POST, route, body)).await;
        assert_eq!(status, 423, "locked vault {route}");
        assert_eq!(jl["code"], "vault_locked");
    }
    let (status, _, _) = call_checked(
        &locked_disp,
        app_request(Method::GET, "kuvo/vault/backup/last", Value::Null),
    )
    .await;
    assert_eq!(status, 200);

    // 10. Relay and SSH callers refused on all 5 routes; unauthenticated local caller refused.
    let paired_relay = || Caller::Paired {
        transport: Transport::Relay,
        pairing: Pairing::verified([7u8; 32], "pair_1".into(), "Remote Mac".into(), true, || true),
    };
    for (method, route, body) in [
        (Method::POST, "kuvo/vault/backup", json!({ "path": paused_path.to_str().unwrap(), "password": "edge-password-1" })),
        (Method::GET, "kuvo/vault/backup/last", Value::Null),
        (Method::POST, "kuvo/vault/backup/open", json!({ "path": paused_path.to_str().unwrap(), "password": "edge-password-1" })),
        (Method::POST, "kuvo/vault/backup/restore", json!({ "token": "bkp_x" })),
        (Method::POST, "kuvo/vault/backup/forget", json!({ "token": "bkp_x" })),
    ] {
        for caller in [
            paired_relay(),
            Caller::Local(Transport::Ssh { internal: false }),
        ] {
            let req = DispatchRequest {
                method: method.clone(),
                path: route.into(),
                headers: HeaderMap::new(),
                body: if body.is_null() {
                    Vec::new().into()
                } else {
                    serde_json::to_vec(&body).unwrap().into()
                },
                caller,
            };
            let (status, j, _) = call_checked(&disp, req).await;
            assert_eq!(status, 403, "{route} must refuse non-local caller");
            assert_eq!(j["code"], "local_only");
        }
    }

    // Unauthenticated local HTTP caller (LocalOrigin::Direct, internal: false) -> 403 clients_only.
    let unauth_req = DispatchRequest {
        method: Method::GET,
        path: "kuvo/vault/backup/last".into(),
        headers: HeaderMap::new(),
        body: Vec::new().into(),
        caller: Caller::Local(Transport::Http {
            origin: LocalOrigin::Direct,
            internal: false,
        }),
    };
    let (status, j, _) = call_checked(&disp, unauth_req).await;
    assert_eq!(status, 403);
    assert_eq!(j["code"], "clients_only");
}

#[test]
fn items_kept_only_on_another_computer_are_reported_in_excluded() {
    use std::collections::HashMap;
    use super::partition_local_and_excluded;
    use crate::vault::Item;

    let make = |id: &str, name: &str, only_on: Option<&str>| Item {
        id: id.into(),
        kind: Kind::Key,
        name: name.into(),
        sites: Vec::new(),
        username: None,
        fields: vec!["key".into()],
        ssh_public_key: None,
        file_name: None,
        readable: None,
        sign_in_only: None,
        created: 1,
        changed: 1,
        used: None,
        origin: None,
        only_on_computer: only_on.map(str::to_owned),
        fleet_setup: None,
        revision: None,
        local_original: None,
    };

    let mut names = HashMap::new();
    names.insert("key_here".into(), "This Mac".into());
    names.insert("key_devbox".into(), "devbox".into());

    let items = vec![
        make("v_shared0001", "Shared Key", None),
        make("v_here000002", "Mac Only Key", Some("here")),
        make("v_herekey003", "Mac Key By Key", Some("key_here")),
        make("v_remote0004", "Devbox Prod Key", Some("key_devbox")),
    ];

    let (local, excluded) = partition_local_and_excluded(items, Some("key_here"), &names);
    assert_eq!(local.len(), 3);
    assert_eq!(excluded.len(), 1);
    assert_eq!(excluded[0].id, "v_remote0004");
    assert_eq!(excluded[0].name, "Devbox Prod Key");
    assert_eq!(excluded[0].computer.as_deref(), Some("devbox"));
}

#[tokio::test]
async fn restore_preserves_everyone_grant_and_combined_broad_plus_scoped_override() {
    let dir = TempDir::new().unwrap();
    let backup_dir = TempDir::new().unwrap();
    create_bot(dir.path(), "bot_strict", "Strict Bot");
    let (_, disp) = dispatch_with(dir.path(), "Grants Mac");

    // Item 1: Login with ONLY Everyone (Ask) -> default Bots must be retired!
    let mut item_everyone = sample_item(
        "v_everyone01",
        Kind::Login,
        "Public Portal",
        "password",
        "fixture-everyone-secret",
    );
    item_everyone.sites = vec!["portal.example.test".into()];
    item_everyone.grants = vec![BackupGrant {
        who: Who::Everyone { everyone: true },
        how: How::Ask,
    }];

    // Item 2: Login with Bots (Own) + bot_strict (Ask) -> BOTH must be kept!
    let mut item_combined = sample_item(
        "v_combined02",
        Kind::Login,
        "Billing",
        "password",
        "fixture-combined-secret",
    );
    item_combined.sites = vec!["billing.example.test".into()];
    item_combined.grants = vec![
        BackupGrant {
            who: Who::Bots { bots: true },
            how: How::Own,
        },
        BackupGrant {
            who: Who::Bot {
                bot: "bot_strict".into(),
            },
            how: How::Ask,
        },
    ];

    let pw = Password::new("grants-test-pass");
    let (sealed, key) = seal_bytes_with_params(
        &sample_payload(vec![item_everyone, item_combined]),
        &pw.validate_for_backup().unwrap(),
        FAST_KDF,
    )
    .unwrap();
    let file = backup_dir.path().join("grants.kuvobackup");
    write_verified_file(&file, &sealed, &key, 2, &AtomicBool::new(false)).unwrap();

    let (status, open_json, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/open",
            json!({ "path": file.to_str().unwrap(), "password": "grants-test-pass" }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let (status, rest_json, _) = call_checked(
        &disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/restore",
            json!({ "token": open_json["token"].as_str().unwrap() }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(rest_json["added"].as_array().unwrap().len(), 2);

    let (_, vault, _) =
        call_checked(&disp, app_request(Method::GET, "kuvo/vault", Value::Null)).await;
    let items = vault["items"].as_array().unwrap();
    let grants = vault["grants"].as_array().unwrap();

    let portal = items.iter().find(|i| i["name"] == "Public Portal").unwrap();
    let portal_grants: Vec<&Value> = grants.iter().filter(|g| g["item"] == portal["id"]).collect();
    assert_eq!(portal_grants.len(), 1);
    assert_eq!(portal_grants[0]["who"], json!({ "everyone": true }));
    assert_eq!(portal_grants[0]["how"], "ask");

    let billing = items.iter().find(|i| i["name"] == "Billing").unwrap();
    let billing_grants: Vec<&Value> = grants.iter().filter(|g| g["item"] == billing["id"]).collect();
    assert_eq!(billing_grants.len(), 2);
    assert!(billing_grants
        .iter()
        .any(|g| g["who"] == json!({ "bots": true }) && g["how"] == "own"));
    assert!(billing_grants
        .iter()
        .any(|g| g["who"] == json!({ "bot": "bot_strict" }) && g["how"] == "ask"));
}

#[tokio::test]
async fn restore_with_nobody_is_atomic_for_every_kind_and_never_grants_default_bots() {
    let src_dir = TempDir::new().unwrap();
    let dst_dir = TempDir::new().unwrap();
    let backup_dir = TempDir::new().unwrap();

    // Generate a real SSH private key on source to put into the backup.
    let (_, src_disp) = dispatch_with(src_dir.path(), "Src Mac");
    let (status, ssh_created, _) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({ "kind": "key", "name": "Temp SSH", "generate": "ed25519" }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let ssh_pub = ssh_created["item"]["sshPublicKey"]
        .as_str()
        .unwrap()
        .to_owned();
    let src_backup = backup_dir.path().join("src-ssh.kuvobackup");
    let (status, _, _) = call_checked(
        &src_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup",
            json!({ "path": src_backup.to_str().unwrap(), "password": "ssh-seed-password" }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let ssh_pem = open_file(&src_backup, &Password::new("ssh-seed-password"))
        .unwrap()
        .items
        .into_iter()
        .next()
        .unwrap()
        .values["private_key"]
        .expose()
        .to_owned();

    // Build a backup containing all 5 kinds where EVERY item resolves to nobody on dst:
    // - Login with missing bot grant
    // - SSH key with missing bot grant
    // - API key with missing bot grant
    // - File with missing project grant
    // - Note with empty grants
    let mut login = sample_item(
        "v_nobodylog1",
        Kind::Login,
        "Private Bank",
        "password",
        "fixture-bank-secret",
    );
    login.sites = vec!["bank.example.test".into()];
    login.grants = vec![BackupGrant {
        who: Who::Bot {
            bot: "bot_missing".into(),
        },
        how: How::Own,
    }];

    let mut ssh = sample_item(
        "v_nobodyssh2",
        Kind::Key,
        "Prod Deploy SSH",
        "private_key",
        &ssh_pem,
    );
    ssh.grants = vec![BackupGrant {
        who: Who::Bot {
            bot: "bot_missing".into(),
        },
        how: How::Own,
    }];

    let mut api = sample_item(
        "v_nobodyapi3",
        Kind::Key,
        "Secret API",
        "key",
        "fixture-api-nobody",
    );
    api.grants = vec![BackupGrant {
        who: Who::Bot {
            bot: "bot_missing".into(),
        },
        how: How::Ask,
    }];

    let mut file = sample_item(
        "v_nobodyfil4",
        Kind::File,
        "Private Cert",
        "file",
        "fixture-cert-nobody",
    );
    file.file_name = Some("private.pem".into());
    file.grants = vec![BackupGrant {
        who: Who::Project {
            project: "/nonexistent/project/path".into(),
        },
        how: How::Own,
    }];

    let mut note = sample_item(
        "v_nobodynot5",
        Kind::Note,
        "Seed Phrase",
        "note",
        "fixture-note-nobody",
    );
    note.grants = vec![];

    let pw = Password::new("nobody-atomic-pw");
    let (sealed, key) = seal_bytes_with_params(
        &sample_payload(vec![login, ssh, api, file, note]),
        &pw.validate_for_backup().unwrap(),
        FAST_KDF,
    )
    .unwrap();
    let backup_file = backup_dir.path().join("nobody-all.kuvobackup");
    write_verified_file(&backup_file, &sealed, &key, 5, &AtomicBool::new(false)).unwrap();

    // Restore onto a brand-new Vault with no bots or projects.
    let (_, dst_disp) = dispatch_with(dst_dir.path(), "Fresh Mac");
    let (status, open_json, _) = call_checked(
        &dst_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/open",
            json!({ "path": backup_file.to_str().unwrap(), "password": "nobody-atomic-pw" }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let (status, rest_json, _) = call_checked(
        &dst_disp,
        app_request(
            Method::POST,
            "kuvo/vault/backup/restore",
            json!({ "token": open_json["token"].as_str().unwrap() }),
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(rest_json["added"].as_array().unwrap().len(), 5);
    assert_eq!(rest_json["failed"].as_array().unwrap().len(), 0);

    // Every item must have ZERO grants!
    let (_, vault, _) =
        call_checked(&dst_disp, app_request(Method::GET, "kuvo/vault", Value::Null)).await;
    assert_eq!(vault["items"].as_array().unwrap().len(), 5);
    assert_eq!(
        vault["grants"].as_array().unwrap().len(),
        0,
        "none of the 5 restored items may have any grant: {}",
        vault["grants"]
    );
    let ssh_item = vault["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "Prod Deploy SSH")
        .unwrap();
    assert_eq!(ssh_item["sshPublicKey"], ssh_pub);

    // Activity must have 5 `added` entries and ZERO `ungranted`/`granted` entries,
    // proving default `My Bots` was NEVER written even momentarily.
    let (status, act, _) = call_checked(
        &dst_disp,
        app_request(Method::GET, "kuvo/vault/activity", Value::Null),
    )
    .await;
    assert_eq!(status, 200);
    let entries = act["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 5);
    assert!(
        entries.iter().all(|e| e["what"] == "added"),
        "expected only `added` activity entries (no temporary grant/ungrant), got: {act}"
    );
}

#[test]
fn fleet_add_with_grants_proposal_carries_explicit_grants_for_all_kinds() {
    let dir = TempDir::new().unwrap();
    let mut vault = super::super::Vault::open_fixture(dir.path());
    vault.make().unwrap();
    let catalogue = super::super::copies::Catalogue::default();

    // 1. Login with explicit empty grants (nobody) must set explicit_grants = true and grants = [].
    let mut login = serde_json::Map::new();
    login.insert("kind".into(), json!("login"));
    login.insert("name".into(), json!("Fleet Bank"));
    login.insert("sites".into(), json!(["bank.example.test"]));
    login.insert("onlyHere".into(), json!(true));
    login.insert("values".into(), json!({ "password": "fixture-fleet-pw" }));
    let proposal = vault
        .prepare_fleet_edit(
            "setup-1",
            "computer-a",
            &catalogue,
            "app".into(),
            super::super::copies::Edit::AddWithGrants(login, vec![]),
        )
        .unwrap();
    assert!(proposal.explicit_grants);
    assert!(proposal.grants.is_empty());

    // 2. Project grant must be tagged with `computer: Some(here)`.
    let mut file = serde_json::Map::new();
    file.insert("kind".into(), json!("file"));
    file.insert("name".into(), json!("Fleet Cert"));
    file.insert("fileName".into(), json!("cert.pem"));
    file.insert("values".into(), json!({ "file": "fixture-fleet-cert" }));
    let proposal_proj = vault
        .prepare_fleet_edit(
            "setup-1",
            "computer-a",
            &catalogue,
            "app".into(),
            super::super::copies::Edit::AddWithGrants(
                file,
                vec![(
                    Who::Project {
                        project: "/tmp/my-proj".into(),
                    },
                    How::Ask,
                )],
            ),
        )
        .unwrap();
    assert!(proposal_proj.explicit_grants);
    assert_eq!(proposal_proj.grants.len(), 1);
    assert_eq!(proposal_proj.grants[0].computer.as_deref(), Some("computer-a"));
    assert!(proposal_proj.grants[0].how == How::Ask);
}
