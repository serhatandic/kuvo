//! Content-based detection and parsing for password manager export files:
//! - Bitwarden / Vaultwarden: unencrypted `.json` and `.csv` (encrypted `.json` refused with code)
//! - 1Password: `.1pux` (ZIP with `export.data`) and `.csv`
//! - Proton Pass: `.zip` with `data.json`, standalone `.json`, and `.csv` (PGP-encrypted refused with code)
//!
//! All raw file buffers and secret fields are kept in `Zeroizing` containers
//! and wiped on drop. Bitwarden JSON also carries supported non-login items;
//! fields that cannot be mapped are counted. Other formats keep their login-only import.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fmt,
    io::{Cursor, Read},
    path::Path,
};

use serde::{Deserialize, Deserializer, de};
use zeroize::Zeroizing;

use super::csv::{self, CsvError};
use crate::vault::{Secret, items::one_line, site_of};

/// Maximum export file size read from disk (50 MiB).
pub(crate) const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Maximum uncompressed payload read from a ZIP archive entry (100 MiB).
pub(crate) const MAX_UNCOMPRESSED_BYTES: u64 = 100 * 1024 * 1024;
/// Maximum entries allowed inside a ZIP archive.
pub(crate) const MAX_ZIP_ENTRIES: usize = 10_000;
/// Maximum login entries accepted in one export file (supports 10,000+ logins).
pub(crate) const MAX_LOGINS: usize = 50_000;
/// Zip bomb guard: reject entries exceeding 200x expansion once past 1 MiB.
const ZIP_BOMB_MIN_BYTES: u64 = 1024 * 1024;
const ZIP_BOMB_RATIO: u64 = 200;

const UNSUPPORTED_MESSAGE: &str = "Kuvo couldn't recognize that file; it works with unencrypted exports from 1Password (.1pux, .csv), Bitwarden or Vaultwarden (.json, .csv), and Proton Pass (.zip, .json, .csv).";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Bitwarden,
    OnePassword,
    ProtonPass,
}

impl Source {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Bitwarden => "bitwarden",
            Self::OnePassword => "1password",
            Self::ProtonPass => "proton-pass",
        }
    }

    pub(crate) fn display_name(self) -> &'static str {
        match self {
            Self::Bitwarden => "Bitwarden",
            Self::OnePassword => "1Password",
            Self::ProtonPass => "Proton Pass",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Json,
    Csv,
    OnePux,
    Zip,
}

impl Format {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Csv => "csv",
            Self::OnePux => "1pux",
            Self::Zip => "zip",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SkippedCounts {
    pub cards: usize,
    pub identities: usize,
    pub notes: usize,
    pub other: usize,
    pub archived_or_trashed: usize,
    pub total: usize,
}

impl SkippedCounts {
    fn finish(&mut self) {
        self.total = self.cards + self.identities + self.notes + self.other;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LeftOutFields {
    pub totp: usize,
    pub notes: usize,
    pub custom_fields: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub other: usize,
}
fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// Additional Bitwarden item data. Intentionally no Debug implementation.
pub(crate) struct ExtraItem {
    pub kind: crate::vault::Kind,
    pub values: crate::vault::Values,
    pub readable: Option<bool>,
    pub sign_in_only: Option<bool>,
    pub source_kind: Option<&'static str>,
}

pub(crate) struct ParsedLogin {
    pub extra: Option<ExtraItem>,
    pub name: String,
    pub sites: Vec<String>,
    pub had_app_uri: bool,
    pub username: Option<String>,
    pub password: Option<Secret>,
}

/// Parsed export payload. Intentionally does not implement `Debug`.
pub(crate) struct ParsedExport {
    pub source: Source,
    pub format: Format,
    pub logins: Vec<ParsedLogin>,
    pub skipped: SkippedCounts,
    pub left_out_fields: LeftOutFields,
}

#[derive(Debug)]
pub(crate) struct ImportError {
    pub status: u16,
    pub code: &'static str,
    pub source: Option<&'static str>,
    pub message: Cow<'static, str>,
}

impl ImportError {
    pub(crate) fn new(
        status: u16,
        code: &'static str,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            status,
            code,
            source: None,
            message: message.into(),
        }
    }

    pub(crate) fn with_source(mut self, source: Source) -> Self {
        self.source = Some(source.as_str());
        self
    }
}

/// Reads an export file from disk with size and regular-file checks, then parses it.
pub(crate) fn read_file(path: &Path) -> Result<ParsedExport, ImportError> {
    if !path.is_absolute() {
        return Err(ImportError::new(
            400,
            "invalid_path",
            "Choose an export file on this computer.",
        ));
    }
    let file = std::fs::File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            ImportError::new(404, "file_not_found", "That export file couldn't be found.")
        }
        std::io::ErrorKind::PermissionDenied => ImportError::new(
            403,
            "file_unreadable",
            "Kuvo couldn't read that export file; check its permissions.",
        ),
        _ => ImportError::new(
            403,
            "file_unreadable",
            "Kuvo couldn't read that export file.",
        ),
    })?;
    let meta = file.metadata().map_err(|_| {
        ImportError::new(
            403,
            "file_unreadable",
            "Kuvo couldn't read that export file.",
        )
    })?;
    if !meta.file_type().is_file() {
        return Err(ImportError::new(
            400,
            "invalid_path",
            "Choose a regular export file, not a folder.",
        ));
    }
    if meta.len() == 0 {
        return Err(ImportError::new(
            400,
            "file_empty",
            "That export file is empty.",
        ));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(ImportError::new(
            413,
            "file_too_large",
            "That export file is larger than Kuvo's 50 MB import limit.",
        ));
    }
    let mut raw = Zeroizing::new(Vec::with_capacity(meta.len().min(MAX_FILE_BYTES) as usize));
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| {
            ImportError::new(
                403,
                "file_unreadable",
                "Kuvo couldn't read that export file.",
            )
        })?;
    if raw.is_empty() {
        return Err(ImportError::new(
            400,
            "file_empty",
            "That export file is empty.",
        ));
    }
    if raw.len() as u64 > MAX_FILE_BYTES {
        return Err(ImportError::new(
            413,
            "file_too_large",
            "That export file is larger than Kuvo's 50 MB import limit.",
        ));
    }
    parse_bytes(&raw)
}

/// Detects format from content (never trusting extension alone) and parses it.
pub(crate) fn parse_bytes(raw: &[u8]) -> Result<ParsedExport, ImportError> {
    if raw.is_empty() {
        return Err(ImportError::new(
            400,
            "file_empty",
            "That export file is empty.",
        ));
    }

    // 1. ZIP archive (1Password .1pux or Proton Pass .zip)
    if is_zip(raw) {
        return parse_zip(raw);
    }

    // 2. UTF-8 text (PGP armored, JSON, or CSV)
    let text = match std::str::from_utf8(raw) {
        Ok(text) => text,
        Err(_) => {
            if is_binary_openpgp(raw) {
                return Err(proton_pgp_refusal());
            }
            return Err(ImportError::new(
                400,
                "unsupported_format",
                UNSUPPORTED_MESSAGE,
            ));
        }
    };
    let stripped = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return Err(ImportError::new(
            400,
            "file_empty",
            "That export file is empty.",
        ));
    }

    // 2a. ASCII-armored PGP export (Proton Pass)
    if trimmed.starts_with("-----BEGIN PGP MESSAGE-----") {
        return Err(proton_pgp_refusal());
    }

    // 2b. JSON export (Bitwarden/Vaultwarden, Proton Pass, or raw 1Password export.data)
    if trimmed.starts_with('{') {
        return parse_json(trimmed, Format::Json);
    }

    // 2c. CSV export (Bitwarden/Vaultwarden, 1Password, or Proton Pass)
    parse_csv(stripped)
}

fn is_zip(raw: &[u8]) -> bool {
    raw.starts_with(b"PK\x03\x04")
        || raw.starts_with(b"PK\x05\x06")
        || raw.starts_with(b"PK\x07\x08")
}

/// Checks OpenPGP binary packet header for symmetrically/public-key encrypted data.
/// OpenPGP packets have bit 7 set (`0x80`); tag 1 (PKESK) or tag 3 (SKESK) starts
/// encrypted PGP exports (`0x8c`, `0x8d`, `0x8e`, `0x84`, `0x85`, `0xc1`, `0xc3`).
fn is_binary_openpgp(raw: &[u8]) -> bool {
    if raw.len() < 4 || (raw[0] & 0x80) == 0 {
        return false;
    }
    let tag = if (raw[0] & 0x40) != 0 {
        // New packet format: bits 5..0
        raw[0] & 0x3f
    } else {
        // Old packet format: bits 5..2
        (raw[0] >> 2) & 0x0f
    };
    matches!(tag, 1 | 3)
}

fn bitwarden_encrypted_refusal() -> ImportError {
    ImportError::new(
        400,
        "encrypted_export",
        "This Bitwarden or Vaultwarden export is encrypted; export an unencrypted .json or .csv file instead.",
    )
    .with_source(Source::Bitwarden)
}

fn proton_pgp_refusal() -> ImportError {
    ImportError::new(
        400,
        "encrypted_export",
        "This Proton Pass export is encrypted with PGP; export an unencrypted .zip, .json or .csv file instead.",
    )
    .with_source(Source::ProtonPass)
}

fn parse_zip(raw: &[u8]) -> Result<ParsedExport, ImportError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(raw)).map_err(|_| {
        ImportError::new(
            400,
            "corrupt_file",
            "That archive file is damaged or couldn't be opened.",
        )
    })?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(ImportError::new(
            400,
            "corrupt_file",
            "That archive contains too many entries to import safely.",
        ));
    }

    let mut onepux_idx: Option<usize> = None;
    let mut proton_json_idx: Option<usize> = None;
    let mut proton_pgp = false;
    let mut encrypted_zip = false;

    for idx in 0..archive.len() {
        let entry = archive.by_index_raw(idx).map_err(|_| {
            ImportError::new(
                400,
                "corrupt_file",
                "That archive file is damaged or couldn't be opened.",
            )
        })?;
        let unsafe_path = || {
            ImportError::new(
                400,
                "corrupt_file",
                "That archive contains an unsafe file path and can't be imported.",
            )
        };
        let name = entry.name().map_err(|_| unsafe_path())?;
        if !safe_zip_path(&name) || entry.enclosed_name().is_none() {
            return Err(unsafe_path());
        }
        let lower = name.to_ascii_lowercase();
        if entry.encrypted() {
            encrypted_zip = true;
        }
        if lower == "export.data" || is_shallow_named(&lower, "export.data") {
            onepux_idx.get_or_insert(idx);
        } else if lower == "data.pgp"
            || is_shallow_named(&lower, "data.pgp")
            || lower.ends_with(".pgp")
        {
            proton_pgp = true;
        } else if lower == "data.json" || is_shallow_named(&lower, "data.json") {
            proton_json_idx.get_or_insert(idx);
        }
    }

    if proton_pgp && onepux_idx.is_none() && proton_json_idx.is_none() {
        return Err(proton_pgp_refusal());
    }
    if let Some(idx) = onepux_idx {
        let data = read_zip_entry_bounded(&mut archive, idx)?;
        let text = std::str::from_utf8(&data).map_err(|_| {
            ImportError::new(
                400,
                "corrupt_file",
                "That 1Password export file is damaged or couldn't be read cleanly.",
            )
        })?;
        return parse_onepassword_1pux(text.strip_prefix('\u{FEFF}').unwrap_or(text));
    }
    if let Some(idx) = proton_json_idx {
        let data = read_zip_entry_bounded(&mut archive, idx)?;
        let text = std::str::from_utf8(&data).map_err(|_| {
            ImportError::new(
                400,
                "corrupt_file",
                "That Proton Pass export file is damaged or couldn't be read cleanly.",
            )
        })?;
        return parse_json(
            text.strip_prefix('\u{FEFF}').unwrap_or(text).trim(),
            Format::Zip,
        );
    }
    if encrypted_zip {
        return Err(ImportError::new(
            400,
            "encrypted_export",
            "This export archive is password-protected; export an unencrypted file instead.",
        ));
    }
    Err(ImportError::new(
        400,
        "unsupported_format",
        UNSUPPORTED_MESSAGE,
    ))
}

fn is_shallow_named(path_lower: &str, filename: &str) -> bool {
    let mut parts = path_lower.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(dir), Some(file), None) => !dir.is_empty() && file == filename,
        _ => false,
    }
}

fn safe_zip_path(name: &str) -> bool {
    if name.is_empty() || name.contains('\0') || name.starts_with('/') || name.starts_with('\\') {
        return false;
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    !name.split(['/', '\\']).any(|part| part == "..")
}

fn read_zip_entry_bounded(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    idx: usize,
) -> Result<Zeroizing<Vec<u8>>, ImportError> {
    let (compressed_size, declared_size, is_encrypted) = {
        let raw_entry = archive.by_index_raw(idx).map_err(|_| {
            ImportError::new(
                400,
                "corrupt_file",
                "That archive file is damaged or couldn't be opened.",
            )
        })?;
        (
            raw_entry.compressed_size(),
            raw_entry.size(),
            raw_entry.encrypted(),
        )
    };
    if is_encrypted {
        return Err(ImportError::new(
            400,
            "encrypted_export",
            "This export archive is password-protected; export an unencrypted file instead.",
        ));
    }
    if declared_size > MAX_UNCOMPRESSED_BYTES {
        return Err(ImportError::new(
            400,
            "corrupt_file",
            "That archive expands beyond Kuvo's safety limit and can't be imported.",
        ));
    }
    let mut entry = archive.by_index(idx).map_err(|error| {
        if matches!(error, zip::result::ZipError::UnsupportedArchive(_)) {
            ImportError::new(
                400,
                "encrypted_export",
                "This export archive is password-protected; export an unencrypted file instead.",
            )
        } else {
            ImportError::new(
                400,
                "corrupt_file",
                "That archive file is damaged or couldn't be opened.",
            )
        }
    })?;

    let mut out = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0u8; 64 * 1024]);
    let mut total: u64 = 0;
    loop {
        let n = entry.read(&mut *chunk).map_err(|_| {
            ImportError::new(
                400,
                "corrupt_file",
                "That archive file is damaged or couldn't be read cleanly.",
            )
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_UNCOMPRESSED_BYTES {
            return Err(ImportError::new(
                400,
                "corrupt_file",
                "That archive expands beyond Kuvo's safety limit and can't be imported.",
            ));
        }
        if total > ZIP_BOMB_MIN_BYTES
            && (compressed_size == 0 || total / compressed_size > ZIP_BOMB_RATIO)
        {
            return Err(ImportError::new(
                400,
                "corrupt_file",
                "That archive expands beyond Kuvo's safety limit and can't be imported.",
            ));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

// ============================================================================
// JSON detection & parsing (using IgnoredAny probe so no secrets sit unzeroized)
// ============================================================================

/// Lightweight probe that inspects top-level JSON keys without copying secrets.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct JsonProbe {
    #[serde(default)]
    encrypted: Option<bool>,
    #[serde(default)]
    password_protected: Option<bool>,
    #[serde(default, rename = "encKeyValidation_DO_NOT_EDIT")]
    enc_key_validation: Option<de::IgnoredAny>,
    #[serde(default)]
    kdf_type: Option<de::IgnoredAny>,
    #[serde(default)]
    items: Option<de::IgnoredAny>,
    #[serde(default)]
    folders: Option<de::IgnoredAny>,
    #[serde(default)]
    collections: Option<de::IgnoredAny>,
    #[serde(default)]
    vaults: Option<de::IgnoredAny>,
    #[serde(default)]
    user_id: Option<de::IgnoredAny>,
    #[serde(default)]
    payload: Option<Zeroizing<String>>,
    #[serde(default)]
    accounts: Option<de::IgnoredAny>,
}

fn parse_json(text: &str, default_format: Format) -> Result<ParsedExport, ImportError> {
    if text.starts_with("-----BEGIN PGP MESSAGE-----") {
        return Err(proton_pgp_refusal());
    }
    let probe: JsonProbe = serde_json::from_str(text).map_err(|_| {
        ImportError::new(
            400,
            "corrupt_file",
            "That JSON export file is damaged or couldn't be read cleanly.",
        )
    })?;

    // Check encrypted exports first.
    if probe.encrypted == Some(true) {
        let looks_proton = probe.vaults.is_some()
            || probe.user_id.is_some()
            || probe
                .payload
                .as_deref()
                .is_some_and(|p| p.trim_start().starts_with("-----BEGIN PGP MESSAGE-----"));
        let looks_bitwarden = probe.password_protected.is_some()
            || probe.enc_key_validation.is_some()
            || probe.kdf_type.is_some()
            || probe.items.is_some()
            || probe.folders.is_some()
            || probe.collections.is_some();
        if looks_proton && !looks_bitwarden {
            return Err(proton_pgp_refusal());
        }
        return Err(bitwarden_encrypted_refusal());
    }

    // Proton Pass JSON (`vaults` object)
    if probe.vaults.is_some() {
        return parse_proton_pass_json(text, default_format);
    }

    // Bitwarden / Vaultwarden JSON (`items` array, plus optional `encrypted: false`, `folders`, `collections`)
    if probe.items.is_some()
        && (probe.encrypted == Some(false)
            || probe.folders.is_some()
            || probe.collections.is_some()
            || looks_like_bitwarden_items(text))
    {
        return parse_bitwarden_json(text);
    }

    // Raw unzipped 1Password `export.data` (`accounts` array)
    if probe.accounts.is_some() {
        return parse_onepassword_1pux(text);
    }

    Err(ImportError::new(
        400,
        "unsupported_format",
        UNSUPPORTED_MESSAGE,
    ))
}

fn looks_like_bitwarden_items(text: &str) -> bool {
    #[derive(Deserialize)]
    struct Check {
        items: Vec<CheckItem>,
    }
    #[derive(Deserialize)]
    struct CheckItem {
        #[serde(rename = "type")]
        kind: u8,
    }
    serde_json::from_str::<Check>(text)
        .is_ok_and(|c| !c.items.is_empty() && c.items.iter().all(|i| (1..=8).contains(&i.kind)))
}

/// Deserializes any JSON value and records only whether it was non-empty,
/// discarding the characters immediately without keeping secrets in memory.
#[derive(Default)]
struct NonEmpty(bool);

impl<'de> Deserialize<'de> for NonEmpty {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = NonEmpty;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(NonEmpty(false))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(NonEmpty(false))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(NonEmpty(true))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(NonEmpty(true))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(NonEmpty(true))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(NonEmpty(true))
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(NonEmpty(!v.trim().is_empty()))
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut any = false;
                while let Some(item) = seq.next_element::<NonEmpty>()? {
                    any |= item.0;
                }
                Ok(NonEmpty(any))
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut any = false;
                while let Some((_, val)) = map.next_entry::<de::IgnoredAny, NonEmpty>()? {
                    any |= val.0;
                }
                Ok(NonEmpty(any))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

// --- Bitwarden / Vaultwarden JSON ---

#[derive(Deserialize)]
struct BitwardenJson {
    #[serde(default, deserialize_with = "null_as_default")]
    items: Vec<BitwardenItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BitwardenItem {
    #[serde(rename = "type", default, deserialize_with = "null_as_default")]
    kind: u8,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    notes: NonEmpty,
    #[serde(default, deserialize_with = "null_as_default")]
    fields: Vec<de::IgnoredAny>,
    #[serde(default)]
    deleted_date: NonEmpty,
    #[serde(default)]
    archived_date: NonEmpty,
    #[serde(default)]
    login: Option<BitwardenLogin>,
}

#[derive(Deserialize)]
struct BitwardenLogin {
    #[serde(default)]
    uris: Option<Vec<BitwardenUri>>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<Zeroizing<String>>,
    #[serde(default)]
    totp: NonEmpty,
}

#[derive(Deserialize)]
struct BitwardenUri {
    #[serde(default)]
    uri: Option<String>,
}

fn parse_bitwarden_json(text: &str) -> Result<ParsedExport, ImportError> {
    let doc: BitwardenJson = serde_json::from_str(text).map_err(|_| {
        ImportError::new(
            400,
            "corrupt_file",
            "That Bitwarden export file is damaged or couldn't be read cleanly.",
        )
    })?;
    let mut logins = Vec::new();
    let mut skipped = SkippedCounts::default();
    let mut left_out = LeftOutFields::default();

    let raw = crate::vault::bitwarden::PlainJson(serde_json::from_str(text).map_err(|_| {
        ImportError::new(
            400,
            "corrupt_file",
            "That Bitwarden export couldn't be read.",
        )
    })?);
    let raw_items = raw.0["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    for (item, raw_item) in doc.items.into_iter().zip(raw_items) {
        if item.deleted_date.0 || item.archived_date.0 {
            skipped.archived_or_trashed += 1;
            continue;
        }
        if bitwarden_has_unmapped(raw_item) {
            left_out.other += 1;
        }
        if let Some(extra) = bitwarden_extra(raw_item, &mut left_out)? {
            check_login_limit(logins.len())?;
            logins.push(extra);
            continue;
        }
        match item.kind {
            1 => {
                check_login_limit(logins.len())?;
                let login = item.login;
                let mut sites = Vec::new();
                let mut had_app_uri = false;
                if let Some(uris) = login.as_ref().and_then(|l| l.uris.as_ref()) {
                    for u in uris {
                        if let Some(raw_uri) = u.uri.as_deref() {
                            collect_site(raw_uri, &mut sites, &mut had_app_uri);
                        }
                    }
                }
                if login.as_ref().is_some_and(|l| l.totp.0) {
                    left_out.totp += 1;
                }
                if item.notes.0 {
                    left_out.notes += 1;
                }
                if !item.fields.is_empty() {
                    left_out.custom_fields += 1;
                }
                let username = login
                    .as_ref()
                    .and_then(|l| l.username.as_deref())
                    .and_then(clean_username);
                let password = login.and_then(|l| l.password).and_then(nonempty_secret);
                let name = clean_name(item.name.as_deref(), sites.first().map(String::as_str));
                logins.push(ParsedLogin {
                    extra: None,
                    name,
                    sites,
                    had_app_uri,
                    username,
                    password,
                });
            }
            2 => skipped.notes += 1,
            3 => skipped.cards += 1,
            4 => skipped.identities += 1,
            _ => skipped.other += 1,
        }
    }
    skipped.finish();
    Ok(ParsedExport {
        source: Source::Bitwarden,
        format: Format::Json,
        logins,
        skipped,
        left_out_fields: left_out,
    })
}

/// Bitwarden fields that have no Kuvo equivalent. The preview reports these
/// alongside the existing notes, custom field and TOTP counters.
fn bitwarden_has_unmapped(raw: &serde_json::Value) -> bool {
    let present = |v: &serde_json::Value| match v {
        serde_json::Value::Null | serde_json::Value::Bool(false) => false,
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(a) => !a.is_empty(),
        serde_json::Value::Object(o) => !o.is_empty(),
        serde_json::Value::Number(n) => n.as_u64() != Some(0),
        _ => true,
    };
    // Folder/collection placement, favourite, reprompt, attachments, and
    // passkeys aren't supported by Kuvo. Site match rules aren't carried either.
    [
        "folderId",
        "collectionIds",
        "organizationId",
        "favorite",
        "reprompt",
        "attachments",
        "passwordHistory",
    ]
    .iter()
    .any(|key| present(&raw[*key]))
        || present(&raw["login"]["fido2Credentials"])
        || raw["login"]["uris"].as_array().is_some_and(|uris| {
            uris.iter().any(|uri| {
                present(&uri["match"])
                    || uri["uri"].as_str().is_some_and(|s| {
                        let Some(site) = site_of(s) else {
                            return true;
                        };
                        s != site && s != format!("https://{site}") && s != format!("http://{site}")
                    })
            })
        })
}

/// Kuvo's own export uses Bitwarden's native fields plus hidden custom fields.
/// The other native kinds can be kept as notes or keys, without interpreting
/// their values as passwords.
fn bitwarden_extra(
    raw: &serde_json::Value,
    left: &mut LeftOutFields,
) -> Result<Option<ParsedLogin>, ImportError> {
    use crate::vault::{
        Kind, Values,
        bitwarden::{FIELD, META},
    };
    let fields = raw["fields"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let marker = fields.iter().find(|f| f["name"] == META);
    let kind = raw["type"].as_u64().unwrap_or_default();
    let mut values = Values::new();
    let mut duplicate = false;
    let mut put = |name: &str, value: Option<&str>| {
        if let Some(value) = value {
            duplicate |= values
                .insert(name.into(), Secret::new(value.to_owned()))
                .is_some();
        }
    };
    let (vault_kind, sites, username, readable, sign_in_only) = if let Some(marker) = marker {
        let bad = || {
            ImportError::new(
                400,
                "corrupt_file",
                "A Kuvo export item has invalid metadata.",
            )
        };
        let meta: serde_json::Value =
            serde_json::from_str(marker["value"].as_str().ok_or_else(bad)?).map_err(|_| bad())?;
        let vault_kind: Kind = serde_json::from_value(meta["kind"].clone()).map_err(|_| bad())?;
        let mut sites: Vec<String> =
            serde_json::from_value(meta["sites"].clone()).map_err(|_| bad())?;
        let mut username = meta["username"].as_str().map(str::to_owned);
        let readable = meta["readable"].as_bool();
        let sign_in_only = meta["signInOnly"].as_bool();
        match (vault_kind, kind) {
            (Kind::Login, 1) => {
                put("password", raw["login"]["password"].as_str());
                let mut native_sites = Vec::new();
                let mut app = false;
                for uri in raw["login"]["uris"].as_array().into_iter().flatten() {
                    if let Some(uri) = uri["uri"].as_str() {
                        if let Some(site) = site_of(uri) {
                            if !native_sites.contains(&site) {
                                native_sites.push(site);
                            }
                        } else {
                            app = true;
                        }
                    }
                }
                if app {
                    return Err(bad());
                }
                // Native Bitwarden edits must win, not stale Kuvo custom metadata.
                sites = native_sites;
                username = raw["login"]["username"].as_str().map(str::to_owned);
            }
            (Kind::Key, 5) => put("private_key", raw["sshKey"]["privateKey"].as_str()),
            (Kind::Key, 2) => {}
            (Kind::Note, 2) => put("text", raw["notes"].as_str()),
            _ => return Err(bad()),
        }
        if kind != 2 && raw["notes"].as_str().is_some_and(|n| !n.is_empty())
            || (vault_kind == Kind::Key
                && kind == 2
                && raw["notes"].as_str().is_some_and(|n| !n.is_empty()))
        {
            left.notes += 1;
        }
        if raw["login"]["totp"].as_str().is_some_and(|s| !s.is_empty()) {
            left.totp += 1;
        }
        for field in fields {
            if let Some(name) = field["name"].as_str().and_then(|n| n.strip_prefix(FIELD)) {
                put(name, Some(field["value"].as_str().ok_or_else(bad)?));
            } else if field["name"] != META {
                left.custom_fields += 1;
            }
        }
        // A Kuvo export provides the exact field names. Do not turn a damaged
        // export missing a native value into a seemingly successful import.
        {
            let expected = meta["fields"].as_array().ok_or_else(bad)?;
            if expected.len() != values.len()
                || expected
                    .iter()
                    .any(|f| f.as_str().is_none_or(|f| !values.contains_key(f)))
            {
                return Err(bad());
            }
        }
        (vault_kind, sites, username, readable, sign_in_only)
    } else {
        match kind {
            1 => return Ok(None),
            2 => {
                if let Some(note) = raw["notes"]
                    .as_str()
                    .filter(|n| n.encode_utf16().count() >= 4)
                {
                    put("text", Some(note));
                    if !fields.is_empty() {
                        put("bitwarden_fields", Some(&raw["fields"].to_string()));
                    }
                } else if !fields.is_empty() || raw["notes"].is_string() {
                    // Keep even short notes and field-only notes as text rather than drop them.
                    put("text", Some(&raw.to_string()));
                } else {
                    return Ok(None);
                }
                (Kind::Note, vec![], None, None, None)
            }
            3 | 4 | 6 | 7 | 8 => {
                let member = match kind {
                    3 => "card",
                    4 => "identity",
                    6 => "bankAccount",
                    7 => "driversLicense",
                    8 => "passport",
                    _ => unreachable!(),
                };
                if !raw[member].is_object() {
                    return Ok(None);
                }
                // No card/identity kind in Kuvo. Keep the full record, including
                // all its optional fields, as a note; the preview names its new kind.
                put("text", Some(&raw.to_string()));
                (Kind::Note, vec![], None, None, None)
            }
            5 => {
                if let Some(key) = raw["sshKey"]["privateKey"].as_str() {
                    put("private_key", Some(key));
                    if let Some(notes) = raw["notes"].as_str().filter(|s| !s.is_empty()) {
                        // A short string cannot be a Vault value; encode as JSON
                        // when necessary to keep its exact content.
                        if notes.encode_utf16().count() >= 4 {
                            put("bitwarden_notes", Some(notes));
                        } else {
                            put(
                                "bitwarden_notes_json",
                                Some(&serde_json::json!({"notes":notes}).to_string()),
                            );
                        }
                    }
                    if !fields.is_empty() {
                        put("bitwarden_fields", Some(&raw["fields"].to_string()));
                    }
                    (Kind::Key, vec![], None, None, None)
                } else {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
    };
    if duplicate || fields.iter().filter(|f| f["name"] == META).count() > 1 {
        return Err(ImportError::new(
            400,
            "corrupt_file",
            "An export item has duplicate fields; no value was chosen.",
        ));
    }
    if kind == 5 {
        if let Some(secret) = values.get("private_key")
            && let Ok(key) = crate::vault::ssh_keys::Key::read(secret)
            && let Ok(public) = key.public_openssh()
            && let Some(given) = raw["sshKey"]["publicKey"].as_str()
            && !given
                .split_whitespace()
                .take(2)
                .eq(public.split_whitespace().take(2))
        {
            // Kuvo derives its public key from the private material. Report a
            // supplied public key that did not describe the imported key.
            left.other += 1;
        }
    }
    if marker.is_some() && !raw["name"].is_string() {
        return Err(ImportError::new(
            400,
            "corrupt_file",
            "An export item has no name.",
        ));
    }
    let name = raw["name"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| "Untitled item".into());
    Ok(Some(ParsedLogin {
        name,
        sites,
        username,
        had_app_uri: false,
        password: None,
        extra: Some(ExtraItem {
            kind: vault_kind,
            values,
            readable,
            sign_in_only,
            source_kind: match kind {
                2 if vault_kind == Kind::Key => Some("api-key"),
                2 => Some("secure-note"),
                5 => Some("ssh-key"),
                3 => Some("card"),
                4 => Some("identity"),
                6 => Some("bank-account"),
                7 => Some("drivers-license"),
                8 => Some("passport"),
                _ => None,
            },
        }),
    }))
}

// --- 1Password .1pux (export.data) ---

#[derive(Deserialize)]
struct OnePuxData {
    #[serde(default, deserialize_with = "null_as_default")]
    accounts: Vec<OnePuxAccount>,
}

#[derive(Deserialize)]
struct OnePuxAccount {
    #[serde(default, deserialize_with = "null_as_default")]
    vaults: Vec<OnePuxVault>,
}

#[derive(Deserialize)]
struct OnePuxVault {
    #[serde(default, deserialize_with = "null_as_default")]
    items: Vec<OnePuxItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OnePuxItem {
    #[serde(default, deserialize_with = "null_as_default")]
    category_uuid: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    overview: OnePuxOverview,
    #[serde(default, deserialize_with = "null_as_default")]
    details: OnePuxDetails,
}

#[derive(Deserialize, Default)]
struct OnePuxOverview {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    urls: Vec<OnePuxUrl>,
}

#[derive(Deserialize)]
struct OnePuxUrl {
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct OnePuxDetails {
    #[serde(default, deserialize_with = "null_as_default")]
    login_fields: Vec<OnePuxLoginField>,
    #[serde(default)]
    password: Option<Zeroizing<String>>,
    #[serde(default)]
    notes_plain: NonEmpty,
    #[serde(default, deserialize_with = "null_as_default")]
    sections: Vec<OnePuxSection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OnePuxLoginField {
    #[serde(default)]
    value: Option<Zeroizing<String>>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    field_type: Option<String>,
    #[serde(default)]
    designation: Option<String>,
}

#[derive(Deserialize)]
struct OnePuxSection {
    #[serde(default, deserialize_with = "null_as_default")]
    fields: Vec<OnePuxSectionField>,
}

#[derive(Deserialize)]
struct OnePuxSectionField {
    #[serde(default, deserialize_with = "null_as_default")]
    value: BTreeMap<String, NonEmpty>,
}

fn parse_onepassword_1pux(text: &str) -> Result<ParsedExport, ImportError> {
    let doc: OnePuxData = serde_json::from_str(text).map_err(|_| {
        ImportError::new(
            400,
            "corrupt_file",
            "That 1Password export file is damaged or couldn't be read cleanly.",
        )
    })?;
    let mut logins = Vec::new();
    let mut skipped = SkippedCounts::default();
    let mut left_out = LeftOutFields::default();

    for account in doc.accounts {
        for vault in account.vaults {
            for item in vault.items {
                if let Some(state) = item.state.as_deref()
                    && !state.eq_ignore_ascii_case("active")
                {
                    skipped.archived_or_trashed += 1;
                    continue;
                }
                match item.category_uuid.as_str() {
                    "001" => {
                        check_login_limit(logins.len())?;
                        let mut sites = Vec::new();
                        let mut had_app_uri = false;
                        if let Some(url) = item.overview.url.as_deref() {
                            collect_site(url, &mut sites, &mut had_app_uri);
                        }
                        for u in &item.overview.urls {
                            if let Some(url) = u.url.as_deref() {
                                collect_site(url, &mut sites, &mut had_app_uri);
                            }
                        }
                        let mut username: Option<String> = None;
                        let mut password: Option<Secret> = None;
                        let mut extra_login_field = false;

                        // First pass: explicit designation ("username" / "password").
                        let mut login_fields = item.details.login_fields;
                        let mut used_indices = Vec::new();
                        for (idx, field) in login_fields.iter_mut().enumerate() {
                            let des = field.designation.as_deref().unwrap_or("");
                            if des.eq_ignore_ascii_case("username") && username.is_none() {
                                username = field
                                    .value
                                    .as_deref()
                                    .and_then(|s| clean_username(s.as_str()));
                                used_indices.push(idx);
                            } else if des.eq_ignore_ascii_case("password") && password.is_none() {
                                password = field.value.take().and_then(nonempty_secret);
                                used_indices.push(idx);
                            }
                        }
                        // Second pass: fallback by fieldType / name if designation absent.
                        for (idx, field) in login_fields.into_iter().enumerate() {
                            if used_indices.contains(&idx) {
                                continue;
                            }
                            let ft = field.field_type.as_deref().unwrap_or("");
                            let fname = field.name.as_deref().unwrap_or("").to_ascii_lowercase();
                            if password.is_none()
                                && (ft.eq_ignore_ascii_case("P") || fname == "password")
                            {
                                password = field.value.and_then(nonempty_secret);
                            } else if username.is_none()
                                && (ft.eq_ignore_ascii_case("E")
                                    || matches!(fname.as_str(), "username" | "email" | "login"))
                            {
                                username = field
                                    .value
                                    .as_deref()
                                    .and_then(|s| clean_username(s.as_str()));
                            } else if field.value.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                                extra_login_field = true;
                            }
                        }
                        if password.is_none() {
                            password = item.details.password.and_then(nonempty_secret);
                        }

                        let mut has_totp = false;
                        let mut has_custom = extra_login_field;
                        for section in item.details.sections {
                            for field in section.fields {
                                for (k, present) in field.value {
                                    if !present.0 {
                                        continue;
                                    }
                                    if k.eq_ignore_ascii_case("totp") {
                                        has_totp = true;
                                    } else {
                                        has_custom = true;
                                    }
                                }
                            }
                        }
                        if has_totp {
                            left_out.totp += 1;
                        }
                        if item.details.notes_plain.0 {
                            left_out.notes += 1;
                        }
                        if has_custom {
                            left_out.custom_fields += 1;
                        }

                        let name = clean_name(
                            item.overview.title.as_deref(),
                            sites.first().map(String::as_str),
                        );
                        logins.push(ParsedLogin {
                            extra: None,
                            name,
                            sites,
                            had_app_uri,
                            username,
                            password,
                        });
                    }
                    "002" => skipped.cards += 1,
                    "003" => skipped.notes += 1,
                    "004" => skipped.identities += 1,
                    _ => skipped.other += 1,
                }
            }
        }
    }
    skipped.finish();
    Ok(ParsedExport {
        source: Source::OnePassword,
        format: Format::OnePux,
        logins,
        skipped,
        left_out_fields: left_out,
    })
}

// --- Proton Pass JSON / ZIP ---

#[derive(Deserialize)]
struct ProtonPassJson {
    #[serde(default, deserialize_with = "null_as_default")]
    vaults: BTreeMap<String, ProtonPassVault>,
}

#[derive(Deserialize, Default)]
struct ProtonPassVault {
    #[serde(default, deserialize_with = "null_as_default")]
    items: Vec<ProtonPassItem>,
}

#[derive(Deserialize)]
struct ProtonPassItem {
    #[serde(default)]
    state: Option<ProtonState>,
    #[serde(default, deserialize_with = "null_as_default")]
    data: ProtonPassData,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ProtonState {
    Num(u64),
    Text(String),
}

impl ProtonState {
    fn is_active(&self) -> bool {
        match self {
            Self::Num(n) => *n == 1,
            Self::Text(s) => s.eq_ignore_ascii_case("active") || s == "1",
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ProtonPassData {
    #[serde(rename = "type", default, deserialize_with = "null_as_default")]
    kind: String,
    #[serde(default, deserialize_with = "null_as_default")]
    metadata: ProtonPassMeta,
    #[serde(default, deserialize_with = "null_as_default")]
    content: ProtonPassContent,
    #[serde(default, deserialize_with = "null_as_default")]
    extra_fields: Vec<ProtonPassExtraField>,
}

#[derive(Deserialize, Default)]
struct ProtonPassMeta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    note: NonEmpty,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ProtonPassContent {
    #[serde(default)]
    item_email: Option<String>,
    #[serde(default)]
    item_username: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<Zeroizing<String>>,
    #[serde(default, deserialize_with = "null_as_default")]
    urls: Vec<String>,
    #[serde(default)]
    totp_uri: NonEmpty,
}

#[derive(Deserialize)]
struct ProtonPassExtraField {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    data: NonEmpty,
}

fn parse_proton_pass_json(text: &str, format: Format) -> Result<ParsedExport, ImportError> {
    let doc: ProtonPassJson = serde_json::from_str(text).map_err(|_| {
        ImportError::new(
            400,
            "corrupt_file",
            "That Proton Pass export file is damaged or couldn't be read cleanly.",
        )
    })?;
    let mut logins = Vec::new();
    let mut skipped = SkippedCounts::default();
    let mut left_out = LeftOutFields::default();

    for vault in doc.vaults.into_values() {
        for item in vault.items {
            if let Some(state) = item.state.as_ref()
                && !state.is_active()
            {
                skipped.archived_or_trashed += 1;
                continue;
            }
            match item.data.kind.as_str() {
                "login" => {
                    check_login_limit(logins.len())?;
                    let mut sites = Vec::new();
                    let mut had_app_uri = false;
                    for u in &item.data.content.urls {
                        collect_site(u, &mut sites, &mut had_app_uri);
                    }
                    let username = item
                        .data
                        .content
                        .item_email
                        .as_deref()
                        .and_then(clean_username)
                        .or_else(|| {
                            item.data
                                .content
                                .item_username
                                .as_deref()
                                .and_then(clean_username)
                        })
                        .or_else(|| {
                            item.data
                                .content
                                .username
                                .as_deref()
                                .and_then(clean_username)
                        });
                    let password = item.data.content.password.and_then(nonempty_secret);
                    let mut has_totp = item.data.content.totp_uri.0;
                    let mut has_custom = false;
                    for extra in item.data.extra_fields {
                        if extra
                            .kind
                            .as_deref()
                            .is_some_and(|k| k.eq_ignore_ascii_case("totp"))
                        {
                            if extra.data.0 {
                                has_totp = true;
                            }
                        } else if extra.data.0 {
                            has_custom = true;
                        }
                    }
                    if has_totp {
                        left_out.totp += 1;
                    }
                    if item.data.metadata.note.0 {
                        left_out.notes += 1;
                    }
                    if has_custom {
                        left_out.custom_fields += 1;
                    }
                    let name = clean_name(
                        item.data.metadata.name.as_deref(),
                        sites.first().map(String::as_str),
                    );
                    logins.push(ParsedLogin {
                        extra: None,
                        name,
                        sites,
                        had_app_uri,
                        username,
                        password,
                    });
                }
                "creditCard" => skipped.cards += 1,
                "identity" => skipped.identities += 1,
                "note" => skipped.notes += 1,
                _ => skipped.other += 1,
            }
        }
    }
    skipped.finish();
    Ok(ParsedExport {
        source: Source::ProtonPass,
        format,
        logins,
        skipped,
        left_out_fields: left_out,
    })
}

// ============================================================================
// CSV detection & parsing
// ============================================================================

fn parse_csv(text: &str) -> Result<ParsedExport, ImportError> {
    let rows = csv::parse(text).map_err(|err| match err {
        CsvError::TooManyRows => ImportError::new(
            413,
            "too_many_items",
            "That export file has more rows than Kuvo's import limit.",
        ),
        CsvError::UnclosedQuote | CsvError::InvalidQuote | CsvError::TooManyColumns => {
            ImportError::new(
                400,
                "corrupt_file",
                "That CSV export file is damaged or couldn't be read cleanly.",
            )
        }
    })?;
    let mut iter = rows.into_iter();
    let Some(header_row) = iter.next() else {
        return Err(ImportError::new(
            400,
            "file_empty",
            "That export file is empty.",
        ));
    };
    let headers: Vec<String> = header_row
        .iter()
        .map(|cell| cell.trim().to_ascii_lowercase())
        .collect();
    let col = |names: &[&str]| -> Option<usize> {
        headers.iter().position(|h| names.iter().any(|n| h == n))
    };

    // Detect CSV format from header columns.
    if col(&["login_uri"]).is_some()
        && col(&["login_password"]).is_some()
        && col(&["name"]).is_some()
    {
        return parse_bitwarden_csv(&headers, iter);
    }

    if col(&["name"]).is_some()
        && col(&["url"]).is_some()
        && col(&["password"]).is_some()
        && (col(&["vault"]).is_some() || col(&["email"]).is_some())
    {
        return parse_proton_pass_csv(&headers, iter);
    }

    if col(&["title"]).is_some()
        && col(&["url", "website"]).is_some()
        && col(&["username"]).is_some()
        && col(&["password"]).is_some()
    {
        return parse_onepassword_csv(&headers, iter);
    }

    Err(ImportError::new(
        400,
        "unsupported_format",
        UNSUPPORTED_MESSAGE,
    ))
}

fn cell<'a>(row: &'a [Zeroizing<String>], idx: Option<usize>) -> Option<&'a str> {
    idx.and_then(|i| row.get(i)).map(|z| z.as_str())
}

fn row_is_blank(row: &[Zeroizing<String>]) -> bool {
    row.iter().all(|c| c.trim().is_empty())
}

fn is_truthy(val: Option<&str>) -> bool {
    val.is_some_and(|s| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "y"
        )
    })
}

fn parse_bitwarden_csv(
    headers: &[String],
    rows: impl Iterator<Item = Vec<Zeroizing<String>>>,
) -> Result<ParsedExport, ImportError> {
    let idx = |name: &str| headers.iter().position(|h| h == name);
    let i_type = idx("type");
    let i_name = idx("name");
    let i_notes = idx("notes");
    let i_fields = idx("fields");
    let i_uri = idx("login_uri");
    let i_user = idx("login_username");
    let i_pass = idx("login_password");
    let i_totp = idx("login_totp");
    let i_archived = idx("archiveddate").or_else(|| idx("archived"));
    let i_deleted = idx("deleteddate");

    let mut logins = Vec::new();
    let mut skipped = SkippedCounts::default();
    let mut left_out = LeftOutFields::default();

    for mut row in rows {
        if row_is_blank(&row) {
            continue;
        }
        if let Some(a) = cell(&row, i_archived).map(str::trim)
            && !a.is_empty()
            && !a.eq_ignore_ascii_case("false")
            && a != "0"
        {
            skipped.archived_or_trashed += 1;
            continue;
        }
        if let Some(d) = cell(&row, i_deleted).map(str::trim)
            && !d.is_empty()
        {
            skipped.archived_or_trashed += 1;
            continue;
        }
        let kind = cell(&row, i_type)
            .unwrap_or("login")
            .trim()
            .to_ascii_lowercase();
        match kind.as_str() {
            "login" | "" => {
                check_login_limit(logins.len())?;
                let mut sites = Vec::new();
                let mut had_app_uri = false;
                if let Some(raw_uris) = cell(&row, i_uri) {
                    for part in split_uri_list(raw_uris) {
                        collect_site(part, &mut sites, &mut had_app_uri);
                    }
                }
                if cell(&row, i_totp).is_some_and(|s| !s.trim().is_empty()) {
                    left_out.totp += 1;
                }
                if cell(&row, i_notes).is_some_and(|s| !s.trim().is_empty()) {
                    left_out.notes += 1;
                }
                if cell(&row, i_fields).is_some_and(|s| !s.trim().is_empty()) {
                    left_out.custom_fields += 1;
                }
                let username = cell(&row, i_user).and_then(clean_username);
                let name = clean_name(cell(&row, i_name), sites.first().map(String::as_str));
                let password = take_secret_cell(&mut row, i_pass);
                logins.push(ParsedLogin {
                    extra: None,
                    name,
                    sites,
                    had_app_uri,
                    username,
                    password,
                });
            }
            "note" | "securenote" => skipped.notes += 1,
            "card" => skipped.cards += 1,
            "identity" => skipped.identities += 1,
            _ => skipped.other += 1,
        }
    }
    skipped.finish();
    Ok(ParsedExport {
        source: Source::Bitwarden,
        format: Format::Csv,
        logins,
        skipped,
        left_out_fields: left_out,
    })
}

fn parse_onepassword_csv(
    headers: &[String],
    rows: impl Iterator<Item = Vec<Zeroizing<String>>>,
) -> Result<ParsedExport, ImportError> {
    let col = |names: &[&str]| headers.iter().position(|h| names.iter().any(|n| h == n));
    let i_title = col(&["title"]);
    let i_url = col(&["url", "website"]);
    let i_user = col(&["username"]);
    let i_pass = col(&["password"]);
    let i_otp = col(&["otpauth", "one-time password"]);
    let i_archived = col(&["archived", "archived status"]);
    let i_notes = col(&["notes"]);
    let i_type = col(&["type"]);
    let standard = [
        "title",
        "url",
        "website",
        "username",
        "password",
        "otpauth",
        "one-time password",
        "favorite",
        "favorite status",
        "archived",
        "archived status",
        "tags",
        "notes",
        "type",
    ];
    let extra_cols: Vec<usize> = headers
        .iter()
        .enumerate()
        .filter(|(_, h)| !standard.contains(&h.as_str()))
        .map(|(i, _)| i)
        .collect();

    let mut logins = Vec::new();
    let mut skipped = SkippedCounts::default();
    let mut left_out = LeftOutFields::default();

    for mut row in rows {
        if row_is_blank(&row) {
            continue;
        }
        if is_truthy(cell(&row, i_archived)) {
            skipped.archived_or_trashed += 1;
            continue;
        }
        if let Some(kind) = cell(&row, i_type)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            && kind != "login"
        {
            match kind.as_str() {
                "credit card" | "card" => skipped.cards += 1,
                "identity" => skipped.identities += 1,
                "secure note" | "note" => skipped.notes += 1,
                _ => skipped.other += 1,
            }
            continue;
        }
        check_login_limit(logins.len())?;
        let mut sites = Vec::new();
        let mut had_app_uri = false;
        if let Some(raw_url) = cell(&row, i_url) {
            for part in split_uri_list(raw_url) {
                collect_site(part, &mut sites, &mut had_app_uri);
            }
        }
        if cell(&row, i_otp).is_some_and(|s| !s.trim().is_empty()) {
            left_out.totp += 1;
        }
        if cell(&row, i_notes).is_some_and(|s| !s.trim().is_empty()) {
            left_out.notes += 1;
        }
        if extra_cols
            .iter()
            .any(|&i| cell(&row, Some(i)).is_some_and(|s| !s.trim().is_empty()))
        {
            left_out.custom_fields += 1;
        }
        let username = cell(&row, i_user).and_then(clean_username);
        let name = clean_name(cell(&row, i_title), sites.first().map(String::as_str));
        let password = take_secret_cell(&mut row, i_pass);
        logins.push(ParsedLogin {
            extra: None,
            name,
            sites,
            had_app_uri,
            username,
            password,
        });
    }
    skipped.finish();
    Ok(ParsedExport {
        source: Source::OnePassword,
        format: Format::Csv,
        logins,
        skipped,
        left_out_fields: left_out,
    })
}

fn parse_proton_pass_csv(
    headers: &[String],
    rows: impl Iterator<Item = Vec<Zeroizing<String>>>,
) -> Result<ParsedExport, ImportError> {
    let col = |names: &[&str]| headers.iter().position(|h| names.iter().any(|n| h == n));
    let i_name = col(&["name"]);
    let i_url = col(&["url"]);
    let i_email = col(&["email"]);
    let i_user = col(&["username"]);
    let i_pass = col(&["password"]);
    let i_note = col(&["note", "notes"]);
    let i_totp = col(&["totp"]);
    let i_type = col(&["type"]);
    let i_state = col(&["state", "trashed", "archived"]);

    let mut logins = Vec::new();
    let mut skipped = SkippedCounts::default();
    let mut left_out = LeftOutFields::default();

    for mut row in rows {
        if row_is_blank(&row) {
            continue;
        }
        if let Some(state) = cell(&row, i_state).map(str::trim).filter(|s| !s.is_empty()) {
            let low = state.to_ascii_lowercase();
            if low == "2" || low == "trashed" || low == "archived" || low == "true" {
                skipped.archived_or_trashed += 1;
                continue;
            }
        }
        if let Some(kind) = cell(&row, i_type)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            && kind != "login"
        {
            match kind.as_str() {
                "creditcard" | "credit card" | "card" => skipped.cards += 1,
                "identity" => skipped.identities += 1,
                "note" => skipped.notes += 1,
                _ => skipped.other += 1,
            }
            continue;
        }
        check_login_limit(logins.len())?;
        let mut sites = Vec::new();
        let mut had_app_uri = false;
        if let Some(raw_url) = cell(&row, i_url) {
            for part in split_uri_list(raw_url) {
                collect_site(part, &mut sites, &mut had_app_uri);
            }
        }
        if cell(&row, i_totp).is_some_and(|s| !s.trim().is_empty()) {
            left_out.totp += 1;
        }
        if cell(&row, i_note).is_some_and(|s| !s.trim().is_empty()) {
            left_out.notes += 1;
        }
        let username = cell(&row, i_email)
            .and_then(clean_username)
            .or_else(|| cell(&row, i_user).and_then(clean_username));
        let name = clean_name(cell(&row, i_name), sites.first().map(String::as_str));
        let password = take_secret_cell(&mut row, i_pass);
        logins.push(ParsedLogin {
            extra: None,
            name,
            sites,
            had_app_uri,
            username,
            password,
        });
    }
    skipped.finish();
    Ok(ParsedExport {
        source: Source::ProtonPass,
        format: Format::Csv,
        logins,
        skipped,
        left_out_fields: left_out,
    })
}

// ============================================================================
// Shared field normalization helpers
// ============================================================================

fn check_login_limit(count: usize) -> Result<(), ImportError> {
    if count >= MAX_LOGINS {
        return Err(ImportError::new(
            413,
            "too_many_items",
            "That export file has more than 50,000 sign-ins, which is above Kuvo's import limit.",
        ));
    }
    Ok(())
}

fn nonempty_secret(mut val: Zeroizing<String>) -> Option<Secret> {
    if val.is_empty() {
        None
    } else {
        Some(Secret::new(std::mem::take(&mut *val)))
    }
}

fn take_secret_cell(row: &mut [Zeroizing<String>], idx: Option<usize>) -> Option<Secret> {
    let cell = idx.and_then(|i| row.get_mut(i))?;
    if cell.is_empty() {
        None
    } else {
        Some(Secret::new(std::mem::take(&mut **cell)))
    }
}

fn clean_username(raw: &str) -> Option<String> {
    let cleaned = one_line(raw, 200);
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn clean_name(raw: Option<&str>, fallback_site: Option<&str>) -> String {
    if let Some(raw) = raw {
        let cleaned = one_line(raw, 120);
        let trimmed = cleaned.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(site) = fallback_site {
        return one_line(site, 120);
    }
    "Untitled sign-in".to_owned()
}

/// Splits a CSV URI cell when an exporter joins multiple URIs with commas, semicolons, or newlines.
fn split_uri_list(raw: &str) -> Vec<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in trimmed.split(['\r', '\n', ';']) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains(',') {
            let parts: Vec<&str> = line.split(',').map(str::trim).collect();
            let looks_like_multi = parts.len() > 1
                && parts.iter().skip(1).all(|p| {
                    p.contains("://") || (!p.contains(' ') && !p.contains('=') && p.contains('.'))
                });
            if looks_like_multi {
                out.extend(parts.into_iter().filter(|p| !p.is_empty()));
                continue;
            }
        }
        out.push(line);
    }
    out
}

fn collect_site(raw: &str, sites: &mut Vec<String>, had_app_uri: &mut bool) {
    match extract_web_site(raw) {
        SiteOutcome::Web(host) => {
            if !sites.contains(&host) {
                sites.push(host);
            }
        }
        SiteOutcome::AppOnly => *had_app_uri = true,
        SiteOutcome::EmptyOrInvalid => {}
    }
}

enum SiteOutcome {
    Web(String),
    AppOnly,
    EmptyOrInvalid,
}

/// Accepts only `http://`, `https://`, or bare web hostnames (matching `vault::site_of`),
/// rejecting mobile app URIs (`androidapp://`, `iosapp://`) and other non-web schemes.
fn extract_web_site(raw: &str) -> SiteOutcome {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SiteOutcome::EmptyOrInvalid;
    }
    if let Some((scheme, _)) = trimmed.split_once("://") {
        let lower_scheme = scheme.to_ascii_lowercase();
        if lower_scheme == "http" || lower_scheme == "https" {
            return match site_of(trimmed) {
                Some(host) => SiteOutcome::Web(host),
                None => SiteOutcome::EmptyOrInvalid,
            };
        }
        if lower_scheme == "androidapp" || lower_scheme == "iosapp" || lower_scheme.ends_with("app")
        {
            return SiteOutcome::AppOnly;
        }
        return SiteOutcome::EmptyOrInvalid;
    }
    // Check for schemeless non-web URIs like `mailto:a@b`, `androidapp:com.foo`, `javascript:...`
    let authority_prefix = trimmed.split(['/', '?', '#']).next().unwrap_or(trimmed);
    if let Some((left, right)) = authority_prefix.split_once(':') {
        let is_port = !right.is_empty()
            && right.bytes().all(|b| b.is_ascii_digit())
            && right.parse::<u16>().is_ok_and(|p| p > 0);
        if !is_port {
            let lower_left = left.to_ascii_lowercase();
            if lower_left == "androidapp" || lower_left == "iosapp" {
                return SiteOutcome::AppOnly;
            }
            return SiteOutcome::EmptyOrInvalid;
        }
    }
    if trimmed.chars().any(char::is_whitespace) {
        return SiteOutcome::EmptyOrInvalid;
    }
    match site_of(trimmed) {
        Some(host) => SiteOutcome::Web(host),
        None => SiteOutcome::EmptyOrInvalid,
    }
}

/// Canonical site key for duplicate comparison (ignores `www.` prefix and case/scheme/path).
pub(crate) fn canonical_site(site: &str) -> String {
    let lower = site.trim().to_ascii_lowercase();
    let no_dot = lower.strip_suffix('.').unwrap_or(&lower);
    if let Some(rest) = no_dot.strip_prefix("www.")
        && rest.contains('.')
    {
        return rest.to_owned();
    }
    no_dot.to_owned()
}
