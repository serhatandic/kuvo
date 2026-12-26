use std::{
    collections::BTreeMap,
    io::{Cursor, Seek, SeekFrom, Write},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use http::{HeaderMap, Method};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Pairing, Registry, Transport};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{
    Imports, STAGED_TTL, StagedLogin,
    csv::{self, CsvError},
    formats::{self, Format, ImportError, MAX_FILE_BYTES, ParsedExport, Source, canonical_site},
};
use crate::vault::{Resident, Secret, Vault};

fn expect_err(result: Result<ParsedExport, ImportError>) -> ImportError {
    match result {
        Err(error) => error,
        Ok(parsed) => panic!(
            "expected import error, got {} {} with {} logins",
            parsed.source.as_str(),
            parsed.format.as_str(),
            parsed.logins.len()
        ),
    }
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    buf.into_inner()
}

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

fn dispatch_with(
    home: &Path,
) -> (Arc<Resident>, Dispatcher) {
    let resident = Resident::new_fixture(home, home.to_path_buf(), home, Some("Test Mac".into()));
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

// ============================================================================
// CSV parser tests
// ============================================================================

#[test]
fn thousands_of_one_name_are_numbered_on_from_the_last() {
    let mut names = std::collections::HashSet::from(["shop".to_owned(), "shop (3)".to_owned()]);
    let mut next = 2;
    for wanted in (2..20_000).filter(|n| *n != 3) {
        let name = super::numbered_name("Shop", None, &names, &mut next);
        assert_eq!(name, format!("Shop ({wanted})"));
        names.insert(name.to_lowercase());
    }
    assert_eq!(super::unique_name("Shop", Some("sam"), &names), "Shop (sam)");
    assert_eq!(super::unique_name("Shop", None, &names), "Shop (20000)");
}

#[test]
fn csv_handles_bom_crlf_quotes_embedded_newlines_and_exact_password_whitespace() {
    let input = "\u{FEFF}a,b,c\r\n\"hello, \"\"world\"\"\",\"line1\r\nline2\",  lead-and-trail  \r\nplain,quote\"inside,\"\"\r\n";
    let rows = csv::parse(input).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0][0].as_str(), "a");
    assert_eq!(rows[1][0].as_str(), "hello, \"world\"");
    assert_eq!(rows[1][1].as_str(), "line1\r\nline2");
    assert_eq!(rows[1][2].as_str(), "  lead-and-trail  ");
    assert_eq!(rows[2][1].as_str(), "quote\"inside");
    assert_eq!(rows[2][2].as_str(), "");
}

#[test]
fn csv_rejects_unclosed_quote() {
    assert_eq!(csv::parse("a,b\n\"unclosed,val").unwrap_err(), CsvError::UnclosedQuote);
}

// ============================================================================
// Format parser tests (all supported apps + encrypted + unsupported)
// ============================================================================

#[test]
fn bitwarden_json_parses_logins_skips_trash_and_other_kinds_and_counts_left_out_fields() {
    let fixture = json!({
        "encrypted": false,
        "folders": [{ "id": "f1", "name": "Work" }],
        "items": [
            {
                "id": "1",
                "type": 1,
                "name": "GitHub — Work",
                "notes": "Recovery codes inside",
                "fields": [{ "name": "Org", "value": "Acme", "type": 0 }],
                "deletedDate": null,
                "login": {
                    "uris": [
                        { "uri": "androidapp://com.github.android" },
                        { "uri": "https://GitHub.com/login" },
                        { "uri": "https://gist.github.com/" }
                    ],
                    "username": "octo@acme.test",
                    "password": "  P@ss\"wörd 🔐  ",
                    "totp": "otpauth://totp/GitHub:octo?secret=FAKE"
                }
            },
            {
                "id": "2",
                "type": 1,
                "name": "Trashed Login",
                "deletedDate": "2026-01-01T00:00:00.000Z",
                "login": { "uris": [{ "uri": "https://old.example" }], "username": "u", "password": "pw-trashed" }
            },
            {
                "id": "3",
                "type": 1,
                "name": "Archived Login",
                "archivedDate": "2026-02-01T00:00:00.000Z",
                "login": { "uris": [{ "uri": "https://arch.example" }], "username": "u", "password": "pw-archived" }
            },
            { "id": "4", "type": 2, "name": "Note" },
            { "id": "5", "type": 3, "name": "Card" },
            { "id": "6", "type": 4, "name": "Identity" },
            { "id": "7", "type": 5, "name": "SSH Key" }
        ]
    });
    let parsed = formats::parse_bytes(fixture.to_string().as_bytes()).unwrap();
    assert_eq!(parsed.source, Source::Bitwarden);
    assert_eq!(parsed.format, Format::Json);
    assert_eq!(parsed.logins.len(), 1);
    let login = &parsed.logins[0];
    assert_eq!(login.name, "GitHub — Work");
    assert_eq!(login.sites, vec!["github.com", "gist.github.com"]);
    assert_eq!(login.username.as_deref(), Some("octo@acme.test"));
    // Exact characters including leading/trailing spaces, quote, and Unicode.
    assert_eq!(login.password.as_ref().unwrap().expose(), "  P@ss\"wörd 🔐  ");
    assert_eq!(parsed.skipped.notes, 1);
    assert_eq!(parsed.skipped.cards, 1);
    assert_eq!(parsed.skipped.identities, 1);
    assert_eq!(parsed.skipped.other, 1);
    assert_eq!(parsed.skipped.archived_or_trashed, 2);
    assert_eq!(parsed.skipped.total, 4);
    assert_eq!(parsed.left_out_fields.totp, 1);
    assert_eq!(parsed.left_out_fields.notes, 1);
    assert_eq!(parsed.left_out_fields.custom_fields, 1);
}

#[test]
fn bitwarden_encrypted_json_with_and_without_password_is_refused_with_code() {
    let with_password = json!({
        "encrypted": true,
        "passwordProtected": true,
        "salt": "fake",
        "kdfType": 0,
        "kdfIterations": 600000,
        "encKeyValidation_DO_NOT_EDIT": "2.fake",
        "data": "2.ciphertext"
    });
    let err = expect_err(formats::parse_bytes(with_password.to_string().as_bytes()));
    assert_eq!(err.status, 400);
    assert_eq!(err.code, "encrypted_export");
    assert_eq!(err.source, Some("bitwarden"));

    let account_restricted = json!({
        "encrypted": true,
        "encKeyValidation_DO_NOT_EDIT": "2.fake",
        "folders": [],
        "items": [{ "type": 1, "name": "2.enc" }]
    });
    let err2 = expect_err(formats::parse_bytes(account_restricted.to_string().as_bytes()));
    assert_eq!(err2.status, 400);
    assert_eq!(err2.code, "encrypted_export");
    assert_eq!(err2.source, Some("bitwarden"));
}

#[test]
fn bitwarden_csv_personal_and_organization_parse_cleanly() {
    let personal = "\u{FEFF}folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\r\n\
        Work,0,login,\"Linear\",\"Multi\r\nline note\",\"k: v\",0,\"https://linear.app,https://api.linear.app\",ops@acme.test,\"pw,\"\"exact\"\"\",JBSWY3DP\r\n\
        ,0,note,\"Wi-Fi\",\"secret\",,,\"\",\"\",\"\",\"\"\r\n";
    let parsed = formats::parse_bytes(personal.as_bytes()).unwrap();
    assert_eq!(parsed.source, Source::Bitwarden);
    assert_eq!(parsed.format, Format::Csv);
    assert_eq!(parsed.logins.len(), 1);
    assert_eq!(parsed.logins[0].sites, vec!["linear.app", "api.linear.app"]);
    assert_eq!(parsed.logins[0].password.as_ref().unwrap().expose(), "pw,\"exact\"");
    assert_eq!(parsed.skipped.notes, 1);
    assert_eq!(parsed.left_out_fields.totp, 1);
    assert_eq!(parsed.left_out_fields.notes, 1);
    assert_eq!(parsed.left_out_fields.custom_fields, 1);

    let org = "collections,type,name,notes,fields,reprompt,archivedDate,login_uri,login_username,login_password,login_totp\n\
        Ops,login,Stripe,,,0,,https://dashboard.stripe.com,billing@acme.test,stripe-pass,\n\
        Ops,login,Old,,,0,2026-01-01,https://old.example,u,p,\n";
    let parsed_org = formats::parse_bytes(org.as_bytes()).unwrap();
    assert_eq!(parsed_org.source, Source::Bitwarden);
    assert_eq!(parsed_org.logins.len(), 1);
    assert_eq!(parsed_org.logins[0].name, "Stripe");
    assert_eq!(parsed_org.skipped.archived_or_trashed, 1);
}

#[test]
fn onepassword_1pux_parses_logins_skips_archived_and_other_categories() {
    let export_data = json!({
        "accounts": [{
            "vaults": [{
                "attrs": { "uuid": "v1", "name": "Personal", "type": "P" },
                "items": [
                    {
                        "uuid": "i1",
                        "categoryUuid": "001",
                        "state": "active",
                        "overview": {
                            "title": "Cloudflare",
                            "url": "https://dash.cloudflare.com/login",
                            "urls": [
                                { "label": "app", "url": "androidapp://com.cloudflare.app" },
                                { "label": "docs", "url": "https://developers.cloudflare.com" }
                            ]
                        },
                        "details": {
                            "loginFields": [
                                { "name": "email", "value": "ops@acme.test", "fieldType": "T", "designation": "username" },
                                { "name": "pass", "value": "cf-s3cr3t!", "fieldType": "P", "designation": "password" }
                            ],
                            "notesPlain": "Account ID 1234",
                            "sections": [{
                                "title": "Security",
                                "fields": [
                                    { "title": "One-time password", "value": { "totp": "otpauth://totp/CF?secret=FAKE" } },
                                    { "title": "PIN", "value": { "concealed": "9999" } }
                                ]
                            }]
                        }
                    },
                    {
                        "uuid": "i2",
                        "categoryUuid": "001",
                        "state": "archived",
                        "overview": { "title": "Archived CF", "url": "https://old.cf.test" },
                        "details": { "loginFields": [] }
                    },
                    { "uuid": "i3", "categoryUuid": "002", "state": "active", "overview": { "title": "Visa" }, "details": {} },
                    { "uuid": "i4", "categoryUuid": "003", "state": "active", "overview": { "title": "Note" }, "details": {} },
                    { "uuid": "i5", "categoryUuid": "004", "state": "active", "overview": { "title": "Me" }, "details": {} },
                    { "uuid": "i6", "categoryUuid": "114", "state": "active", "overview": { "title": "SSH" }, "details": {} }
                ]
            }]
        }]
    });
    let archive = zip_bytes(&[
        ("export.attributes", br#"{"version":3,"description":"1Password Unencrypted Export"}"#),
        ("export.data", export_data.to_string().as_bytes()),
    ]);
    let parsed = formats::parse_bytes(&archive).unwrap();
    assert_eq!(parsed.source, Source::OnePassword);
    assert_eq!(parsed.format, Format::OnePux);
    assert_eq!(parsed.logins.len(), 1);
    assert_eq!(parsed.logins[0].name, "Cloudflare");
    assert_eq!(parsed.logins[0].sites, vec!["dash.cloudflare.com", "developers.cloudflare.com"]);
    assert_eq!(parsed.logins[0].username.as_deref(), Some("ops@acme.test"));
    assert_eq!(parsed.logins[0].password.as_ref().unwrap().expose(), "cf-s3cr3t!");
    assert_eq!(parsed.skipped.cards, 1);
    assert_eq!(parsed.skipped.notes, 1);
    assert_eq!(parsed.skipped.identities, 1);
    assert_eq!(parsed.skipped.other, 1);
    assert_eq!(parsed.skipped.archived_or_trashed, 1);
    assert_eq!(parsed.skipped.total, 4);
    assert_eq!(parsed.left_out_fields.totp, 1);
    assert_eq!(parsed.left_out_fields.notes, 1);
    assert_eq!(parsed.left_out_fields.custom_fields, 1);
}

#[test]
fn onepassword_csv_parses_standard_and_website_variants() {
    let csv_text = "Title,Url,Username,Password,OTPAuth,Favorite,Archived,Tags,Notes\n\
        Figma,https://figma.com,design@acme.test,figma-pass,otpauth://totp/F,false,false,Design,Team note\n\
        Retired,https://old.example,u,p,,false,true,,\n";
    let parsed = formats::parse_bytes(csv_text.as_bytes()).unwrap();
    assert_eq!(parsed.source, Source::OnePassword);
    assert_eq!(parsed.format, Format::Csv);
    assert_eq!(parsed.logins.len(), 1);
    assert_eq!(parsed.logins[0].name, "Figma");
    assert_eq!(parsed.logins[0].sites, vec!["figma.com"]);
    assert_eq!(parsed.skipped.archived_or_trashed, 1);
    assert_eq!(parsed.left_out_fields.totp, 1);
    assert_eq!(parsed.left_out_fields.notes, 1);

    let website_variant = "Title,Website,Username,Password\nPostHog,https://us.posthog.com,ops@acme.test,ph-pass\n";
    let parsed2 = formats::parse_bytes(website_variant.as_bytes()).unwrap();
    assert_eq!(parsed2.source, Source::OnePassword);
    assert_eq!(parsed2.logins.len(), 1);
    assert_eq!(parsed2.logins[0].sites, vec!["us.posthog.com"]);
}

#[test]
fn proton_pass_zip_json_csv_and_pgp_refusals() {
    let data_json = json!({
        "version": "1.30.0",
        "userId": "u1",
        "vaults": {
            "share1": {
                "name": "Personal",
                "items": [
                    {
                        "itemId": "p1",
                        "state": 1,
                        "data": {
                            "type": "login",
                            "metadata": { "name": "Namecheap", "note": "PIN 42" },
                            "content": {
                                "itemEmail": "domains@acme.test",
                                "itemUsername": "acme",
                                "password": "nc-password",
                                "urls": ["https://namecheap.com/myaccount"],
                                "totpUri": "otpauth://totp/NC?secret=FAKE"
                            },
                            "extraFields": [{ "fieldName": "Q1", "type": "text", "data": { "content": "answer" } }]
                        }
                    },
                    {
                        "itemId": "p2",
                        "state": 1,
                        "data": {
                            "type": "login",
                            "metadata": { "name": "Username Only" },
                            "content": {
                                "itemEmail": "",
                                "itemUsername": "justuser",
                                "password": "u-password",
                                "urls": ["https://onlyuser.test"]
                            }
                        }
                    },
                    {
                        "itemId": "p3",
                        "state": 2,
                        "data": {
                            "type": "login",
                            "metadata": { "name": "Trashed" },
                            "content": { "itemEmail": "a@b", "password": "old", "urls": ["https://x.test"] }
                        }
                    },
                    { "itemId": "p4", "state": 1, "data": { "type": "creditCard", "metadata": { "name": "Card" } } },
                    { "itemId": "p5", "state": 1, "data": { "type": "identity", "metadata": { "name": "ID" } } },
                    { "itemId": "p6", "state": 1, "data": { "type": "note", "metadata": { "name": "Note" } } },
                    { "itemId": "p7", "state": 1, "data": { "type": "alias", "metadata": { "name": "Alias" } } }
                ]
            }
        }
    });

    // 1. Proton Pass ZIP
    let zip = zip_bytes(&[("Proton Pass/data.json", data_json.to_string().as_bytes())]);
    let from_zip = formats::parse_bytes(&zip).unwrap();
    assert_eq!(from_zip.source, Source::ProtonPass);
    assert_eq!(from_zip.format, Format::Zip);
    assert_eq!(from_zip.logins.len(), 2);
    assert_eq!(from_zip.logins[0].username.as_deref(), Some("domains@acme.test"));
    assert_eq!(from_zip.logins[1].username.as_deref(), Some("justuser"));
    assert_eq!(from_zip.skipped.cards, 1);
    assert_eq!(from_zip.skipped.identities, 1);
    assert_eq!(from_zip.skipped.notes, 1);
    assert_eq!(from_zip.skipped.other, 1);
    assert_eq!(from_zip.skipped.archived_or_trashed, 1);
    assert_eq!(from_zip.left_out_fields.totp, 1);
    assert_eq!(from_zip.left_out_fields.notes, 1);
    assert_eq!(from_zip.left_out_fields.custom_fields, 1);

    // 2. Standalone JSON
    let from_json = formats::parse_bytes(data_json.to_string().as_bytes()).unwrap();
    assert_eq!(from_json.source, Source::ProtonPass);
    assert_eq!(from_json.format, Format::Json);
    assert_eq!(from_json.logins.len(), 2);

    // 3. Proton Pass CSV
    let csv_text = "name,url,email,username,password,note,totp,vault\n\
        Vercel,https://vercel.com,ops@acme.test,,vercel-pass,my note,otpauth://totp/V,Work\n";
    let from_csv = formats::parse_bytes(csv_text.as_bytes()).unwrap();
    assert_eq!(from_csv.source, Source::ProtonPass);
    assert_eq!(from_csv.format, Format::Csv);
    assert_eq!(from_csv.logins.len(), 1);
    assert_eq!(from_csv.logins[0].sites, vec!["vercel.com"]);

    // 4. PGP-encrypted ZIP
    let pgp_zip = zip_bytes(&[("Proton Pass/data.pgp", b"-----BEGIN PGP MESSAGE-----\nfake\n-----END PGP MESSAGE-----")]);
    let err = expect_err(formats::parse_bytes(&pgp_zip));
    assert_eq!(err.code, "encrypted_export");
    assert_eq!(err.source, Some("proton-pass"));

    // 5. Standalone armored PGP
    let err2 = expect_err(formats::parse_bytes(b"-----BEGIN PGP MESSAGE-----\nfake\n-----END PGP MESSAGE-----"));
    assert_eq!(err2.code, "encrypted_export");
    assert_eq!(err2.source, Some("proton-pass"));
}

#[test]
fn unsupported_content_and_empty_files_return_plain_refusals() {
    let err = expect_err(formats::parse_bytes(b"hello world this is not a password export"));
    assert_eq!(err.code, "unsupported_format");
    assert!(err.message.contains("1Password"));
    assert!(err.message.contains("Bitwarden"));
    assert!(err.message.contains("Proton Pass"));

    assert_eq!(expect_err(formats::parse_bytes(b"")).code, "file_empty");
    assert_eq!(expect_err(formats::parse_bytes("\u{FEFF}   \r\n".as_bytes())).code, "file_empty");
}

// ============================================================================
// File & ZIP security edge cases
// ============================================================================

#[test]
fn zip_path_traversal_and_zip_bomb_are_refused() {
    let traversal = zip_bytes(&[("../export.data", br#"{"accounts":[]}"#)]);
    let err = expect_err(formats::parse_bytes(&traversal));
    assert_eq!(err.code, "corrupt_file");
    assert!(err.message.contains("unsafe file path"));

    // 2 MiB of zeros compresses to ~2 KiB (> 200x ratio) -> triggers zip bomb guard.
    let zeros = vec![b'0'; 2 * 1024 * 1024];
    let bomb = zip_bytes(&[("export.data", &zeros)]);
    let err2 = expect_err(formats::parse_bytes(&bomb));
    assert_eq!(err2.code, "corrupt_file");
    assert!(err2.message.contains("safety limit"));
}

#[test]
fn ten_thousand_logins_parse_cleanly() {
    let mut csv = String::from("Title,Url,Username,Password,OTPAuth,Favorite,Archived,Tags,Notes\n");
    for i in 0..10_000 {
        csv.push_str(&format!("Site {i},https://site{i}.example.test,user{i}@example.test,pass-{i:05},,,,\n"));
    }
    let parsed = formats::parse_bytes(csv.as_bytes()).unwrap();
    assert_eq!(parsed.logins.len(), 10_000);
    assert_eq!(parsed.logins[9_999].name, "Site 9999");
}

#[test]
fn file_system_edge_cases_missing_dir_too_big_and_unreadable() {
    let dir = TempDir::new().unwrap();
    // Missing file
    assert_eq!(
        expect_err(formats::read_file(&dir.path().join("nope.json"))).code,
        "file_not_found"
    );
    // Relative path
    assert_eq!(
        expect_err(formats::read_file(Path::new("relative.json"))).code,
        "invalid_path"
    );
    // Directory instead of file
    assert_eq!(
        expect_err(formats::read_file(dir.path())).code,
        "invalid_path"
    );
    // Empty file on disk
    let empty = dir.path().join("empty.json");
    std::fs::write(&empty, b"").unwrap();
    assert_eq!(expect_err(formats::read_file(&empty)).code, "file_empty");

    // File exceeding 50 MiB limit (sparse seeked file so it takes almost no disk blocks)
    let big = dir.path().join("huge.json");
    let mut f = std::fs::File::create(&big).unwrap();
    f.seek(SeekFrom::Start(MAX_FILE_BYTES)).unwrap();
    f.write_all(b"x").unwrap();
    drop(f);
    let err = expect_err(formats::read_file(&big));
    assert_eq!(err.status, 413);
    assert_eq!(err.code, "file_too_large");

    // Wrong file extension still detected by content
    let disguised = dir.path().join("export.txt");
    std::fs::write(&disguised, r#"{"encrypted":false,"items":[]}"#).unwrap();
    let parsed = formats::read_file(&disguised).unwrap();
    assert_eq!(parsed.source, Source::Bitwarden);
    assert_eq!(parsed.logins.len(), 0);

    // Unreadable file (Unix non-root)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = dir.path().join("no-read.json");
        std::fs::write(&locked, r#"{"encrypted":false,"items":[]}"#).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let res = formats::read_file(&locked);
        let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600));
        if let Err(e) = res {
            assert_eq!(e.code, "file_unreadable");
        }
    }
}

#[test]
fn null_json_fields_never_break_parsing_across_formats() {
    let bw = json!({
        "encrypted": false,
        "items": [
            { "type": 1, "name": "Null Fields", "notes": null, "fields": null, "login": null },
            { "type": 1, "name": "Good", "fields": null, "login": { "uris": [{ "uri": "https://good.test" }], "username": "u", "password": "good-password" } }
        ]
    });
    let p1 = formats::parse_bytes(bw.to_string().as_bytes()).unwrap();
    assert_eq!(p1.logins.len(), 2);
    assert_eq!(p1.logins[1].name, "Good");

    let onepux = json!({
        "accounts": [{
            "vaults": [{
                "items": [
                    { "categoryUuid": "001", "state": "active", "overview": { "title": "Minimal", "url": "https://min.test", "urls": null }, "details": { "loginFields": null, "sections": null } }
                ]
            }]
        }]
    });
    let z = zip_bytes(&[("export.data", onepux.to_string().as_bytes())]);
    let p2 = formats::parse_bytes(&z).unwrap();
    assert_eq!(p2.logins.len(), 1);
    assert_eq!(p2.logins[0].sites, vec!["min.test"]);

    let proton = json!({
        "vaults": {
            "v1": {
                "items": [
                    { "state": 1, "data": { "type": "login", "metadata": { "name": "P", "note": null }, "content": { "urls": ["https://p.test"], "password": "proton-password" }, "extraFields": null } }
                ]
            }
        }
    });
    let p3 = formats::parse_bytes(proton.to_string().as_bytes()).unwrap();
    assert_eq!(p3.logins.len(), 1);
}

#[test]
fn canonical_site_matches_different_spellings() {
    assert_eq!(canonical_site("www.github.com"), "github.com");
    assert_eq!(canonical_site("GitHub.COM."), "github.com");
    assert_eq!(canonical_site("dash.cloudflare.com"), "dash.cloudflare.com");
}

#[test]
fn staged_imports_expire_after_ten_minutes() {
    let imports = Imports::new();
    let start = Instant::now();
    let mut items = BTreeMap::new();
    items.insert(
        "i_1".into(),
        StagedLogin {
            extra: None,
            name: "Example".into(),
            sites: vec!["example.test".into()],
            had_app_uri: false,
            username: Some("u".into()),
            password: Some(Secret::new("secret-pw".into())),
        },
    );
    let token = imports.insert(items, start).unwrap();
    assert_eq!(imports.len(), 1);
    // Expired at start + 10m + 1s
    assert!(imports.take(&token, start + STAGED_TTL + Duration::from_secs(1)).unwrap().is_none());
    assert_eq!(imports.len(), 0);
}

// ============================================================================
// Route & Vault lifecycle tests (via real Resident + Dispatcher + contract check)
// ============================================================================

#[tokio::test]
async fn moving_fifteen_conflicting_logins_does_not_use_the_apps_comparisons() {
    let dir = TempDir::new().unwrap();
    let (resident, dispatcher) = dispatch_with(dir.path());
    let mut ids = Vec::new();
    for n in 0..16 {
        let (code, result, _) = call_checked(&dispatcher, app_request(Method::POST, "kuvo/vault/items",
            json!({"name":format!("site {n}"), "kind":"login", "sites":[format!("site{n}.example")],
                   "username":"tester", "values":{"password":"saved"}}))).await;
        assert_eq!(code, 200);
        ids.push(result["item"]["id"].as_str().unwrap().to_owned());
    }
    let ask = |id: &str, password: &str| app_request(Method::POST, &format!("kuvo/vault/items/{id}/same"),
        json!({"values":{"password": password}}));
    for (index, id) in ids.iter().enumerate() {
        let password = if index < 15 { "different" } else { "saved" };
        assert_eq!(resident.matches_moved_login(id, password).unwrap(), index == 15);
    }
    for id in &ids[..10] {
        assert_eq!(call_checked(&dispatcher, ask(id, "different")).await.0, 200);
    }
    assert_eq!(call_checked(&dispatcher, ask(&ids[0], "saved")).await.0, 429);
    assert!(resident.matches_moved_login(&ids[0], "saved").unwrap());
}

#[tokio::test]
async fn routes_handle_partial_failures_duplicates_grants_concurrent_reads_and_no_password_leaks() {
    let dir = TempDir::new().unwrap();
    let (resident, dispatcher) = dispatch_with(dir.path());

    // Pre-populate Vault with one existing login (`github.com`, `octo@example.com`).
    let existing = app_request(
        Method::POST,
        "kuvo/vault/items",
        json!({
            "kind": "login",
            "name": "GitHub",
            "sites": ["github.com"],
            "username": "octo@example.com",
            "values": { "password": "already-saved-secret" }
        }),
    );
    let (status, _, _) = call_checked(&dispatcher, existing).await;
    assert_eq!(status, 200);

    // Build an export with:
    // 1. GitHub with different URL spelling & username casing -> alreadyInVault: true
    // 2. Cloudflare -> good
    // 3. Old Staging -> missing password -> fails cleanly without stopping others
    // 4. Mobile Only -> only androidapp:// -> fails cleanly without stopping others
    // 5. No Site -> empty URL -> fails cleanly
    // 6. Duplicate Login twice -> second marked duplicateInFile: true; adding both adds once
    // 7. Another account also named "GitHub" (different username) -> disambiguated cleanly
    let export_path = dir.path().join("bw-export.json");
    let export = json!({
        "encrypted": false,
        "items": [
            {
                "type": 1, "name": "GitHub",
                "login": { "uris": [{ "uri": "HTTPS://WWW.GitHub.COM:443/login?next=1" }], "username": "Octo@Example.com", "password": "pw-duplicate-vault" }
            },
            {
                "type": 1, "name": "Cloudflare",
                "login": { "uris": [{ "uri": "https://dash.cloudflare.com" }], "username": "ops@acme.test", "password": "pw-cloudflare-exact!" }
            },
            {
                "type": 1, "name": "Old Staging",
                "login": { "uris": [{ "uri": "https://staging.acme.internal" }], "username": "admin", "password": "" }
            },
            {
                "type": 1, "name": "Mobile Only",
                "login": { "uris": [{ "uri": "androidapp://com.example.app" }], "username": "mob", "password": "pw-mobile-only" }
            },
            {
                "type": 1, "name": "No Site",
                "login": { "uris": [], "username": "anon", "password": "pw-no-site-at-all" }
            },
            {
                "type": 1, "name": "Linear",
                "login": { "uris": [{ "uri": "https://linear.app" }], "username": "ops@acme.test", "password": "pw-linear-first" }
            },
            {
                "type": 1, "name": "Linear",
                "login": { "uris": [{ "uri": "https://www.linear.app/login" }], "username": "OPS@acme.test", "password": "pw-linear-second" }
            },
            {
                "type": 1, "name": "GitHub",
                "login": { "uris": [{ "uri": "https://github.com" }], "username": "bot@acme.test", "password": "pw-github-bot-acct" }
            }
        ]
    });
    std::fs::write(&export_path, export.to_string()).unwrap();

    // Two concurrent reads at once both get independent tokens.
    let (s1, r1, text1) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/read", json!({ "path": export_path })),
    )
    .await;
    assert_eq!(s1, 200);
    // No password ever appears in read reply!
    for secret in ["pw-duplicate-vault", "pw-cloudflare-exact!", "pw-mobile-only", "pw-no-site-at-all", "pw-linear-first", "pw-linear-second", "pw-github-bot-acct"] {
        assert!(!text1.contains(secret), "password leaked in read reply: {secret}");
    }
    let items = r1["items"].as_array().unwrap();
    assert_eq!(items.len(), 8);
    assert_eq!(items[0]["alreadyInVault"], false);
    assert_eq!(items[0]["credentialConflict"], true);
    assert_eq!(items[1]["alreadyInVault"], false);
    assert!(items[3].get("site").is_none());
    assert!(items[4].get("site").is_none());
    assert_eq!(items[5]["duplicateInFile"], false);
    assert_eq!(items[6]["duplicateInFile"], false);
    assert_eq!(items[6]["credentialConflict"], true);
    assert_eq!(items[7]["alreadyInVault"], false);

    let (s2, r2, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/read", json!({ "path": export_path })),
    )
    .await;
    assert_eq!(s2, 200);
    assert_ne!(r1["token"], r2["token"]);

    // Forgetting token 2 leaves token 1 intact.
    let (sf, _, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/forget", json!({ "token": r2["token"] })),
    )
    .await;
    assert_eq!(sf, 200);
    let (s_old, old_body, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/add", json!({ "token": r2["token"], "ids": ["i_2"] })),
    )
    .await;
    assert_eq!(s_old, 410);
    assert_eq!(old_body["code"], "token_expired");

    // A bot no computer has gets nothing, and what was read stays to pick again.
    let gone = json!({ "token": r1["token"], "ids": ["i_2"], "who": [{ "bot": "bot_alpha" }] });
    let (status, refused, _) = call_checked(&dispatcher, app_request(Method::POST, "kuvo/vault/import/add", gone)).await;
    assert_eq!((status, &refused["code"]), (400, &json!("bot_gone")));
    std::fs::create_dir_all(dir.path().join("bots/bot_alpha")).unwrap();
    std::fs::write(dir.path().join("bots/bot_alpha/bot.json"), r#"{"kuvo":1,"id":"bot_alpha","name":"Alpha"}"#).unwrap();
    std::fs::write(dir.path().join("bots/bot_alpha/session"), "ses_alpha").unwrap();

    // Add a mix of valid, invalid, duplicate, and colliding-name items with scoped ask-first grant.
    let (sa, add_body, add_text) = call_checked(
        &dispatcher,
        app_request(
            Method::POST,
            "kuvo/vault/import/add",
            json!({
                "token": r1["token"],
                "ids": ["i_1", "i_2", "i_3", "i_4", "i_5", "i_6", "i_7", "i_8"],
                "who": [{ "bot": "bot_alpha" }],
                "askFirst": true
            }),
        ),
    )
    .await;
    assert_eq!(sa, 200);
    for secret in ["pw-cloudflare-exact!", "pw-linear-first", "pw-github-bot-acct"] {
        assert!(!add_text.contains(secret), "password leaked in add reply");
    }
    let added = add_body["added"].as_array().unwrap();
    let failed = add_body["failed"].as_array().unwrap();
    assert_eq!(added.len(), 3); // Cloudflare, Linear (1st), GitHub (bot@acme.test)
    assert_eq!(failed.len(), 5); // GitHub dup, Old Staging, Mobile Only, No Site, Linear (2nd)
    assert_eq!(added[0]["name"], "Cloudflare");
    assert_eq!(added[1]["name"], "Linear");
    assert_eq!(added[2]["name"], "GitHub (bot@acme.test)");
    assert!(failed.iter().any(|f| f["reason"].as_str().unwrap().contains("Old Staging has no password in it")));
    assert!(failed.iter().any(|f| f["reason"].as_str().unwrap().contains("Mobile Only has only an app address")));
    assert!(failed.iter().any(|f| f["reason"].as_str().unwrap().contains("No Site has no website address")));

    // Token 1 was dropped automatically after the successful add.
    let (s_replay, replay_body, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/add", json!({ "token": r1["token"], "ids": ["i_2"] })),
    )
    .await;
    assert_eq!(s_replay, 410);
    assert_eq!(replay_body["code"], "token_expired");

    // Verify grants: only bot_alpha with how: "ask" (default bots retired!).
    let cf_id = added[0]["id"].as_str().unwrap();
    let grants = resident.with_vault_now(|v| v.grants()).unwrap();
    let cf_grants: Vec<_> = grants.iter().filter(|g| g.item == cf_id).collect();
    assert_eq!(cf_grants.len(), 1);
    assert!(cf_grants[0].how == crate::vault::How::Ask);
    assert!(cf_grants[0].who == crate::vault::Who::Bot { bot: "bot_alpha".into() });

    // Verify saved password exact value in vault.
    let vals = resident.with_vault_now(|v| v.values(cf_id)).unwrap();
    assert_eq!(vals.get("password").unwrap().expose(), "pw-cloudflare-exact!");

    // Verify no password in activity journal.
    let (_, act, act_text) = call_checked(
        &dispatcher,
        app_request(Method::GET, "kuvo/vault/activity", Value::Null),
    )
    .await;
    assert!(act["entries"].is_array());
    assert!(!act_text.contains("pw-cloudflare-exact!"));
    // Who may use it went with the add: it was never open to My Bots and narrowed afterwards,
    // so its history is its add alone (no permission taken away or given after it).
    let cf_history: Vec<&str> = act["entries"].as_array().unwrap().iter()
        .filter(|entry| entry["item"] == cf_id)
        .map(|entry| entry["what"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(cf_history, ["added"]);
}

#[tokio::test]
async fn relay_and_ssh_callers_are_refused_and_locked_and_paused_vaults_behave_properly() {
    let dir = TempDir::new().unwrap();
    let (_, dispatcher) = dispatch_with(dir.path());
    let export_path = dir.path().join("simple.json");
    std::fs::write(
        &export_path,
        r#"{"encrypted":false,"items":[{"type":1,"name":"Stripe","login":{"uris":[{"uri":"https://stripe.com"}],"username":"u","password":"stripe-password"}}]}"#,
    )
    .unwrap();

    // A real paired desktop calling over the relay passes dispatcher admission
    // and vault client auth, so our handler's `on_this_computer` guard must refuse it.
    let paired_relay = || Caller::Paired {
        transport: Transport::Relay,
        pairing: Pairing::verified([7u8; 32], "pair_1".into(), "Other Mac".into(), true, || true),
    };
    for (path, body) in [
        ("kuvo/vault/import/read", json!({ "path": export_path })),
        ("kuvo/vault/import/add", json!({ "token": "imp_x", "ids": ["i_1"] })),
        ("kuvo/vault/import/forget", json!({ "token": "imp_x" })),
    ] {
        for caller in [
            paired_relay(),
            Caller::Local(Transport::Ssh { internal: false }),
        ] {
            let req = DispatchRequest {
                method: Method::POST,
                path: path.into(),
                headers: HeaderMap::new(),
                body: serde_json::to_vec(&body).unwrap().into(),
                caller,
            };
            let (status, json, _) = call_checked(&dispatcher, req).await;
            assert_eq!(status, 403);
            assert_eq!(json["code"], "local_only");
            assert_eq!(json["message"], super::LOCAL_ONLY_MESSAGE);
            assert!(json.get("items").is_none() && json.get("token").is_none());
        }

        // Unauthenticated local HTTP caller (not the app) is also refused.
        let direct_req = DispatchRequest {
            method: Method::POST,
            path: path.into(),
            headers: HeaderMap::new(),
            body: serde_json::to_vec(&body).unwrap().into(),
            caller: Caller::Local(Transport::Http {
                origin: LocalOrigin::Direct,
                internal: false,
            }),
        };
        let (direct_status, direct_json, _) = call_checked(&dispatcher, direct_req).await;
        assert_eq!(direct_status, 403);
        assert_eq!(direct_json["code"], "clients_only");
        assert!(direct_json.get("items").is_none() && direct_json.get("token").is_none());
    }

    // Reading on a fresh computer never creates the vault on disk.
    let (s_fresh, r_fresh, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/read", json!({ "path": export_path })),
    )
    .await;
    assert_eq!(s_fresh, 200);
    assert!(!dir.path().join("box/vault/items.json").exists() && !dir.path().join(kuvo_store::vault_rows::FILE).exists());
    let (s_forget, _, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/forget", json!({ "token": r_fresh["token"] })),
    )
    .await;
    assert_eq!(s_forget, 200);

    // Pause the vault, then import: import must succeed and vault must stay paused!
    let (sp, _, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/pause", json!({ "paused": true })),
    )
    .await;
    assert_eq!(sp, 200);

    let (sr, rr, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/read", json!({ "path": export_path })),
    )
    .await;
    assert_eq!(sr, 200);
    let (sa, ra, _) = call_checked(
        &dispatcher,
        app_request(
            Method::POST,
            "kuvo/vault/import/add",
            json!({ "token": rr["token"], "ids": ["i_1"], "who": [] }),
        ),
    )
    .await;
    assert_eq!(sa, 200);
    assert_eq!(ra["added"].as_array().unwrap().len(), 1);
    let (_, vault_state, _) = call_checked(
        &dispatcher,
        app_request(Method::GET, "kuvo/vault", Value::Null),
    )
    .await;
    assert_eq!(vault_state["state"]["paused"], true);
    // `who: []` left zero grants on the imported item.
    let item_id = ra["added"][0]["id"].as_str().unwrap();
    assert!(!vault_state["grants"].as_array().unwrap().iter().any(|g| g["item"] == item_id));

    // Locked vault: create a legacy vault whose key isn't in the store, so it stays locked.
    let locked_dir = TempDir::new().unwrap();
    {
        let mut vault = Vault::open(locked_dir.path(), false, crate::vault::Launch::default());
        let _key = vault.make().unwrap();
        // Remove the auto-saved key file so reopening leaves the vault locked.
        let _ = std::fs::remove_file(locked_dir.path().join("box/vault/unlock.key"));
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
    let (sl, jl, _) = call_checked(
        &locked_disp,
        app_request(Method::POST, "kuvo/vault/import/read", json!({ "path": export_path })),
    )
    .await;
    assert_eq!(sl, 423);
    assert_eq!(jl["code"], "vault_locked");
}

/// An encrypted export is refused with the app it's from by name, and how to export one that
/// works in that app's words, for the sheet to say (#5656).
#[tokio::test]
async fn an_encrypted_export_says_its_app_and_how_to_export_one_that_works() {
    let dir = TempDir::new().unwrap();
    let (_, dispatcher) = dispatch_with(dir.path());
    let path = dir.path().join("bitwarden.json");
    std::fs::write(&path, json!({ "encrypted": true, "passwordProtected": true, "salt": "fake", "kdfType": 0, "kdfIterations": 600000, "encKeyValidation_DO_NOT_EDIT": "2.fake", "data": "2.ciphertext" }).to_string()).unwrap();
    let (status, body, _) = call_checked(&dispatcher, app_request(Method::POST, "kuvo/vault/import/read", json!({ "path": path }))).await;
    assert_eq!(status, 400);
    assert_eq!((body["code"].as_str(), body["source"].as_str(), body["sourceName"].as_str()), (Some("encrypted_export"), Some("bitwarden"), Some("Bitwarden")));
    assert_eq!(body["help"]["title"], "How to export one from Bitwarden");
    assert!(body["help"]["line"].as_str().unwrap().starts_with("Open Tools › Export Vault, choose .json"));
    // Another refusal says neither.
    let empty = dir.path().join("empty.json");
    std::fs::write(&empty, "").unwrap();
    let (_, body, _) = call_checked(&dispatcher, app_request(Method::POST, "kuvo/vault/import/read", json!({ "path": empty }))).await;
    assert!(body.get("help").is_none() && body.get("sourceName").is_none());
}

// The client exports to a local file, reads it on a fresh resident, selects all
// exportable kinds, and exports again. No genuine secrets or home folders used.
#[tokio::test]
async fn bitwarden_round_trip_keeps_all_exportable_kinds_and_never_overwrites() {
    let source = TempDir::new().unwrap();
    let target = TempDir::new().unwrap();
    let (source_vault, src) = dispatch_with(source.path());
    let (_, dst) = dispatch_with(target.path());
    let inputs = [
        json!({"kind":"login","name":"Fixture login","sites":["www.example.test","example.test"],"username":"fixture-user","signInOnly":false,"values":{"password":"  fake-pw 🔐 ","extra":"fake-extra"}}),
        json!({"kind":"key","name":"Fixture API","values":{"value":"fake-api-key","another":"fake-other"}}),
        json!({"kind":"key","name":"Fixture SSH","generate":"ed25519"}),
        json!({"kind":"note","name":"Fixture note","readable":true,"values":{"text":" line one\nline two ","other":"fake note value"}}),
        json!({"kind":"file","name":"Fixture file","fileName":"fixture.txt","values":{"file":"ZmFrZS1maWxl"}}),
    ];
    for input in inputs {
        let (status, _, _) =
            call_checked(&src, app_request(Method::POST, "kuvo/vault/items", input)).await;
        assert_eq!(status, 200);
    }
    let path = source.path().join("export.json");
    let export = |path: &Path| app_request(Method::POST, "kuvo/vault/export", json!({"path":path}));
    let denied = source.path().join("denied.json");
    for caller in [
        Caller::Paired {
            transport: Transport::Relay,
            pairing: Pairing::verified(
                [7u8; 32],
                "fixture".into(),
                "Other computer".into(),
                true,
                || true,
            ),
        },
        Caller::Local(Transport::Ssh { internal: false }),
    ] {
        let mut req = export(&denied);
        req.caller = caller;
        assert_eq!(call_checked(&src, req).await.0, 403);
        assert!(!denied.exists());
    }
    let (status, result, text) = call_checked(&src, export(&path)).await;
    assert_eq!(status, 200);
    assert_eq!(result["items"], 4);
    assert_eq!(
        result["excluded"],
        json!([{"name":"Fixture file","reason":"Files are not included in this format"}])
    );
    assert!(!text.contains("fake-api-key"));
    let original = std::fs::read(&path).unwrap();
    assert_eq!(call_checked(&src, export(&path)).await.0, 409);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let read = || app_request(Method::POST, "kuvo/vault/import/read", json!({"path":path}));
    let (status, preview, text) = call_checked(&dst, read()).await;
    assert_eq!(status, 200);
    assert!(!text.contains("fake-api-key"));
    assert_eq!(preview["items"].as_array().unwrap().len(), 4);
    let add = |preview: &Value| {
        app_request(
            Method::POST,
            "kuvo/vault/import/add",
            json!({
                "token":preview["token"],"ids":preview["items"].as_array().unwrap().iter().map(|i|i["id"].clone()).collect::<Vec<_>>(),"who":[]
            }),
        )
    };
    let (status, added, _) = call_checked(&dst, add(&preview)).await;
    assert_eq!(status, 200);
    assert_eq!(added["added"].as_array().unwrap().len(), 4);
    assert_eq!(added["failed"], json!([]));
    let second = target.path().join("export-again.json");
    assert_eq!(call_checked(&dst, export(&second)).await.0, 200);
    assert_eq!(std::fs::read(&second).unwrap(), original);
    let (_, preview, _) = call_checked(&dst, read()).await;
    assert!(
        preview["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["alreadyInVault"] == true)
    );
    let (_, retry, _) = call_checked(&dst, add(&preview)).await;
    assert_eq!(retry["added"], json!([]));
    assert_eq!(retry["failed"].as_array().unwrap().len(), 4);
    // Local data and the original file were left untouched.
    assert_eq!(source_vault.with_vault_now(|v| v.items()).unwrap().len(), 5);
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

#[test]
fn bitwarden_external_non_login_kinds_are_read_as_notes_or_keys() {
    let parsed = formats::parse_bytes(
        json!({"encrypted":false,"items":[
            {"type":2,"name":"Note","notes":"fixture note","secureNote":{"type":0}},
            {"type":3,"name":"Card","card":{"number":"fixture card number"}},
            {"type":4,"name":"Identity","identity":{"firstName":"Fixture"}},
            {"type":5,"name":"SSH","sshKey":{"privateKey":"fixture key text"}},
            {"type":6,"name":"Bank","bankAccount":{"accountNumber":"fixture account number"}},
            {"type":7,"name":"License","driversLicense":{"number":"fixture license number"}},
            {"type":8,"name":"Passport","passport":{"number":"fixture passport number"}},
            {"type":99,"name":"Unknown"}
        ]})
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(parsed.logins.len(), 7);
    assert_eq!(parsed.skipped.other, 1);
    assert_eq!(
        parsed.logins[0].extra.as_ref().unwrap().values["text"].expose(),
        "fixture note"
    );
    assert!(
        parsed.logins[1].extra.as_ref().unwrap().values["text"]
            .expose()
            .contains("fixture card number")
    );
    assert!(
        parsed.logins[2].extra.as_ref().unwrap().values["text"]
            .expose()
            .contains("Fixture")
    );
    assert_eq!(
        parsed.logins[3].extra.as_ref().unwrap().values["private_key"].expose(),
        "fixture key text"
    );
    for (index, kind, value) in [(4,"bank-account","fixture account number"),(5,"drivers-license","fixture license number"),(6,"passport","fixture passport number")] {
        let extra = parsed.logins[index].extra.as_ref().unwrap();
        assert_eq!(extra.source_kind,Some(kind));
        assert!(extra.values["text"].expose().contains(value));
    }

}

#[tokio::test]
async fn bitwarden_same_name_different_item_is_a_conflict_not_a_duplicate() {
    let dir = TempDir::new().unwrap();
    let (resident, dispatcher) = dispatch_with(dir.path());
    let (status, initial, _) = call_checked(
        &dispatcher,
        app_request(
            Method::POST,
            "kuvo/vault/items",
            json!({"kind":"key","name":"Same name","values":{"value":"fixture original"}}),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let path = dir.path().join("other.json");
    std::fs::write(&path,json!({"encrypted":false,"items":[{"type":2,"name":"Same name","notes":"fixture different note","secureNote":{"type":0}}]}).to_string()).unwrap();
    let (status, preview, _) = call_checked(
        &dispatcher,
        app_request(Method::POST, "kuvo/vault/import/read", json!({"path":path})),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(preview["items"][0]["alreadyInVault"], false);
    assert_eq!(preview["items"][0]["nameConflict"], true);
    let (status, added, _) = call_checked(
        &dispatcher,
        app_request(
            Method::POST,
            "kuvo/vault/import/add",
            json!({"token":preview["token"],"ids":[preview["items"][0]["id"].clone()],"who":[]}),
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(added["added"], json!([]));
    assert_eq!(added["failed"].as_array().unwrap().len(), 1);
    let values = resident
        .with_vault_now(|v| v.values(initial["item"]["id"].as_str().unwrap()))
        .unwrap();
    assert_eq!(values["value"].expose(), "fixture original");
}
