//! Signed release admission (box/1 and box/2), before any pack bytes are opened.
//!
//! box/2 is box/1 plus `requires`: the version a computer that had Kuvo before must run, confirmed,
//! before it takes this release (`crate::stone`). Every reader before 0.8.0 takes only `box/1`, so
//! none of them can be offered a box/2 release at all.

use std::{collections::BTreeMap, io};

use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::Release;

pub(crate) const RELEASE_UPDATE_KEY: &str = "iLSFoygG8wg+r2yj+/qnoMHpZIhPKRNLlf9vpEKmx0A=";
// The offline key's raw 32-byte Ed25519 public half, base64 encoded (pinned 12-04; its private
// half never touches an online machine). Releases signed by either key are trusted.
pub const OFFLINE_UPDATE_KEY: &str = "kRwiADDw23nx3wUTNuGGgyXkHS3YKN0s2EvxjYetPps=";
pub const UPDATE_KEYS: &[&str] = &[RELEASE_UPDATE_KEY, OFFLINE_UPDATE_KEY];

/// A scratch installation may use its own fixture key instead of the release pins.
pub fn update_keys(test_key: Option<&str>) -> Vec<String> {
    match test_key {
        Some(key) => vec![key.to_owned()],
        None => UPDATE_KEYS
            .iter()
            .filter(|key| !key.is_empty())
            .map(|key| (*key).to_owned())
            .collect(),
    }
}

/// The keys a Marketplace list is taken from: its own, and the offline one. The release key signs
/// no list. A scratch installation may use its own fixture key instead.
pub fn marketplace_keys(test_key: Option<&str>) -> Vec<String> {
    match test_key {
        Some(key) => vec![key.to_owned()],
        None => vec![crate::marketplace_key::MARKETPLACE_KEY.to_owned(), OFFLINE_UPDATE_KEY.to_owned()],
    }
}

const DOMAIN: &[u8] = b"kuvo-box v1\n";
/// What a Marketplace list's signature starts with, so it's never one of a release.
pub const MARKETPLACE_DOMAIN: &[u8] = b"kuvo-marketplace v1\n";
/// The format every release up to 0.8.0 is signed in, and every reader before 0.8.0 reads.
pub const BOX1: &str = "box/1";
/// The format of every release after 0.8.0: box/1 with a signed `requires`.
pub const BOX2: &str = "box/2";
const INVALID: &str = "That isn't a release.";

/// The most a release's pack may weigh, the box's and the app's alike, in bytes: as it's downloaded, and
/// unpacked. A version keeps these for good, and could never take a later release over them, nor say what
/// to do. So they're many times what one weighs, and only keep a wrong answer from filling the disk: what
/// a pack is, its signed manifest says. `scripts/sign-box.mjs` signs none over them.
pub const LARGEST: u64 = 1_000_000_000;
pub const LARGEST_UNPACKED: u64 = 3_000_000_000;

#[derive(Clone, Debug, Deserialize)]
pub struct Pack {
    pub url: String,
    pub sha256: String,
    /// Its size as it's downloaded. One that can't be read never keeps a computer from the release.
    size: Option<Value>,
}

impl Pack {
    /// The most bytes it can be.
    pub(crate) fn most(&self) -> u64 {
        self.size.as_ref().and_then(Value::as_u64).map_or(LARGEST, |size| size.min(LARGEST))
    }

    fn validate(&self) -> io::Result<()> {
        if is_sha256(&self.sha256) {
            Ok(())
        } else {
            Err(invalid())
        }
    }

    pub fn filename(&self) -> io::Result<String> {
        let url = reqwest::Url::parse(&self.url).map_err(|_| invalid())?;
        let basename = url.path().rsplit('/').find(|part| !part.is_empty());
        let name = basename
            .and_then(|name| {
                percent_encoding::percent_decode_str(name)
                    .decode_utf8()
                    .ok()
            })
            .ok_or_else(invalid)?;
        if !name.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(invalid());
        }
        Ok(name.into_owned())
    }
}

/// The desktop app's version for one target: what a computer that has the app installed takes
/// besides the box's own pack.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct AppPack {
    pub url: String,
    pub sha256: String,
    /// Its size as it's downloaded, in bytes.
    pub size: u64,
    /// What its files take once they're unpacked.
    pub unpacked: u64,
}

impl AppPack {
    fn valid(&self) -> bool {
        is_sha256(&self.sha256)
            && (1..=LARGEST).contains(&self.size)
            && (1..=LARGEST_UNPACKED).contains(&self.unpacked)
            && reqwest::Url::parse(&self.url)
                .is_ok_and(|url| matches!(url.scheme(), "https" | "http"))
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Manifest {
    kuvo: String,
    version: String,
    // COMPAT(2027-03-11): old TS and Rust releases require this field; no new Rust installation uses it.
    // Remove with the last supported pre-independent-agent reader.
    #[serde(default)]
    engine: String,
    spreads: Option<Value>,
    #[serde(rename = "switchAt")]
    switch_at: Option<String>,
    launch: Option<Value>,
    bridge: Option<String>,
    pack: Pack,
    #[serde(default)]
    packs: BTreeMap<String, Pack>,
    /// The app's pack for each target it's built for, named as `packs` names them. Read only where
    /// an app is updated: one that can't be read never keeps the box from its own update.
    apps: Option<Value>,
    /// box/2 only: the version a computer that has Kuvo already must run, confirmed, first (that one
    /// or a later one): 0.8.0 or any release after it, and before this one.
    requires: Option<String>,
    // COMPAT(2027-03-11): only deciding whether an old TypeScript bridge runs on a target.
    // Remove the bridge engine catalogue when the signed TypeScript transition pack is no longer needed.
    #[serde(flatten)]
    engines: EngineCatalogue,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct EngineCatalogue {
    darwin: Option<Value>,
    linux: Option<Value>,
    windows: Option<Value>,
}

#[derive(Deserialize)]
pub(crate) struct EngineBuild {
    #[serde(rename = "url")]
    _url: String,
    #[serde(rename = "integrity")]
    _integrity: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleaseRef {
    pub version: String,
    pub sha256: String,
}

impl ReleaseRef {
    pub fn target(&self) -> io::Result<Release> {
        if !is_sha256(&self.sha256) {
            return Err(invalid());
        }
        format!("versions/{}-{}/bin", self.version, &self.sha256[..12]).parse()
    }
}

/// The bytes in `payload` (base64), signed for `domain` by the one of `keys` the envelope names.
pub fn signed_bytes(domain: &[u8], payload: &str, signature: &str, key: &str, keys: &[String]) -> io::Result<Vec<u8>> {
    let claimed = decode_base64(key);
    let key = keys
        .iter()
        .filter_map(|key| <[u8; 32]>::try_from(decode_base64(key)).ok())
        .find(|key| key.as_slice() == claimed)
        .ok_or_else(|| denied("It isn't signed with a key this machine trusts."))?;
    let mismatch = || denied("Its signature doesn't match.");
    let key = VerifyingKey::from_bytes(&key).map_err(|_| mismatch())?;
    let signature = Signature::from_slice(&decode_base64(signature)).map_err(|_| mismatch())?;
    let decoded = decode_base64(payload);
    let mut signed = Vec::with_capacity(domain.len() + decoded.len());
    signed.extend_from_slice(domain);
    signed.extend_from_slice(&decoded);
    key.verify(&signed, &signature).map_err(|_| mismatch())?;
    Ok(decoded)
}

/// Only signature verification can create this value.
#[derive(Clone, Debug)]
pub struct SignedRelease {
    manifest: Manifest,
}

impl SignedRelease {
    /// A release in either format this reader takes (box/1 and box/2).
    pub fn verify(envelope: &[u8], keys: &[String]) -> io::Result<Self> {
        Self::verify_as(envelope, keys, &[BOX1, BOX2])
    }

    /// A release in one of `formats`. A reader from before box/2 is this with box/1 alone.
    pub(crate) fn verify_as(envelope: &[u8], keys: &[String], formats: &[&str]) -> io::Result<Self> {
        #[derive(Deserialize)]
        struct Envelope {
            manifest: String,
            signature: String,
            key: String,
        }
        let envelope: Envelope = serde_json::from_slice(envelope).map_err(|_| invalid())?;
        let decoded = signed_bytes(DOMAIN, &envelope.manifest, &envelope.signature, &envelope.key, keys)?;

        let value: Value = serde_json::from_slice(&decoded).map_err(|_| invalid())?;
        let integer = |field: &str, minimum: f64| {
            value.get(field).is_none_or(|value| {
                value.as_f64().is_some_and(|number| {
                    number.fract() == 0.0 && (minimum..=9_007_199_254_740_991.0).contains(&number)
                })
            })
        };
        if !integer("layout", 0.0) || !integer("clientProtocol", 1.0) {
            return Err(invalid());
        }
        // Even null is a requirement field. Only box/2 can carry one.
        let requires = value.get("requires").is_some();
        let scheduled = value.get("switchAt").is_some();
        let manifest: Manifest = serde_json::from_value(value).map_err(|_| invalid())?;
        if !formats.contains(&manifest.kuvo.as_str())
            // box/2 names the version it requires, and only it does; it's only ever a Rust release.
            || (manifest.kuvo == BOX1 && requires)
            || (manifest.kuvo == BOX2
                && (!manifest.requires.as_deref().is_some_and(|stop| crate::stone::can_require(&manifest.version, stop))
                    || manifest.launch.as_ref().and_then(Value::as_str) != Some("rust")))
            || (manifest.launch.as_ref().and_then(Value::as_str) != Some("rust")
                && !valid_engine(&manifest.engine))
            || (!manifest.engine.is_empty() && !valid_engine(&manifest.engine))
        {
            return Err(invalid());
        }
        // (A time that's there but can't be read, even null, isn't "at once".)
        if scheduled
            && !manifest.switch_at.as_ref().is_some_and(|at| at.parse::<jiff::Timestamp>().is_ok())
        {
            return Err(invalid());
        }
        manifest.pack.validate()?;
        let release = Self { manifest };
        release
            .reference(&release.manifest.pack)
            .target()
            .map_err(|_| invalid())?;
        for pack in release.manifest.packs.values() {
            pack.validate()?;
        }
        Ok(release)
    }

    pub fn version(&self) -> &str {
        &self.manifest.version
    }

    pub fn engine(&self) -> &str {
        &self.manifest.engine
    }

    /// box/2: the version a computer that has Kuvo already must run, confirmed, before this one.
    pub fn requires(&self) -> Option<&str> {
        self.manifest.requires.as_deref()
    }

    pub fn spreads(&self) -> bool {
        self.manifest.spreads == Some(Value::Bool(true))
    }

    pub fn launches_rust(&self) -> bool {
        self.manifest.launch.as_ref().and_then(Value::as_str) == Some("rust")
    }

    pub(crate) fn bridge(&self) -> Option<&str> {
        self.manifest.bridge.as_deref()
    }

    /// When computers switch to it, in milliseconds since 1970. A release that names no time is
    /// switched to at once: 0.
    pub fn switch_at(&self) -> i64 {
        self.manifest
            .switch_at
            .as_ref()
            .and_then(|at| at.parse::<jiff::Timestamp>().ok())
            .map_or(0, |at| at.as_millisecond())
    }

    pub fn pack_for(&self, target: &str) -> io::Result<&Pack> {
        if self.launches_rust() {
            self.manifest.packs.get(target).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "The release has no pack for this machine.",
                )
            })
        } else {
            Ok(&self.manifest.pack)
        }
    }

    /// The app's pack for `target`; none where the release has no app for it, or names one that
    /// can't be taken.
    pub fn app_for(&self, target: &str) -> Option<AppPack> {
        let pack: AppPack =
            serde_json::from_value(self.manifest.apps.as_ref()?.get(target)?.clone()).ok()?;
        pack.valid().then_some(pack)
    }

    /// COMPAT(2027-03-11): The pack a computer runs this release from: a Rust release's for its target, an earlier
    /// release's only one. A computer that names no target runs the TypeScript box, which is in
    /// none of a Rust release's packs (its compatibility pack, under the same version, is the step
    /// before it).
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub(crate) fn pack_running(&self, target: Option<&str>) -> Option<&Pack> {
        match target {
            Some(target) => self.pack_for(target).ok(),
            None => (!self.launches_rust()).then_some(&self.manifest.pack),
        }
    }

    /// Whether a computer of `target` runs this release: a Rust release has its pack, an earlier
    /// one has its engine for that system.
    pub fn runs_on(&self, target: &str) -> bool {
        if self.launches_rust() {
            self.manifest.packs.contains_key(target)
        } else {
            self.engine_build(target).is_some()
        }
    }

    pub fn reference(&self, pack: &Pack) -> ReleaseRef {
        ReleaseRef {
            version: self.manifest.version.clone(),
            sha256: pack.sha256.clone(),
        }
    }

    pub(crate) fn engine_build(&self, target: &str) -> Option<EngineBuild> {
        self.manifest.engines.build_for(target)
    }
}

impl EngineCatalogue {
    pub(crate) fn build_for(&self, target: &str) -> Option<EngineBuild> {
        let (arch, system) = target.split_once('-')?;
        let catalogue = match system {
            "apple-darwin" => self.darwin.as_ref(),
            "unknown-linux-musl" => self.linux.as_ref(),
            "pc-windows-gnullvm" => self.windows.as_ref(),
            _ => None,
        }?;
        serde_json::from_value(catalogue.get(arch)?.clone()).ok()
    }
}

// These names identify release packs, so WSL selects the Linux pack.
pub fn local_target() -> io::Result<&'static str> {
    pack_target(std::env::consts::OS, std::env::consts::ARCH).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "The release has no pack for this machine.",
        )
    })
}

/// The pack name for a system, given as Rust names its OS and CPU.
pub fn pack_target(os: &str, cpu: &str) -> Option<&'static str> {
    Some(match (os, cpu) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("windows", "x86_64") => "x86_64-pc-windows-gnullvm",
        ("windows", "aarch64") => "aarch64-pc-windows-gnullvm",
        _ => return None,
    })
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_engine(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
}

// The envelope is encoded like Node's Buffer: either alphabet, optional padding.
/// The version a signed record names, before its signature is checked (each reader checks it):
/// enough to tell a record of another release from this one's. None: it isn't one.
pub fn claimed_version(envelope: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Envelope {
        manifest: String,
    }
    let envelope: Envelope = serde_json::from_slice(envelope).ok()?;
    let manifest: Value = serde_json::from_slice(&decode_base64(&envelope.manifest)).ok()?;
    manifest["version"].as_str().map(str::to_owned)
}

fn decode_base64(text: &str) -> Vec<u8> {
    let mut clean: Vec<_> = text
        .bytes()
        .take_while(|&byte| byte != b'=')
        .filter_map(|byte| match byte {
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            b'+' | b'/' | b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => Some(byte),
            _ => None,
        })
        .collect();
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    )
    .decode(clean)
    .unwrap_or_default()
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, INVALID)
}

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
