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
}

pub type Generation = u64;

pub struct Signed {
    folder: PathBuf,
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
            folder: home.join("box/vault"),
            newest: BTreeMap::new(),
            tampered: BTreeSet::new(),
            seen: BTreeMap::new(),
        }
    }

    pub fn exists(&self, file: File) -> bool {
        self.folder.join(file.filename()).exists()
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
        File::ALL
            .into_iter()
            .map(|file| {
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
    URL_SAFE_NO_PAD.encode(*crypto::hmac(
        &**key,
        &[
            file.filename().as_bytes(),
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
