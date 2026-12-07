//! Encrypted single-file Vault backup format (`.kuvobackup` v1).
//!
//! Wire layout (version 1):
//! ```text
//! [0..12]            Magic: b"KUVOVAULTBK\0" (12 bytes)
//! [12..14]           Format version: u16 big-endian (1)
//! [14..16]           Header length: u16 big-endian (N, 2..=4096)
//! [16..16+N]         Header JSON (UTF-8, exact bytes): kdf, mKiB, t, p, salt, cipher, nonce, compression
//! [16+N..total-48]   Ciphertext: AES-256-GCM(key, nonce, aad = bytes[0..16+N], gzip(JSON payload))
//! [total-48..total-32] AES-256-GCM 128-bit authentication tag (16 bytes)
//! [total-32..total]  SHA-256 integrity digest over bytes[0..total-32] (32 bytes)
//! ```
//!
//! Security notes:
//! - The trailing SHA-256 covers only public bytes (header + ciphertext + tag), so it reveals
//!   nothing about the password or plaintext while safely distinguishing accidental file
//!   corruption or truncation (`damaged_file`) from a wrong password (`wrong_password`).
//! - Cryptographic authenticity still rests solely on AES-256-GCM over the entire preamble
//!   (`magic || version || header_len || header_json`) as AAD plus the ciphertext. Even if an
//!   attacker alters any header or ciphertext byte and recomputes the trailing SHA-256, GCM
//!   authentication fails.
//! - Passwords are normalized to Unicode NFC (preserving leading/trailing spaces verbatim)
//!   before Argon2id v0x13 key derivation.
//! - No type holding a password, key, or vault value implements `Debug`.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Component, Path},
    sync::atomic::{AtomicBool, Ordering},
};

use aes_gcm::{Aes256Gcm, KeyInit, Nonce, Tag, aead::AeadInPlace};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::vault::{
    How, Kind, Values, Who,
    crypto::{self, Key},
};

pub(super) const MAGIC: &[u8; 12] = b"KUVOVAULTBK\0";
pub(super) const FORMAT_VERSION: u16 = 1;
pub(super) const MAX_HEADER_LEN: usize = 4096;
pub(super) const SALT_LEN: usize = 16;
pub(super) const MIN_SALT_LEN: usize = 16;
pub(super) const MAX_SALT_LEN: usize = 32;
pub(super) const NONCE_LEN: usize = 12;
pub(super) const TAG_LEN: usize = 16;
pub(super) const CHECKSUM_LEN: usize = 32;
/// Magic(12) + version(2) + header_len(2) + min header(2) + min ciphertext(1) + tag(16) + sha256(32)
pub(super) const MIN_FILE_LEN: usize = 12 + 2 + 2 + 2 + 1 + TAG_LEN + CHECKSUM_LEN;

/// Maximum `.kuvobackup` file size read from disk (256 MiB).
pub(super) const MAX_BACKUP_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum uncompressed JSON payload size after gzip decode (512 MiB).
pub(super) const MAX_UNCOMPRESSED_PAYLOAD_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum items accepted from one backup file.
pub(super) const MAX_ITEMS: usize = 100_000;

/// Minimum password length (in Unicode scalar values after NFC normalization).
pub(super) const MIN_PASSWORD_CHARS: usize = 8;

/// Default Argon2id v0x13 parameters (RFC 9106 memory-constrained recommendation):
/// 64 MiB memory, 3 iterations, 1 lane. Strong offline resistance while fitting
/// comfortably on a 2 GiB small server without swap.
pub(super) const DEFAULT_ARGON2_M_KIB: u32 = 65_536;
pub(super) const DEFAULT_ARGON2_T: u32 = 3;
pub(super) const DEFAULT_ARGON2_P: u32 = 1;

/// Bounds enforced on untrusted headers before running Argon2id so a crafted file
/// cannot exhaust memory or CPU.
pub(super) const MIN_ARGON2_M_KIB: u32 = 8_192;
pub(super) const MAX_ARGON2_M_KIB: u32 = 262_144;
pub(super) const MIN_ARGON2_T: u32 = 1;
pub(super) const MAX_ARGON2_T: u32 = 10;
pub(super) const MIN_ARGON2_P: u32 = 1;
pub(super) const MAX_ARGON2_P: u32 = 4;

pub(super) const WRONG_PASSWORD_MESSAGE: &str = "That password didn't open this backup.";
pub(super) const DAMAGED_FILE_MESSAGE: &str = "This backup file is damaged or incomplete.";
pub(super) const NOT_A_BACKUP_MESSAGE: &str =
    "This file isn't a Kuvo Vault backup, or it was damaged.";
pub(super) const NEWER_VERSION_MESSAGE: &str =
    "This backup was made by a newer version of Kuvo Code. Update Kuvo Code to open it.";

/// Password supplied by the caller. Intentionally does NOT implement `Debug`,
/// `Display`, or `Serialize`.
#[derive(Deserialize)]
#[serde(transparent)]
pub(super) struct Password(Zeroizing<String>);

impl Password {
    #[cfg(test)]
    pub(super) fn new(text: impl Into<String>) -> Self {
        Self(Zeroizing::new(text.into()))
    }

    /// Normalize to Unicode NFC while preserving all spaces (including leading/trailing).
    pub(super) fn normalized(&self) -> Zeroizing<String> {
        Zeroizing::new(self.0.nfc().collect())
    }

    /// Validate password for creating a new backup: at least 8 characters, no other rules.
    pub(super) fn validate_for_backup(&self) -> Result<Zeroizing<String>, BackupError> {
        let normalized = self.normalized();
        if normalized.chars().count() < MIN_PASSWORD_CHARS {
            return Err(BackupError::new(
                400,
                "password_too_short",
                "Choose a password with at least 8 characters.",
            ));
        }
        Ok(normalized)
    }
}

#[derive(Debug, Clone)]
pub(super) struct BackupError {
    pub status: u16,
    pub code: &'static str,
    pub message: Cow<'static, str>,
}

impl BackupError {
    pub(super) fn new(
        status: u16,
        code: &'static str,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct KdfParams {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

impl KdfParams {
    pub(super) const fn default_v1() -> Self {
        Self {
            m_kib: DEFAULT_ARGON2_M_KIB,
            t: DEFAULT_ARGON2_T,
            p: DEFAULT_ARGON2_P,
        }
    }

    pub(super) fn validate(self) -> Result<Params, BackupError> {
        if !(MIN_ARGON2_M_KIB..=MAX_ARGON2_M_KIB).contains(&self.m_kib)
            || !(MIN_ARGON2_T..=MAX_ARGON2_T).contains(&self.t)
            || !(MIN_ARGON2_P..=MAX_ARGON2_P).contains(&self.p)
            || self.m_kib < 8 * self.p
        {
            return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
        }
        Params::new(self.m_kib, self.t, self.p, Some(32))
            .map_err(|_| BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileHeader {
    kdf: String,
    #[serde(rename = "mKiB")]
    m_kib: u32,
    t: u32,
    p: u32,
    salt: String,
    cipher: String,
    nonce: String,
    compression: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BackupGrant {
    pub who: Who,
    pub how: How,
}

/// One backed-up Vault item with its decrypted values and permissions.
/// Intentionally does NOT implement `Debug`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BackupItem {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_only: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub only_here: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<u64>,
    #[serde(serialize_with = "serialize_values")]
    pub values: Values,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<BackupGrant>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn serialize_values<S: serde::Serializer>(
    values: &Values,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    values
        .iter()
        .map(|(field, secret)| (field.as_str(), secret.expose()))
        .collect::<BTreeMap<_, _>>()
        .serialize(serializer)
}

/// Decrypted contents of a `.kuvobackup` file. Intentionally does NOT implement `Debug`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BackupPayload {
    pub version: u32,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    pub items: Vec<BackupItem>,
}

/// Derive a 32-byte AES-256 key from a normalized password and salt using Argon2id v0x13.
pub(super) fn derive_key(
    normalized_password: &str,
    salt: &[u8],
    params: KdfParams,
) -> Result<Key, BackupError> {
    let argon2_params = params.validate()?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, argon2_params);
    let mut key = Zeroizing::new([0u8; 32]);
    argon2
        .hash_password_into(normalized_password.as_bytes(), salt, key.as_mut())
        .map_err(|_| {
            BackupError::new(
                503,
                "kdf_failed",
                "Couldn't derive the backup encryption key.",
            )
        })?;
    Ok(key)
}

/// Seal a `BackupPayload` into `.kuvobackup` v1 bytes using the default Argon2id settings.
pub(super) fn seal_bytes(
    payload: &BackupPayload,
    normalized_password: &str,
) -> Result<(Vec<u8>, Key), BackupError> {
    seal_bytes_with_params(payload, normalized_password, KdfParams::default_v1())
}

/// Seal a `BackupPayload` into `.kuvobackup` v1 bytes with explicit Argon2id parameters.
pub(super) fn seal_bytes_with_params(
    payload: &BackupPayload,
    normalized_password: &str,
    params: KdfParams,
) -> Result<(Vec<u8>, Key), BackupError> {
    params.validate()?;

    let mut plain = Zeroizing::new(Vec::new());
    serde_json::to_writer(&mut *plain, payload).map_err(|_| {
        BackupError::new(503, "encode_failed", "Couldn't encode the Vault backup.")
    })?;

    let mut compressed = Zeroizing::new(Vec::new());
    {
        let mut encoder = GzEncoder::new(&mut *compressed, Compression::fast());
        encoder.write_all(&plain).map_err(|_| {
            BackupError::new(503, "encode_failed", "Couldn't compress the Vault backup.")
        })?;
        encoder.finish().map_err(|_| {
            BackupError::new(503, "encode_failed", "Couldn't compress the Vault backup.")
        })?;
    }
    drop(plain);

    let salt = crypto::random::<SALT_LEN>().map_err(|_| {
        BackupError::new(
            503,
            "random_failed",
            "Couldn't generate randomness for the Vault backup.",
        )
    })?;
    let nonce = crypto::random::<NONCE_LEN>().map_err(|_| {
        BackupError::new(
            503,
            "random_failed",
            "Couldn't generate randomness for the Vault backup.",
        )
    })?;

    let key = derive_key(normalized_password, &*salt, params)?;

    let header = FileHeader {
        kdf: "argon2id".into(),
        m_kib: params.m_kib,
        t: params.t,
        p: params.p,
        salt: URL_SAFE_NO_PAD.encode(&*salt),
        cipher: "aes-256-gcm".into(),
        nonce: URL_SAFE_NO_PAD.encode(&*nonce),
        compression: "gzip".into(),
    };
    let header_bytes = serde_json::to_vec(&header).map_err(|_| {
        BackupError::new(503, "encode_failed", "Couldn't encode the backup header.")
    })?;
    if header_bytes.len() > MAX_HEADER_LEN {
        return Err(BackupError::new(
            503,
            "encode_failed",
            "Couldn't encode the backup header.",
        ));
    }

    let mut preamble = Vec::with_capacity(16 + header_bytes.len());
    preamble.extend_from_slice(MAGIC);
    preamble.extend_from_slice(&FORMAT_VERSION.to_be_bytes());
    preamble.extend_from_slice(&(header_bytes.len() as u16).to_be_bytes());
    preamble.extend_from_slice(&header_bytes);

    let tag = Aes256Gcm::new((&*key).into())
        .encrypt_in_place_detached(
            Nonce::from_slice(&*nonce),
            &preamble,
            compressed.as_mut_slice(),
        )
        .map_err(|_| {
            BackupError::new(503, "encrypt_failed", "Couldn't encrypt the Vault backup.")
        })?;

    let total_len = preamble.len() + compressed.len() + TAG_LEN + CHECKSUM_LEN;
    let mut output = Vec::with_capacity(total_len);
    output.extend_from_slice(&preamble);
    output.extend_from_slice(&compressed);
    output.extend_from_slice(&tag);
    // `compressed` now holds ciphertext, and drops (zeroizing its buffer) immediately.
    drop(compressed);

    let digest: [u8; 32] = Sha256::digest(&output).into();
    output.extend_from_slice(&digest);

    Ok((output, key))
}

struct ParsedEnvelope<'a> {
    aad: &'a [u8],
    ciphertext: &'a [u8],
    tag: &'a [u8],
    kdf: KdfParams,
    salt: Vec<u8>,
    nonce: [u8; NONCE_LEN],
}

fn parse_envelope(bytes: &[u8]) -> Result<ParsedEnvelope<'_>, BackupError> {
    if bytes.len() < 16 || &bytes[..12] != MAGIC {
        return Err(BackupError::new(400, "damaged_file", NOT_A_BACKUP_MESSAGE));
    }
    let version = u16::from_be_bytes([bytes[12], bytes[13]]);
    if version > FORMAT_VERSION {
        return Err(BackupError::new(
            400,
            "unsupported_version",
            NEWER_VERSION_MESSAGE,
        ));
    }
    if version == 0 || bytes.len() < MIN_FILE_LEN {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }

    let body_end = bytes.len() - CHECKSUM_LEN;
    let expected_digest: [u8; 32] = Sha256::digest(&bytes[..body_end]).into();
    let stored_digest = &bytes[body_end..];
    if !bool::from(expected_digest.ct_eq(stored_digest)) {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }

    let header_len = u16::from_be_bytes([bytes[14], bytes[15]]) as usize;
    if !(2..=MAX_HEADER_LEN).contains(&header_len) {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }
    let header_end = 16 + header_len;
    let ciphertext_end = body_end.checked_sub(TAG_LEN).ok_or_else(|| {
        BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE)
    })?;
    if header_end >= ciphertext_end {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }

    let header: FileHeader = serde_json::from_slice(&bytes[16..header_end])
        .map_err(|_| BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE))?;
    if header.kdf != "argon2id" || header.cipher != "aes-256-gcm" || header.compression != "gzip" {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }

    let kdf = KdfParams {
        m_kib: header.m_kib,
        t: header.t,
        p: header.p,
    };
    kdf.validate()?;

    let salt = URL_SAFE_NO_PAD
        .decode(&header.salt)
        .map_err(|_| BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE))?;
    if !(MIN_SALT_LEN..=MAX_SALT_LEN).contains(&salt.len()) {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }

    let nonce_vec = URL_SAFE_NO_PAD
        .decode(&header.nonce)
        .map_err(|_| BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE))?;
    let nonce: [u8; NONCE_LEN] = nonce_vec
        .try_into()
        .map_err(|_| BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE))?;

    Ok(ParsedEnvelope {
        aad: &bytes[..header_end],
        ciphertext: &bytes[header_end..ciphertext_end],
        tag: &bytes[ciphertext_end..body_end],
        kdf,
        salt,
        nonce,
    })
}

fn decrypt_envelope_with_key(
    envelope: &ParsedEnvelope<'_>,
    key: &Key,
) -> Result<BackupPayload, BackupError> {
    let mut plaintext = Zeroizing::new(envelope.ciphertext.to_vec());
    Aes256Gcm::new((&**key).into())
        .decrypt_in_place_detached(
            Nonce::from_slice(&envelope.nonce),
            envelope.aad,
            plaintext.as_mut_slice(),
            Tag::from_slice(envelope.tag),
        )
        .map_err(|_| BackupError::new(400, "wrong_password", WRONG_PASSWORD_MESSAGE))?;

    let mut json_bytes = Zeroizing::new(Vec::new());
    {
        let mut decoder = GzDecoder::new(plaintext.as_slice())
            .take(MAX_UNCOMPRESSED_PAYLOAD_BYTES + 1);
        decoder
            .read_to_end(&mut json_bytes)
            .map_err(|_| BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE))?;
    }
    drop(plaintext);

    if json_bytes.len() as u64 > MAX_UNCOMPRESSED_PAYLOAD_BYTES {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }

    let payload: BackupPayload = serde_json::from_slice(&json_bytes)
        .map_err(|_| BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE))?;
    drop(json_bytes);

    if payload.version != u32::from(FORMAT_VERSION) {
        return Err(if payload.version > u32::from(FORMAT_VERSION) {
            BackupError::new(400, "unsupported_version", NEWER_VERSION_MESSAGE)
        } else {
            BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE)
        });
    }
    if payload.items.len() > MAX_ITEMS {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }

    Ok(payload)
}

/// Authenticate, decrypt, decompress, and parse `.kuvobackup` bytes with `password`.
pub(super) fn open_bytes(bytes: &[u8], password: &Password) -> Result<BackupPayload, BackupError> {
    let envelope = parse_envelope(bytes)?;
    let normalized = password.normalized();
    if normalized.is_empty() {
        return Err(BackupError::new(
            400,
            "wrong_password",
            WRONG_PASSWORD_MESSAGE,
        ));
    }
    let key = derive_key(&normalized, &envelope.salt, envelope.kdf)?;
    drop(normalized);
    decrypt_envelope_with_key(&envelope, &key)
}

/// Read a `.kuvobackup` file from disk (rejecting folders, symlinks, and oversized files)
/// and open it with `password`.
pub(super) fn open_file(path: &Path, password: &Password) -> Result<BackupPayload, BackupError> {
    validate_readable_path(path)?;
    let file = kuvo_os::files::open_plain(path).map_err(map_read_io_error)?;
    let meta = file.metadata().map_err(map_read_io_error)?;
    if !meta.file_type().is_file() {
        return Err(BackupError::new(
            400,
            "invalid_path",
            "Choose a regular backup file, not a folder or link.",
        ));
    }
    if meta.len() == 0 {
        return Err(BackupError::new(400, "damaged_file", DAMAGED_FILE_MESSAGE));
    }
    if meta.len() > MAX_BACKUP_FILE_BYTES {
        return Err(BackupError::new(
            413,
            "file_too_large",
            "That backup file is larger than Kuvo's 256 MB limit.",
        ));
    }
    let mut raw = Vec::with_capacity(meta.len().min(MAX_BACKUP_FILE_BYTES) as usize);
    file.take(MAX_BACKUP_FILE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(map_read_io_error)?;
    if raw.len() as u64 > MAX_BACKUP_FILE_BYTES {
        return Err(BackupError::new(
            413,
            "file_too_large",
            "That backup file is larger than Kuvo's 256 MB limit.",
        ));
    }
    open_bytes(&raw, password)
}

/// Validate destination path before doing any heavy work (Argon2id / vault read).
pub(super) fn validate_destination_path(path: &Path) -> Result<&Path, BackupError> {
    if path.as_os_str().is_empty()
        || !path.is_absolute()
        || path.to_string_lossy().contains('\0')
    {
        return Err(BackupError::new(
            400,
            "invalid_path",
            "Choose where on this computer to save the backup.",
        ));
    }
    // Reject paths ending in `.` or `..` or `/` (no regular file name).
    match path.components().next_back() {
        Some(Component::Normal(_)) => {}
        _ => {
            return Err(BackupError::new(
                400,
                "path_is_folder",
                "Choose a file name for the backup, not a folder.",
            ));
        }
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).ok_or_else(|| {
        BackupError::new(
            400,
            "invalid_path",
            "Choose a file inside an existing folder.",
        )
    })?;

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(BackupError::new(
                    400,
                    "path_is_link",
                    "Choose a real file path for the backup, not a symbolic link.",
                ));
            }
            if meta.is_dir() {
                return Err(BackupError::new(
                    400,
                    "path_is_folder",
                    "Choose a file name for the backup, not a folder.",
                ));
            }
            if !meta.is_file() {
                return Err(BackupError::new(
                    400,
                    "invalid_path",
                    "Choose a regular file path for the backup.",
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(map_write_io_error(error)),
    }

    let parent_meta = fs::metadata(parent).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => {
            BackupError::new(404, "folder_not_found", "That folder doesn't exist.")
        }
        _ => map_write_io_error(error),
    })?;
    if !parent_meta.is_dir() {
        return Err(BackupError::new(
            400,
            "invalid_path",
            "Choose a file inside an existing folder.",
        ));
    }
    if !kuvo_os::files::may_write(parent, &parent_meta) {
        return Err(BackupError::new(
            403,
            "path_not_writable",
            "Kuvo can't write to that folder; choose another location.",
        ));
    }
    Ok(parent)
}

fn validate_readable_path(path: &Path) -> Result<(), BackupError> {
    if path.as_os_str().is_empty()
        || !path.is_absolute()
        || path.to_string_lossy().contains('\0')
    {
        return Err(BackupError::new(
            400,
            "invalid_path",
            "Choose a backup file on this computer.",
        ));
    }
    let meta = fs::symlink_metadata(path).map_err(map_read_io_error)?;
    if meta.file_type().is_symlink() {
        return Err(BackupError::new(
            400,
            "path_is_link",
            "Choose the backup file itself, not a symbolic link.",
        ));
    }
    if meta.is_dir() {
        return Err(BackupError::new(
            400,
            "path_is_folder",
            "Choose a backup file, not a folder.",
        ));
    }
    if !meta.is_file() {
        return Err(BackupError::new(
            400,
            "invalid_path",
            "Choose a regular backup file.",
        ));
    }
    Ok(())
}

/// Write sealed ciphertext to a private temporary file beside `path`, sync it,
/// read it back from disk and verify authenticity + item count, then atomically
/// rename into `path`.
///
/// Any failure or cancellation drops the `NamedTempFile` / `TempPath`, leaving
/// nothing behind and keeping any existing file at `path` untouched.
pub(super) fn write_verified_file(
    path: &Path,
    sealed: &[u8],
    key: &Key,
    expected_items: usize,
    cancelled: &AtomicBool,
) -> Result<u64, BackupError> {
    let parent = validate_destination_path(path)?;

    if cancelled.load(Ordering::Acquire) {
        return Err(BackupError::new(
            503,
            "backup_cancelled",
            "The backup was cancelled before it finished.",
        ));
    }

    // Fail fast on obvious lack of space without creating a temp file.
    if let Ok(space) = kuvo_os::files::disk_space(parent)
        && space.available < sealed.len() as u64
    {
        return Err(BackupError::new(
            507,
            "no_space",
            "There isn't enough free disk space to save the backup.",
        ));
    }

    let mut temp = tempfile::Builder::new()
        .prefix(".kuvo-backup-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(map_write_io_error)?;
    kuvo_os::files::private_file(temp.as_file()).map_err(map_write_io_error)?;
    temp.as_file_mut()
        .write_all(sealed)
        .map_err(map_write_io_error)?;
    temp.as_file_mut().flush().map_err(map_write_io_error)?;
    temp.as_file().sync_all().map_err(map_write_io_error)?;

    backup_cut("after-write")?;
    if cancelled.load(Ordering::Acquire) {
        return Err(BackupError::new(
            503,
            "backup_cancelled",
            "The backup was cancelled before it finished.",
        ));
    }

    // Read the written temporary file back from disk and verify it end-to-end.
    verify_written_file(temp.path(), sealed.len(), key, expected_items)?;

    // Re-check destination right before rename so a link or directory swapped in
    // while encrypting cannot be overwritten.
    validate_destination_path(path)?;

    backup_cut("before-rename")?;
    if cancelled.load(Ordering::Acquire) {
        return Err(BackupError::new(
            503,
            "backup_cancelled",
            "The backup was cancelled before it finished.",
        ));
    }

    let temp_path = temp.into_temp_path();
    kuvo_os::files::replace(&temp_path, path).map_err(map_write_io_error)?;
    // Disarm TempPath cleanup now that the file lives at `path` (dropping a renamed
    // TempPath would ignore NotFound, but `keep()` makes the ownership transfer explicit).
    let _ = temp_path.keep();
    let _ = kuvo_os::files::sync_dir(parent);
    Ok(sealed.len() as u64)
}

fn verify_written_file(
    temp_path: &Path,
    expected_len: usize,
    key: &Key,
    expected_items: usize,
) -> Result<(), BackupError> {
    let mut file = kuvo_os::files::open_plain(temp_path).map_err(|_| {
        BackupError::new(
            503,
            "verify_failed",
            "Kuvo couldn't read back the backup file to verify it. Nothing was saved.",
        )
    })?;
    let meta = file.metadata().map_err(|_| {
        BackupError::new(
            503,
            "verify_failed",
            "Kuvo couldn't verify the backup file. Nothing was saved.",
        )
    })?;
    if !meta.is_file() || meta.len() != expected_len as u64 {
        return Err(BackupError::new(
            503,
            "verify_failed",
            "The written backup file didn't match its expected size. Nothing was saved.",
        ));
    }
    let mut read_back = Vec::with_capacity(expected_len);
    file.read_to_end(&mut read_back).map_err(|_| {
        BackupError::new(
            503,
            "verify_failed",
            "Kuvo couldn't read back the backup file to verify it. Nothing was saved.",
        )
    })?;
    if read_back.len() != expected_len {
        return Err(BackupError::new(
            503,
            "verify_failed",
            "The written backup file was incomplete. Nothing was saved.",
        ));
    }
    let envelope = parse_envelope(&read_back).map_err(|_| {
        BackupError::new(
            503,
            "verify_failed",
            "The backup file failed verification after writing. Nothing was saved.",
        )
    })?;
    let payload = decrypt_envelope_with_key(&envelope, key).map_err(|_| {
        BackupError::new(
            503,
            "verify_failed",
            "The backup file failed decryption verification after writing. Nothing was saved.",
        )
    })?;
    if payload.items.len() != expected_items {
        return Err(BackupError::new(
            503,
            "verify_failed",
            "The backup file didn't contain every expected item. Nothing was saved.",
        ));
    }
    Ok(())
}

pub(super) fn map_write_io_error(error: io::Error) -> BackupError {
    if is_no_space(&error) {
        return BackupError::new(
            507,
            "no_space",
            "There isn't enough free disk space to save the backup.",
        );
    }
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => BackupError::new(
            403,
            "path_not_writable",
            "Kuvo can't write to that folder; choose another location.",
        ),
        io::ErrorKind::NotFound => BackupError::new(
            404,
            "folder_not_found",
            "That folder doesn't exist.",
        ),
        io::ErrorKind::IsADirectory => BackupError::new(
            400,
            "path_is_folder",
            "Choose a file name for the backup, not a folder.",
        ),
        _ => BackupError::new(
            503,
            "write_failed",
            "Kuvo couldn't save the backup file there.",
        ),
    }
}

fn map_read_io_error(error: io::Error) -> BackupError {
    if kuvo_os::files::node_error_code(&error) == Some("ELOOP") {
        return BackupError::new(
            400,
            "path_is_link",
            "Choose the backup file itself, not a symbolic link.",
        );
    }
    match error.kind() {
        io::ErrorKind::NotFound => BackupError::new(
            404,
            "file_not_found",
            "That backup file couldn't be found.",
        ),
        io::ErrorKind::PermissionDenied => BackupError::new(
            403,
            "file_unreadable",
            "Kuvo couldn't read that backup file; check its permissions.",
        ),
        io::ErrorKind::IsADirectory => BackupError::new(
            400,
            "path_is_folder",
            "Choose a backup file, not a folder.",
        ),
        _ => BackupError::new(
            403,
            "file_unreadable",
            "Kuvo couldn't read that backup file.",
        ),
    }
}

fn is_no_space(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::StorageFull
        || kuvo_os::files::libuv_words(error) == Some("no space left on device")
}

/// Test-only kill point to simulate a failure or stop mid-backup.
#[cfg(not(test))]
#[inline(always)]
fn backup_cut(_step: &'static str) -> Result<(), BackupError> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    static BACKUP_CUT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn backup_cut(step: &'static str) -> Result<(), BackupError> {
    if BACKUP_CUT.with(|cut| cut.get() == Some(step)) {
        BACKUP_CUT.with(|cut| cut.set(None));
        return Err(BackupError::new(
            503,
            "write_failed",
            format!("backup stopped at {step}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn set_backup_cut(step: Option<&'static str>) {
    BACKUP_CUT.with(|cut| cut.set(step));
}
