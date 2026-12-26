use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::{
    Error, LOCKED, Result, Secret, Values, check_id,
    crypto::{self, Key},
};

const WRAP_AAD: &str = "kuvo-vault-key";
const STALE_FILE: &str = "This computer's vault key file doesn't open its vault. Its older key is needed once. The saved items haven't been removed.";

/// The box's log gets why the vault's key couldn't be kept or read (never a key).
fn note(error: &Error) {
    match std::error::Error::source(error) {
        Some(source) => eprintln!("Vault: {error} ({source})"),
        None => eprintln!("Vault: {error}"),
    }
}
const CHECK: &[u8] = b"kuvo-vault-check";

pub struct Encrypted {
    folder: PathBuf,
    keys: Option<Keys>,
    system: super::system_key::Store,
    /// Why the last try to open it failed, when it's locked.
    problem: Option<String>,
}

struct Keys {
    store: Key,
    unlock: Key,
}

#[derive(Serialize, Deserialize)]
struct Wrapped {
    #[serde(default)]
    v: u8,
    wrapped: String,
    check: String,
}

impl Encrypted {
    pub fn new(home: &Path) -> Self {
        let folder = home.join("box/vault");
        let system = super::system_key::Store::new(&folder);
        Self::with_store(folder, system)
    }

    pub(super) fn fixture(home: &Path) -> Self {
        let folder = home.join("box/vault");
        let system = super::system_key::Store::fixture(&folder);
        Self::with_store(folder, system)
    }

    pub(super) fn with_store(folder: PathBuf, system: super::system_key::Store) -> Self {
        Self {
            folder,
            keys: None,
            system,
            problem: None,
        }
    }

    pub(super) fn kept(&self) -> super::system_key::Kept {
        self.system.kept()
    }

    /// The plain reason it's locked, when that's more than an older key.
    pub(super) fn locked_why(&self) -> Option<&str> {
        self.problem.as_deref().filter(|_| self.locked())
    }

    /// The refusal for a locked vault, with its reason when known.
    pub(super) fn locked_error(&self) -> Error {
        Error::refused(423, self.problem.clone().unwrap_or_else(|| LOCKED.into()))
    }

    /// COMPAT(2027-03-11): A missing saved key is the one-time legacy migration case. A safe store
    /// error leaves the vault locked and may be retried without altering anything.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    pub fn prime(&mut self) {
        if self.keys.is_none() && self.made() {
            let problem = match self.open_kept() {
                Ok(Some(keys)) => {
                    self.keys = Some(keys);
                    None
                }
                Ok(None) if self.system.has_file() => Some(Cow::Borrowed(STALE_FILE)),
                Ok(None) => None,
                Err(error) => {
                    let reason = error.message.clone();
                    if self.problem.as_deref() != Some(&*reason) {
                        // Once per change: a locked vault is asked again on every use.
                        note(&error);
                    }
                    Some(reason)
                }
            };
            self.problem = problem.map(Cow::into_owned);
        }
    }

    /// The kept key that opens `key.json`; behind a key file that doesn't, the
    /// safe store's.
    fn open_kept(&self) -> Result<Option<Keys>> {
        if let Some(keys) = self.system.read()?.and_then(|unlock| self.unwrap(unlock)) {
            return Ok(Some(keys));
        }
        // The file's own failure is the one to report.
        Ok(self.system.behind_file().ok().flatten().and_then(|unlock| self.unwrap(unlock)))
    }

    pub fn made(&self) -> bool {
        self.folder.join("key.json").exists()
    }

    pub fn locked(&self) -> bool {
        self.made() && self.keys.is_none()
    }

    /// The resident makes a vault under its writer lock.
    pub fn make(&mut self) -> Result<Secret> {
        if self.made() {
            return Err(Error::refused(409, "This computer has a vault already."));
        }
        let store = crypto::random()?;
        // Never overwrite a surviving vault if its wrapped key file is missing.
        for entry in [
            "items.json",
            "grants.json",
            "paused.json",
            "values",
            "transaction-v1",
            "vault.db",
        ] {
            if self.folder.join(entry).exists() {
                return Err(Error::refused(409, super::TAMPERED));
            }
        }
        let unlock = self.system.for_new_vault().inspect_err(note)?;
        self.system.save(&unlock).inspect_err(note)?;
        super::cut("key kept")?;
        let wrapped = Wrapped {
            v: 1,
            wrapped: crypto::seal(&unlock, Zeroizing::new(store.to_vec()), WRAP_AAD)?,
            check: STANDARD.encode(*crypto::hmac(&*unlock, &[CHECK])),
        };
        let mut text = serde_json::to_vec(&wrapped).expect("wrapped keys serialize");
        text.push(b'\n');
        files::write_secret(&self.folder.join("key.json"), &text)
            .map_err(|error| Error::disk("Couldn't write the vault's wrapped key.", error))?;
        super::cut("key wrapped")?;
        let result = Secret::new(URL_SAFE_NO_PAD.encode(*unlock));
        self.keys = Some(Keys { store, unlock });
        Ok(result)
    }

    pub fn unlock(&mut self, supplied: &str) -> bool {
        self.unlock_legacy(supplied).unwrap_or(false)
    }

    pub fn unlock_legacy(&mut self, supplied: &str) -> Result<bool> {
        let supplied = Zeroizing::new(crypto::decode_base64(supplied));
        if supplied.len() != 32 {
            return Ok(false);
        }
        let mut unlock = Zeroizing::new([0; 32]);
        unlock.copy_from_slice(&supplied);
        if let Some(keys) = &self.keys {
            return Ok(bool::from(keys.unlock.ct_eq(&*unlock)));
        }
        let Some(keys) = self.unwrap(unlock) else {
            return Ok(false);
        };
        self.system
            .replace_stale_file(&keys.unlock, |held| self.unwrap(held).is_none())
            .inspect_err(note)?;
        self.system.save(&keys.unlock).inspect_err(note)?;
        self.keys = Some(keys);
        self.problem = None;
        Ok(true)
    }

    fn unwrap(&self, unlock: Key) -> Option<Keys> {
        let bytes = fs::read(self.folder.join("key.json")).ok()?;
        let wrapped = serde_json::from_slice::<Wrapped>(&bytes).ok()?;
        if !bool::from(
            STANDARD
                .encode(*crypto::hmac(&*unlock, &[CHECK]))
                .as_bytes()
                .ct_eq(wrapped.check.as_bytes()),
        ) {
            return None;
        }
        let plain = crypto::open(&unlock, &wrapped.wrapped, WRAP_AAD)?;
        if plain.len() != 32 {
            return None;
        }
        let mut store = Zeroizing::new([0; 32]);
        store.copy_from_slice(&plain);
        Some(Keys { store, unlock })
    }

    pub fn unlock_key(&self) -> Option<Secret> {
        self.keys
            .as_ref()
            .map(|keys| Secret::new(URL_SAFE_NO_PAD.encode(*keys.unlock)))
    }

    pub(crate) fn unlock_proof(&self, tag: &str, nonce: &str) -> Option<String> {
        let keys = self.keys.as_ref()?;
        Some(URL_SAFE_NO_PAD.encode(*crypto::hmac(
            &*keys.unlock,
            &[b"kuvo-vault-", tag.as_bytes(), b"\0", nonce.as_bytes()],
        )))
    }

    pub(crate) fn proves_unlock(&self, tag: &str, nonce: &str, proof: &str) -> bool {
        self.unlock_proof(tag, nonce)
            .is_some_and(|expected| bool::from(expected.as_bytes().ct_eq(proof.as_bytes())))
    }

    pub(crate) fn file_key(&self) -> Option<Key> {
        let keys = self.keys.as_ref()?;
        Some(crypto::hmac(&*keys.store, &[b"kuvo-vault-files"]))
    }

    pub fn values(&self, id: &str) -> Result<Values> {
        check_id(id)?;
        let key = &self.require_keys()?.store;
        let path = self.folder.join("values").join(id);
        let text = match fs::read_to_string(path) {
            Ok(text) if text.is_empty() => return Ok(Values::new()),
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Values::new()),
            Err(error) => {
                return Err(Error::disk(
                    "Couldn't read the vault's encrypted values.",
                    error,
                ));
            }
        };
        let parsed = crypto::open(key, &text, id)
            .and_then(|plaintext| serde_json::from_slice::<Values>(&plaintext).ok());
        parsed.ok_or_else(|| {
            Error::refused(
                409,
                "This item's values can't be read: they were changed outside Kuvo.",
            )
        })
    }

    pub(crate) fn put_values(&self, id: &str, values: &Values) -> Result<()> {
        let encoded = self.sealed(id, values)?;
        files::write_secret(&self.folder.join("values").join(id), encoded.as_bytes())
            .map_err(|error| Error::disk("Couldn't write the vault's encrypted values.", error))
    }

    /// Many at once, flushed together: each by itself waits for the disk twice.
    pub(crate) fn put_many<'a>(&self, all: impl Iterator<Item = (&'a str, &'a Values)>) -> Result<()> {
        let folder = self.folder.join("values");
        let writes = all.map(|(id, values)| Ok((folder.join(id), self.sealed(id, values)?.into_bytes()))).collect::<Result<Vec<_>>>()?;
        files::private_folder(&folder)
            .and_then(|()| files::write_atomic_batch(&folder, &writes, &[], |_| {}))
            .map_err(|error| Error::disk("Couldn't write the vault's encrypted values.", error))
    }

    fn sealed(&self, id: &str, values: &Values) -> Result<String> {
        check_id(id)?;
        let key = &self.require_keys()?.store;
        let exposed: BTreeMap<_, _> = values
            .iter()
            .map(|(field, value)| (field, value.expose()))
            .collect();
        let mut plain = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *plain, &exposed).expect("string fields serialize");
        crypto::seal(key, plain, id)
    }

    pub(crate) fn delete_values(&self, id: &str) -> Result<()> {
        check_id(id)?;
        files::remove_file_synced(&self.folder.join("values").join(id))
            .map_err(|error| Error::disk("Couldn't remove the vault's encrypted values.", error))
    }

    fn require_keys(&self) -> Result<&Keys> {
        self.keys
            .as_ref()
            .ok_or_else(|| self.locked_error())
    }
}
