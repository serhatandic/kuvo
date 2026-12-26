use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kuvo_store::{
    files,
    locks::{FileLock, file_lock_within},
    vault_rows::{self, Kept, Kind, VaultRows},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::{
    Error, Result,
    crypto::{self, Key},
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum File {
    Items,
    Grants,
    Paused,
}

impl File {
    pub const ALL: [Self; 3] = [Self::Items, Self::Grants, Self::Paused];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Items => "items",
            Self::Grants => "grants",
            Self::Paused => "paused",
        }
    }

    const fn filename(self) -> &'static str {
        match self {
            Self::Items => "items.json",
            Self::Grants => "grants.json",
            Self::Paused => "paused.json",
        }
    }

    /// What it is in the Vault's records (`vault.db`). None: it's a file of its own.
    pub(super) const fn kind(self) -> Option<Kind> {
        match self {
            Self::Items => Some(Kind::Items),
            Self::Grants => Some(Kind::Grants),
            Self::Paused => None,
        }
    }

    pub(super) const fn of(kind: Kind) -> Self {
        match kind {
            Kind::Items => Self::Items,
            Kind::Grants => Self::Grants,
        }
    }
}

pub type Generation = u64;

/// What's left in the place of `items.json` and `grants.json` once they're in `vault.db`: a version
/// that every earlier Kuvo refuses, so none takes the file for a new vault's. It also says that
/// there is a `vault.db`: one that's missing beside it was lost.
const MOVED: &[u8] = b"{\"v\":3,\"in\":\"vault.db\"}\n";

/// The items and who may use them, in `vault.db` once they're in it, and until then in a signed
/// file each. Which of the two counts is `in_rows`'s to say; the pause is always a file.
pub struct Signed {
    home: PathBuf,
    folder: PathBuf,
    pub(super) rows: VaultRows,
    newest: BTreeMap<File, Generation>,
    tampered: BTreeSet<File>,
    seen: BTreeMap<File, Seen>,
}

/// What a file held when it was last checked or written here. While its bytes are still those,
/// they need no checking again: with tens of thousands of items that's most of a change's time.
struct Seen {
    bytes: [u8; 32],
    /// The key it was checked with, as what it signs an empty file with.
    key: String,
    r#gen: Generation,
    /// Of the data as it's signed.
    digest: String,
    data: Box<dyn Any + Send + Sync>,
}

#[derive(Deserialize, Serialize)]
struct Envelope {
    r#gen: Generation,
    data: Value,
    sig: String,
}

impl Signed {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
            folder: home.join("box/vault"),
            rows: VaultRows::of(home),
            newest: BTreeMap::new(),
            tampered: BTreeSet::new(),
            seen: BTreeMap::new(),
        }
    }

    /// Whether there ever was any of it. (Where that can't be told, there was.)
    pub fn exists(&self, file: File) -> bool {
        match (file.kind(), self.in_rows()) {
            (Some(_), Err(_)) => true,
            (Some(kind), Ok(true)) => match self.rows.head(kind) {
                Ok(Some(head)) => head.number > 0,
                Ok(None) => self.had_rows(kind).unwrap_or(true),
                Err(_) => true,
            },
            _ => self.folder.join(file.filename()).exists(),
        }
    }

    /// Whether the items and who may use them are in `vault.db`, or go there as the first are
    /// kept. False: in the files earlier versions keep, also while an update is on trial, as the
    /// version it may go back to reads only those.
    pub(super) fn in_rows(&self) -> Result<bool> {
        for file in [File::Items, File::Grants] {
            if let Some(moved) = self.moved(file)? {
                return Ok(moved);
            }
        }
        let there = |path: &Path| path.try_exists().map_err(|error| Error::disk("Couldn't read the vault's metadata.", error));
        // (A first change an earlier version, or this one on trial, didn't come to the end of.)
        if there(&self.home.join(super::store::TRANSACTION))? {
            return Ok(false);
        }
        Ok(there(&self.home.join(vault_rows::FILE))? || !kuvo_store::kuvo_updates::on_trial(&self.home))
    }

    /// Whether the file says it went to `vault.db`. None: there's no such file.
    fn moved(&self, file: File) -> Result<Option<bool>> {
        Ok(self.bytes(file)?.map(|bytes| {
            bytes.len() < 1_000 && serde_json::from_slice::<Value>(&bytes).is_ok_and(|kept| kept.get("v") == Some(&Value::from(3)))
        }))
    }

    /// Says in the files' places that `vault.db` has them now: the items' first, as that one counts.
    pub(super) fn mark_moved(&self) -> Result<()> {
        for file in [File::Items, File::Grants] {
            if self.moved(file)? != Some(true) {
                files::write_secret(&self.folder.join(file.filename()), MOVED)
                    .map_err(|error| Error::disk("Couldn't write the vault's metadata.", error))?;
                super::cut(match file { File::Items => "items moved", _ => "grants moved" })?;
            }
        }
        Ok(())
    }

    /// Whether a kind `vault.db` has nothing of was there before: both are from the first item on.
    fn had_rows(&self, kind: Kind) -> Result<bool> {
        if self.moved(File::Items)? == Some(true) || self.moved(File::Grants)? == Some(true) {
            return Ok(true);
        }
        let other = match kind { Kind::Items => Kind::Grants, Kind::Grants => Kind::Items };
        Ok(self.rows.head(other).map_err(unread)?.is_some())
    }

    pub fn tampered(&self) -> bool {
        !self.tampered.is_empty()
    }

    pub(crate) fn was_tampered(&self, file: File) -> bool {
        self.tampered.contains(&file)
    }

    pub(crate) fn mark_tampered(&mut self, file: File) {
        self.tampered.insert(file);
    }

    pub fn newest(&self, file: File) -> Option<Generation> {
        self.newest.get(&file).copied()
    }

    pub fn remember(&mut self, file: File, generation: Generation) {
        let newest = self.newest.entry(file).or_default();
        *newest = (*newest).max(generation);
    }

    pub fn generations(&self) -> BTreeMap<String, Generation> {
        #[derive(Deserialize)]
        struct Kept {
            r#gen: Generation,
        }
        let in_rows = self.in_rows().unwrap_or(false);
        File::ALL
            .into_iter()
            .map(|file| {
                if let Some(kind) = file.kind().filter(|_| in_rows) {
                    return (file.name().into(), self.rows.head(kind).ok().flatten().map_or(0, |head| head.number));
                }
                let generation = self
                    .bytes(file).ok().flatten()
                    .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok())
                    .map_or(0, |kept| kept.r#gen);
                (file.name().into(), generation)
            })
            .collect()
    }

    /// The digest of the data that was last read or written (`read_for_change`).
    pub(crate) fn digest(&self, file: File) -> Option<&str> {
        self.seen.get(&file).map(|seen| seen.digest.as_str())
    }

    pub(crate) fn read<T: DeserializeOwned + Clone + Send + Sync + 'static>(
        &mut self,
        file: File,
        key: Option<&Key>,
    ) -> Result<Option<T>> {
        if let Some(kind) = file.kind() {
            if self.in_rows()? {
                return self.read_rows(file, kind, key);
            }
            // (A file from before they went to `vault.db`, put back over what says so.)
            if let Ok(Some(head)) = self.rows.head(kind) {
                self.remember(file, head.number);
            }
        }
        let Some(bytes) = self.bytes(file)? else {
            if self.newest(file).is_some_and(|generation| generation > 0) {
                self.mark_tampered(file);
            }
            self.seen.remove(&file);
            return Ok(None);
        };
        let hash: [u8; 32] = Sha256::digest(&bytes).into();
        if let (Some(seen), Some(key)) = (self.seen.get(&file), key)
            && seen.bytes == hash
            && seen.r#gen >= self.newest(file).unwrap_or_default()
            && seen.key == signature(key, file, 0, "")
            && let Some(data) = seen.data.downcast_ref::<T>()
        {
            let (data, generation) = (data.clone(), seen.r#gen);
            self.remember(file, generation);
            self.tampered.remove(&file);
            return Ok(Some(data));
        }
        self.seen.remove(&file);
        let Some(value) = envelope(file, &bytes)? else {
            self.mark_tampered(file);
            return Ok(None);
        };
        let Some(key) = key else { return Ok(None) };
        let Ok(kept) = serde_json::from_value::<Envelope>(value) else {
            self.mark_tampered(file);
            return Ok(None);
        };
        drop(bytes);
        let text = stringify(&kept.data);
        let signed = signature(key, file, kept.r#gen, &text);
        if !bool::from(signed.as_bytes().ct_eq(kept.sig.as_bytes()))
            || kept.r#gen < self.newest(file).unwrap_or_default()
        {
            self.mark_tampered(file);
            return Ok(None);
        }
        match serde_json::from_value::<T>(kept.data) {
            Ok(data) => {
                self.seen.insert(file, Seen { bytes: hash, key: signature(key, file, 0, ""), r#gen: kept.r#gen, digest: digest(&text), data: Box::new(data.clone()) });
                self.remember(file, kept.r#gen);
                self.tampered.remove(&file);
                Ok(Some(data))
            }
            Err(_) => {
                self.mark_tampered(file);
                Ok(None)
            }
        }
    }

    fn read_rows<T: DeserializeOwned + Clone + Send + Sync + 'static>(&mut self, file: File, kind: Kind, key: Option<&Key>) -> Result<Option<T>> {
        let kept = match self.rows.read(kind) {
            Ok(Some(kept)) => kept,
            Ok(None) => {
                if self.newest(file).is_some_and(|generation| generation > 0) || self.had_rows(kind)? {
                    self.mark_tampered(file);
                }
                self.seen.remove(&file);
                return Ok(None);
            }
            Err(error) if vault_rows::is_damage(&error) => {
                self.seen.remove(&file);
                self.mark_tampered(file);
                return Ok(None);
            }
            Err(error) => return Err(unread(error)),
        };
        let Some(key) = key else { return Ok(None) };
        let Kept { head, rows } = kept;
        let signed = rows_signature(key, kind, head.number, &head.digest);
        if !bool::from(signed.as_bytes().ct_eq(head.signature.as_bytes())) || head.number < self.newest(file).unwrap_or_default() {
            self.seen.remove(&file);
            self.mark_tampered(file);
            return Ok(None);
        }
        let hash: [u8; 32] = Sha256::digest(&signed).into();
        let data = match self.seen.get(&file).filter(|seen| seen.bytes == hash).and_then(|seen| seen.data.downcast_ref::<T>()) {
            Some(data) => data.clone(),
            None => {
                let text = format!("[{}]", rows.iter().map(|row| row.json.as_str()).collect::<Vec<_>>().join(","));
                let Ok(data) = serde_json::from_str::<T>(&text) else {
                    self.seen.remove(&file);
                    self.mark_tampered(file);
                    return Ok(None);
                };
                self.seen.insert(file, Seen { bytes: hash, key: signature(key, file, 0, ""), r#gen: head.number, digest: head.digest, data: Box::new(data.clone()) });
                data
            }
        };
        self.remember(file, head.number);
        self.tampered.remove(&file);
        Ok(Some(data))
    }

    /// Display can show an empty, tampered roster. A writer must distinguish
    /// missing, invalid and unavailable, and must never use the latter as empty.
    pub(crate) fn read_for_change<T: DeserializeOwned + Clone + Send + Sync + 'static>(&mut self, file: File, key: &Key) -> Result<Option<T>> {
        let result = self.read(file, Some(key))?;
        if self.was_tampered(file) {
            return Err(Error::refused(409, super::TAMPERED));
        }
        Ok(result)
    }

    /// Publish the generation selected by a verified redo record. The caller
    /// holds the writer lock and has validated all of its predecessor records.
    pub(crate) fn publish_generation<T: Serialize + Clone + Send + Sync + 'static>(
        &mut self,
        file: File,
        key: &Key,
        generation: Generation,
        plan: &T,
    ) -> Result<()> {
        let data = serde_json::to_value(plan)
            .map_err(|_| Error::refused(503, "Couldn't encode the vault's metadata."))?;
        let text = stringify(&data);
        let sig = signature(key, file, generation, &text);
        let kept = serde_json::json!({"v": 2, "gen": generation, "data": data, "sig": sig});
        let mut bytes = serde_json::to_vec_pretty(&kept).expect("vault envelopes serialize");
        bytes.push(b'\n');
        drop(kept);
        self.seen.remove(&file);
        files::write_secret(&self.folder.join(file.filename()), &bytes)
            .map_err(|error| Error::disk("Couldn't write the vault's metadata.", error))?;
        self.seen.insert(file, Seen { bytes: Sha256::digest(&bytes).into(), key: signature(key, file, 0, ""), r#gen: generation, digest: digest(&text), data: Box::new(plan.clone()) });
        self.remember(file, generation);
        self.tampered.remove(&file);
        Ok(())
    }

    pub(crate) fn seal(&self, file: File) -> Result<()> {
        files::seal_file(&self.folder.join(file.filename()))
            .map_err(|error| Error::disk("Couldn't seal the vault's metadata.", error))
    }

    fn bytes(&self, file: File) -> Result<Option<Vec<u8>>> {
        files::read(&self.folder.join(file.filename()))
            .map_err(|error| Error::disk("Couldn't read the vault's metadata.", error))
    }
}

fn envelope(file: File, bytes: &[u8]) -> Result<Option<Value>> {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    validate_version(
        value.get("v"),
        2,
        &format!("Vault {} envelope", file.name()),
    )?;
    Ok(Some(value))
}

pub(super) fn validate_version(
    marker: Option<&Value>,
    supported: u64,
    document: &str,
) -> Result<()> {
    let version = marker
        .and_then(Value::as_f64)
        .filter(|version| version.fract() == 0.0 && version.abs() <= 9_007_199_254_740_991.0)
        .map(|version| version as i64);
    if marker.is_none() || version.is_some_and(|version| (0..=supported as i64).contains(&version))
    {
        return Ok(());
    }
    let version = version.map_or_else(|| "invalid".into(), |version| version.to_string());
    Err(Error::refused(
        503,
        format!(
            "{document} format version {version} is unsupported (this build writes {supported})."
        ),
    ))
}

/// The digest of data as `stringify` writes it.
pub(super) fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn signature(key: &Key, file: File, generation: Generation, data: &str) -> String {
    named_signature(key, file.filename(), generation, data)
}

/// Of what `vault.db` has of a kind, by what all its rows come to.
pub(super) fn rows_signature(key: &Key, kind: Kind, number: Generation, digest: &str) -> String {
    let name = match kind {
        Kind::Items => "vault.db items",
        Kind::Grants => "vault.db grants",
    };
    named_signature(key, name, number, digest)
}

/// `vault.db` can't be read now, or not by this version. (What's wrong in it is told by `is_damage`.)
pub(super) fn unread(error: vault_rows::Error) -> Error {
    if vault_rows::is_damage(&error) {
        return Error::refused(409, super::TAMPERED);
    }
    match error {
        vault_rows::Error::Format(error) => Error::refused(503, error.to_string()),
        error => Error::disk("Couldn't read the vault's metadata.", error.into()),
    }
}

fn named_signature(key: &Key, name: &str, generation: Generation, data: &str) -> String {
    URL_SAFE_NO_PAD.encode(*crypto::hmac(
        &**key,
        &[
            name.as_bytes(),
            b"\0",
            generation.to_string().as_bytes(),
            b"\0",
            data.as_bytes(),
        ],
    ))
}

/// JavaScript enumerates array-index keys before other object properties.
/// Keep the insertion order of all remaining keys, as the TS signer does.
pub(super) fn stringify(data: &Value) -> String {
    fn ordered(data: &Value) -> Value {
        match data {
            Value::Object(object) => {
                let mut keys: Vec<_> = object.keys().collect();
                keys.sort_by_key(|key| {
                    key.parse::<u32>()
                        .ok()
                        .filter(|index| *index != u32::MAX && index.to_string() == **key)
                        .unwrap_or(u32::MAX)
                });
                Value::Object(
                    keys.into_iter()
                        .map(|key| (key.clone(), ordered(&object[key])))
                        .collect(),
                )
            }
            Value::Array(values) => Value::Array(values.iter().map(ordered).collect()),
            other => other.clone(),
        }
    }
    struct Js;
    impl serde_json::ser::Formatter for Js {
        fn write_f64<W: io::Write + ?Sized>(
            &mut self,
            writer: &mut W,
            value: f64,
        ) -> io::Result<()> {
            writer.write_all(ryu_js::Buffer::new().format(value).as_bytes())
        }
    }
    let mut bytes = Vec::new();
    ordered(data)
        .serialize(&mut serde_json::Serializer::with_formatter(&mut bytes, Js))
        .expect("vault metadata serializes");
    String::from_utf8(bytes).expect("JSON is UTF-8")
}

/// One writer of the vault's files at a time.
pub(crate) struct Writer {
    _lock: FileLock,
}

impl Writer {
    pub(crate) fn acquire(home: &Path) -> Result<Self> {
        Self::within(home, std::time::Duration::from_secs(3))?
            .ok_or_else(|| Error::refused(503, "Couldn't lock the vault for writing."))
    }

    /// The lock where nothing has it now.
    pub(crate) fn now(home: &Path) -> Result<Option<Self>> {
        Self::within(home, std::time::Duration::ZERO)
    }

    fn within(home: &Path, wait: std::time::Duration) -> Result<Option<Self>> {
        let run = home.join("run");
        kuvo_store::files::create_private_dirs(&run).map_err(|error| Error::disk("Couldn't lock the vault for writing.", error))?;
        match file_lock_within(&run.join(".vault-edit.lock"), wait) {
            Err(error) if error.kind() != io::ErrorKind::WouldBlock => {
                Err(Error::disk("Couldn't lock the vault for writing.", error))
            }
            lock => Ok(lock.ok().map(|lock| Self { _lock: lock })),
        }
    }
}
