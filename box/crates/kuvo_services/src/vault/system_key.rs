//! Where the vault's unlock key is kept on this computer. The key unwraps
//! `key.json`; it never leaves the computer.
//!
//! - Windows: the account's DPAPI, which any process of the account can use.
//! - Linux, and a Mac without Kuvo Helper: a new vault's key goes in `unlock.key`,
//!   a file only this account can read (0600 in the 0700 vault folder). A box
//!   started at boot has no session keyring, and `kuvo-box` changes with each
//!   update, so a Keychain item it made would ask the user again after one.
//!   The file is refused if its owner or permissions change, or it has a second
//!   name (a hard link).
//! - A vault whose key an earlier version put in the Keychain or the Secret
//!   Service keeps opening from there; nothing is moved.
//!
//! A Mac with Kuvo Helper doesn't use this: its vault is the Helper's Keychain.
use super::{Error, Result, crypto::Key};
#[cfg(target_os = "linux")]
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

/// The vault's key file, beside `key.json`.
pub(super) const KEY_FILE: &str = "unlock.key";

const KEEP_FAILED: &str =
    "The vault's key couldn't be kept on this computer. Your vault hasn't been changed.";

pub(super) const NOT_PRIVATE: &str = "The vault's key file on this computer can be read by another account, or belongs to one, so Kuvo won't use it. Your vault hasn't been changed.";

/// A key file with a second name (a hard link) could be read through that name wherever it is,
/// so it isn't used. Kuvo never makes one (`write_new_alone`; a draft of its own is cleared).
pub(super) const LINKED: &str = "The vault's key file on this computer has another name somewhere (a hard link), so Kuvo won't use it. Your vault hasn't been changed. Delete that other link, and the vault opens again.";

type Bytes = Zeroizing<Vec<u8>>;

/// The computer's own safe store: the Keychain, the Secret Service or DPAPI.
/// Tests put a stand-in here.
pub(super) trait SafeStore: Send + Sync {
    fn read(&self, folder: &Path, name: &str) -> io::Result<Option<Bytes>>;
    fn save(&self, folder: &Path, name: &str, key: &Key) -> io::Result<()>;
}

struct Os;

impl SafeStore for Os {
    fn read(&self, folder: &Path, name: &str) -> io::Result<Option<Bytes>> {
        platform::read(folder, name)
    }
    fn save(&self, folder: &Path, name: &str, key: &Key) -> io::Result<()> {
        platform::save(folder, name, key)
    }
}

/// A safe store a background box can't reach, for tests.
pub(super) struct Missing;

impl SafeStore for Missing {
    fn read(&self, _: &Path, _: &str) -> io::Result<Option<Bytes>> {
        Err(io::Error::other("Secret Service lookup failed (exit status: 127)"))
    }
    fn save(&self, _: &Path, _: &str, _: &Key) -> io::Result<()> {
        Err(io::Error::other("Secret Service save failed (exit status: 127)"))
    }
}

/// Where this computer's vault key is, for its settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    /// In the computer's safe store (DPAPI, or an older vault's Keychain or keyring).
    SafeStore,
    /// In a file only this account can read.
    File,
}

impl Kept {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SafeStore => "safe-store",
            Self::File => "file",
        }
    }
}

pub(super) struct Store {
    folder: PathBuf,
    kind: Kind,
}

enum Kind {
    /// Every key in the safe store (Windows).
    System(Box<dyn SafeStore>),
    /// A new key in the file; an older vault's key still read from the safe store.
    File(Box<dyn SafeStore>),
    Fixture,
    Refused,
}

impl Store {
    pub fn new(folder: &Path) -> Self {
        let kind = if cfg!(test) {
            Kind::Fixture
        } else if let Some(fixture) = std::env::var_os("KUVO_TEST_VAULT_STORE") {
            // A malformed fixture never falls back to a real system store.
            match fixture.to_str() {
                Some("1") if isolated(folder) => Kind::Fixture,
                // A box that can't reach a safe store, as at boot on Linux.
                Some("missing") if isolated(folder) && cfg!(windows) => Kind::System(Box::new(Missing)),
                Some("missing") if isolated(folder) => Kind::File(Box::new(Missing)),
                _ => Kind::Refused,
            }
        } else if cfg!(windows) {
            Kind::System(Box::new(Os))
        } else {
            Kind::File(Box::new(Os))
        };
        Self {
            folder: folder.into(),
            kind,
        }
    }

    pub fn fixture(folder: &Path) -> Self {
        Self {
            folder: folder.into(),
            kind: Kind::Fixture,
        }
    }

    /// Linux's and a helper-less Mac's way, with a stand-in safe store.
    #[cfg(test)]
    pub fn with_file(folder: &Path, store: impl SafeStore + 'static) -> Self {
        Self {
            folder: folder.into(),
            kind: Kind::File(Box::new(store)),
        }
    }

    /// Windows' way, with a stand-in safe store.
    #[cfg(test)]
    pub fn with_system(folder: &Path, store: impl SafeStore + 'static) -> Self {
        Self {
            folder: folder.into(),
            kind: Kind::System(Box::new(store)),
        }
    }

    fn name(&self) -> String {
        let path = self
            .folder
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.canonicalize().ok())
            .map(|p| p.join("box/vault"))
            .unwrap_or_else(|| self.folder.clone());
        format!(
            "kuvo-vault-{}",
            hex::encode(Sha256::digest(path.to_string_lossy().as_bytes()))
        )
    }

    /// Where the key is, or where a new vault's would go.
    pub fn kept(&self) -> Kept {
        match self.kind {
            Kind::File(_)
                if self.folder.join(KEY_FILE).symlink_metadata().is_ok()
                    || !self.folder.join("key.json").exists() =>
            {
                Kept::File
            }
            _ => Kept::SafeStore,
        }
    }

    /// The key of a vault that's made: an error leaves it locked, unchanged.
    pub fn read(&self) -> Result<Option<Key>> {
        let bytes = match &self.kind {
            Kind::Fixture => kuvo_store::files::read(&self.folder.join("test-system-key"))
                .map_err(unavailable)?
                .map(Zeroizing::new),
            Kind::System(store) => store.read(&self.folder, &self.name()).map_err(unavailable)?,
            Kind::File(store) => match self.read_file()? {
                Some(bytes) => Some(bytes),
                None => store.read(&self.folder, &self.name()).map_err(unavailable)?,
            },
            Kind::Refused => return Err(refused_fixture()),
        };
        bytes.map(to_key).transpose()
    }

    /// For a vault whose key file doesn't open `key.json` (left by a make cut
    /// short, then made again by an earlier version): the safe store's key.
    pub fn behind_file(&self) -> Result<Option<Key>> {
        match &self.kind {
            Kind::File(store) if self.has_file() => store
                .read(&self.folder, &self.name())
                .map_err(unavailable)?
                .map(to_key)
                .transpose(),
            _ => Ok(None),
        }
    }

    pub fn has_file(&self) -> bool {
        matches!(self.kind, Kind::File(_)) && self.folder.join(KEY_FILE).symlink_metadata().is_ok()
    }

    /// Put a key that's just opened `key.json` in place of a key file that
    /// doesn't: that file holds no key of this vault's, so nothing is lost.
    pub fn replace_stale_file(&self, key: &Key, stale: impl FnOnce(Key) -> bool) -> Result<()> {
        if !matches!(self.kind, Kind::File(_)) {
            return Ok(());
        }
        let Some(held) = self.read_file()?.map(to_key).transpose()? else {
            return Ok(());
        };
        if !stale(held) {
            return Ok(());
        }
        kuvo_store::files::write_secret(&self.folder.join(KEY_FILE), key.as_ref())
            .map_err(|error| Error::disk(KEEP_FAILED, error))?;
        self.read_file().map(drop)
    }

    /// What `save` compares a key with. The file way never asks the safe
    /// store, so a background box never waits on it for a new vault.
    fn held(&self) -> Result<Option<Key>> {
        match &self.kind {
            Kind::File(_) => self.read_file()?.map(to_key).transpose(),
            _ => self.read(),
        }
    }

    /// The key to make a new vault with: one kept already (a make cut short
    /// before `key.json` was written), else a new one.
    pub fn for_new_vault(&self) -> Result<Key> {
        match self.held()? {
            Some(key) => Ok(key),
            None => super::crypto::random(),
        }
    }

    pub fn save(&self, key: &Key) -> Result<()> {
        if let Some(prior) = self.held()? {
            use subtle::ConstantTimeEq;
            return if bool::from(prior.ct_eq(key.as_ref())) {
                Ok(())
            } else {
                Err(Error::refused(
                    409,
                    "The computer's safe store holds a different vault key.",
                ))
            };
        }
        match &self.kind {
            Kind::Fixture => {
                kuvo_store::files::write_secret(&self.folder.join("test-system-key"), key.as_ref())
                    .map_err(unavailable)
            }
            Kind::System(store) => store
                .save(&self.folder, &self.name(), key)
                .map_err(unavailable),
            Kind::File(_) => {
                kuvo_store::files::private_folder(&self.folder)
                    .and_then(|()| {
                        kuvo_store::files::write_new_alone(&self.folder.join(KEY_FILE), key.as_ref())
                    })
                    .map_err(|error| Error::disk(KEEP_FAILED, error))?;
                // Only a key this account alone can read is used.
                self.read_file().map(drop)
            }
            Kind::Refused => Err(refused_fixture()),
        }
    }

    /// The key file, only while it's private to this account.
    fn read_file(&self) -> Result<Option<Bytes>> {
        let path = self.folder.join(KEY_FILE);
        let file = match path.symlink_metadata() {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(unreadable_file(error)),
        };
        let folder = self.folder.symlink_metadata().map_err(unreadable_file)?;
        if !private(&file, false) || !private(&folder, true) {
            return Err(Error::refused(503, NOT_PRIVATE));
        }
        let file = if links(&file) > 1 { self.drop_own_drafts(&file)? } else { file };
        // What's opened must be the entry just checked, not a link put there since.
        let mut opened = std::fs::File::open(&path).map_err(unreadable_file)?;
        let open = opened.metadata().map_err(unreadable_file)?;
        if !private(&open, false) || !same_entry(&file, &open) {
            return Err(Error::refused(503, NOT_PRIVATE));
        }
        if links(&open) > 1 {
            return Err(Error::refused(503, LINKED));
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(32));
        io::Read::read_to_end(&mut opened, &mut bytes).map_err(unreadable_file)?;
        Ok(Some(bytes))
    }

    /// An earlier version published the key by linking its write's draft to `unlock.key`, then
    /// removing the draft: a box stopped in between left the draft as a second name in the vault's
    /// own folder. That one is Kuvo's, so it goes; any other link stays, and the file is refused.
    fn drop_own_drafts(&self, file: &std::fs::Metadata) -> Result<std::fs::Metadata> {
        for entry in std::fs::read_dir(&self.folder).map_err(unreadable_file)?.flatten() {
            if kuvo_store::files::is_write_draft(&entry.file_name())
                && entry.path().symlink_metadata().is_ok_and(|draft| draft.file_type().is_file() && same_entry(&draft, file))
            {
                std::fs::remove_file(entry.path()).map_err(unreadable_file)?;
            }
        }
        self.folder.join(KEY_FILE).symlink_metadata().map_err(unreadable_file)
    }
}

/// How many names the file has.
#[cfg(unix)]
fn links(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::nlink(meta)
}

#[cfg(not(unix))]
fn links(_: &std::fs::Metadata) -> u64 {
    1
}

/// Owned by this account and closed to everyone else; never a link.
#[cfg(unix)]
fn private(meta: &std::fs::Metadata, folder: bool) -> bool {
    use std::os::unix::fs::MetadataExt;
    let kind = if folder {
        meta.file_type().is_dir()
    } else {
        meta.file_type().is_file()
    };
    kind && Some(meta.uid()) == kuvo_os::platform::effective_user_id() && meta.mode() & 0o077 == 0
}

#[cfg(unix)]
fn same_entry(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_entry(_: &std::fs::Metadata, _: &std::fs::Metadata) -> bool {
    true
}

#[cfg(not(unix))]
fn private(meta: &std::fs::Metadata, folder: bool) -> bool {
    if folder {
        meta.file_type().is_dir()
    } else {
        meta.file_type().is_file()
    }
}

fn to_key(bytes: Bytes) -> Result<Key> {
    let mut key = Zeroizing::new([0; 32]);
    if bytes.len() != key.len() {
        return Err(Error::refused(
            503,
            "The computer's vault key can't be read.",
        ));
    }
    key.copy_from_slice(&bytes);
    Ok(key)
}

fn refused_fixture() -> Error {
    Error::refused(503, "The vault test store requires an isolated home.")
}

pub(crate) fn isolated(folder: &Path) -> bool {
    let Some(actual) = kuvo_os::platform::Account::current()
        .ok()
        .and_then(|os| os.home.canonicalize().ok())
    else {
        return false;
    };
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let Some(home) = std::env::var_os(key).and_then(|p| PathBuf::from(p).canonicalize().ok())
    else {
        return false;
    };
    let Some(root) = folder
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.canonicalize().ok())
    else {
        return false;
    };
    let Some(tmp) = std::env::temp_dir().canonicalize().ok() else {
        return false;
    };
    // On Windows the system temporary folder is beneath the actual profile.
    // Require the fixture's isolated account, temp dir and box to share a
    // disposable parent, and never permit the account's actual Kuvo folders.
    home != actual
        && root != actual
        && !actual.starts_with(&root)
        && !root.starts_with(actual.join(".kuvo-code"))
        && !root.starts_with(actual.join("Library/Application Support"))
        && home.parent().is_some_and(|parent| {
            parent != actual && root.starts_with(parent) && tmp.starts_with(parent)
        })
}

// The vault logs these once, as they change (`Encrypted`): a locked vault is
// asked again on every use.
fn unavailable(error: io::Error) -> Error {
    Error::disk(
        "The computer's safe store isn't available. Your vault hasn't been changed.",
        error,
    )
}

fn unreadable_file(error: io::Error) -> Error {
    Error::disk(
        "The vault's key file on this computer can't be read. Your vault hasn't been changed.",
        error,
    )
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::{ffi::c_void, ptr};

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainFindGenericPassword(
            keychain_or_array: *const c_void,
            service_len: u32,
            service: *const u8,
            account_len: u32,
            account: *const u8,
            password_len: *mut u32,
            password_data: *mut *mut c_void,
            item: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainAddGenericPassword(
            keychain: *const c_void,
            service_len: u32,
            service: *const u8,
            account_len: u32,
            account: *const u8,
            password_len: u32,
            password_data: *const c_void,
            item: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainItemFreeContent(attributes: *mut c_void, data: *mut c_void) -> i32;
    }

    const ACCOUNT: &[u8] = b"key";
    const NOT_FOUND: i32 = -25300;

    pub fn read(_: &Path, name: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let mut len = 0;
        let mut data = ptr::null_mut();
        // SAFETY: all input slices and output pointers live through the call.
        let result = unsafe {
            SecKeychainFindGenericPassword(
                ptr::null(),
                name.len() as u32,
                name.as_ptr(),
                ACCOUNT.len() as u32,
                ACCOUNT.as_ptr(),
                &mut len,
                &mut data,
                ptr::null_mut(),
            )
        };
        if result == NOT_FOUND {
            return Ok(None);
        }
        if result != 0 || data.is_null() {
            return Err(io::Error::other(format!("Keychain lookup failed ({result})")));
        }
        // SAFETY: successful lookup returns len initialized bytes; free them with Security.
        let bytes = unsafe {
            let bytes = Zeroizing::new(
                std::slice::from_raw_parts(data.cast::<u8>(), len as usize).to_vec(),
            );
            SecKeychainItemFreeContent(ptr::null_mut(), data);
            bytes
        };
        Ok(Some(bytes))
    }

    pub fn save(_: &Path, name: &str, key: &Key) -> io::Result<()> {
        // SAFETY: all pointers reference valid, fixed-length input slices.
        let result = unsafe {
            SecKeychainAddGenericPassword(
                ptr::null(),
                name.len() as u32,
                name.as_ptr(),
                ACCOUNT.len() as u32,
                ACCOUNT.as_ptr(),
                key.len() as u32,
                key.as_ptr().cast(),
                ptr::null_mut(),
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::other(format!("Keychain save failed ({result})")))
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    fn tool() -> Command {
        let mut tool = Command::new("/usr/bin/timeout");
        tool.args(["--kill-after=1s", "10s", "/usr/bin/secret-tool"]);
        tool
    }

    pub fn read(_: &Path, name: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let output = tool()
            .args(["lookup", "service", "kuvo-vault", "vault", name])
            .stdin(Stdio::null())
            .output()?;
        let output_bytes = Zeroizing::new(output.stdout);
        if !output.status.success() {
            if output.status.code() == Some(1)
                && output_bytes.is_empty()
                && output.stderr.is_empty()
            {
                return Ok(None);
            }
            return Err(io::Error::other(format!(
                "Secret Service lookup failed ({})",
                output.status
            )));
        }
        if output_bytes.is_empty() {
            return Ok(None);
        }
        let text = std::str::from_utf8(&output_bytes).map_err(io::Error::other)?;
        Ok(Some(Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(text.trim())
                .map_err(io::Error::other)?,
        )))
    }

    pub fn save(_: &Path, name: &str, key: &Key) -> io::Result<()> {
        let text = Zeroizing::new(URL_SAFE_NO_PAD.encode(**key));
        let mut child = tool()
            .args([
                "store",
                "--label=Kuvo vault key",
                "service",
                "kuvo-vault",
                "vault",
                name,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let written = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("No Secret Service input"))?
            .write_all(text.as_bytes());
        let status = child.wait()?;
        written?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("Secret Service save failed ({status})")))
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{ffi::c_void, ptr};

    #[repr(C)]
    struct Blob {
        len: u32,
        data: *mut u8,
    }
    #[link(name = "Crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }
    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    fn transform(bytes: &mut [u8], protect: bool) -> io::Result<Zeroizing<Vec<u8>>> {
        let in_ = Blob {
            len: bytes.len().try_into().map_err(io::Error::other)?,
            data: bytes.as_mut_ptr(),
        };
        let mut out = Blob {
            len: 0,
            data: ptr::null_mut(),
        };
        // SAFETY: initialized input/output blobs. DPAPI allocates the output with LocalAlloc.
        let result = unsafe {
            if protect {
                CryptProtectData(
                    &in_,
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    1,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &in_,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    1,
                    &mut out,
                )
            }
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful DPAPI result owns its allocation, and LocalFree releases it.
        let bytes = unsafe {
            let data = std::slice::from_raw_parts_mut(out.data, out.len as usize);
            let bytes = Zeroizing::new(data.to_vec());
            use zeroize::Zeroize;
            data.zeroize();
            LocalFree(out.data.cast());
            bytes
        };
        Ok(bytes)
    }

    pub fn read(folder: &Path, _: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        kuvo_store::files::read(&folder.join("system-key.dpapi"))?
            .map(|mut sealed| transform(&mut sealed, false))
            .transpose()
    }
    pub fn save(folder: &Path, name: &str, key: &Key) -> io::Result<()> {
        if let Some(prior) = read(folder, name)? {
            return if prior.as_slice() == key.as_ref() {
                Ok(())
            } else {
                Err(io::Error::other("DPAPI key differs"))
            };
        }
        let mut plain = Zeroizing::new(**key);
        let sealed = transform(plain.as_mut(), true)?;
        kuvo_store::files::write_secret(&folder.join("system-key.dpapi"), &sealed)
    }
}

#[cfg(test)]
mod tests {
    //! Each way a computer keeps its vault key, through a real vault in a
    //! temporary home, with a stand-in for the computer's safe store.
    use super::*;
    use crate::vault::Vault;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Available,
        /// No Secret Service, no session bus, or the wrong Keychain domain.
        Unavailable,
        /// Holds the key, but won't hand it over without the user.
        Locked,
    }

    #[derive(Default)]
    struct Held {
        key: Option<Vec<u8>>,
        saves: usize,
        reads: usize,
    }

    #[derive(Clone)]
    struct Fake {
        mode: Arc<Mutex<Mode>>,
        held: Arc<Mutex<Held>>,
    }

    impl Fake {
        fn new(mode: Mode) -> Self {
            Self {
                mode: Arc::new(Mutex::new(mode)),
                held: Arc::default(),
            }
        }
        fn set(&self, mode: Mode) {
            *self.mode.lock().unwrap() = mode;
        }
        fn saves(&self) -> usize {
            self.held.lock().unwrap().saves
        }
        fn reads(&self) -> usize {
            self.held.lock().unwrap().reads
        }
        fn holds(&self) -> bool {
            self.held.lock().unwrap().key.is_some()
        }
        fn refused(&self) -> Option<io::Error> {
            match *self.mode.lock().unwrap() {
                Mode::Available => None,
                Mode::Unavailable => Some(io::Error::other("Secret Service lookup failed (exit status: 127)")),
                Mode::Locked => Some(io::Error::other("Keychain lookup failed (-25308)")),
            }
        }
    }

    impl SafeStore for Fake {
        fn read(&self, _: &Path, _: &str) -> io::Result<Option<Bytes>> {
            self.held.lock().unwrap().reads += 1;
            if let Some(error) = self.refused() {
                return Err(error);
            }
            Ok(self.held.lock().unwrap().key.clone().map(Zeroizing::new))
        }
        fn save(&self, _: &Path, _: &str, key: &Key) -> io::Result<()> {
            if let Some(error) = self.refused() {
                return Err(error);
            }
            let mut held = self.held.lock().unwrap();
            held.saves += 1;
            held.key = Some(key.to_vec());
            Ok(())
        }
    }

    fn file_way(fake: &Fake) -> impl FnOnce(&Path) -> Store {
        let fake = fake.clone();
        move |folder| Store::with_file(folder, fake)
    }

    fn system_way(fake: &Fake) -> impl FnOnce(&Path) -> Store {
        let fake = fake.clone();
        move |folder| Store::with_system(folder, fake)
    }

    /// Makes a vault holding one sign-in; its id.
    fn make_with_item(vault: &mut Vault) -> String {
        vault.make().unwrap();
        let given = json!({"kind":"login","name":"Example","sites":["example.test"],"values":{"password":"fixture-value"}});
        vault.add(given.as_object().unwrap().clone(), 1).unwrap().id
    }

    fn reopened(home: &Path, key: impl FnOnce(&Path) -> Store) -> Vault {
        let mut vault = Vault::open_with_key(home, key);
        vault.prime().unwrap();
        vault
    }

    fn value(vault: &mut Vault, id: &str) -> String {
        vault.values(id).unwrap()["password"].expose().to_owned()
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn without_a_safe_store_a_new_vault_keeps_its_key_in_a_private_file_and_reopens() {
        // lokum and hetzner (no Secret Service, no session bus, root or not)
        // and a Mac without Kuvo Helper (the System keychain refused).
        for missing in [Mode::Unavailable, Mode::Locked] {
            let home = tempfile::tempdir().unwrap();
            let fake = Fake::new(missing);
            let mut vault = Vault::open_with_key(home.path(), file_way(&fake));
            assert_eq!(vault.key_kept().0, "file");
            let id = make_with_item(&mut vault);
            let folder = home.path().join("box/vault");
            assert_eq!(std::fs::read(folder.join(KEY_FILE)).unwrap().len(), 32);
            #[cfg(unix)]
            {
                assert_eq!(mode(&folder.join(KEY_FILE)), 0o600);
                assert_eq!(mode(&folder), 0o700);
            }
            assert!(!fake.holds());
            drop(vault);

            let mut again = reopened(home.path(), file_way(&fake));
            assert!(!again.locked());
            assert_eq!(value(&mut again, &id), "fixture-value");
            let (kept, account) = again.key_kept();
            assert_eq!(kept, "file");
            assert!(account.is_some_and(|name| !name.is_empty()));
            assert_eq!(fake.saves(), 0);
        }
    }

    #[test]
    fn with_a_working_safe_store_a_new_vault_still_uses_the_file_and_never_asks_the_store() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Available);
        let mut vault = Vault::open_with_key(home.path(), file_way(&fake));
        let id = make_with_item(&mut vault);
        assert_eq!((fake.reads(), fake.saves()), (0, 0));
        assert!(home.path().join("box/vault").join(KEY_FILE).exists());
        drop(vault);
        // A later reboot without the keyring changes nothing.
        fake.set(Mode::Unavailable);
        assert_eq!(value(&mut reopened(home.path(), file_way(&fake)), &id), "fixture-value");
    }

    #[test]
    fn an_existing_vault_in_the_safe_store_keeps_opening_from_there_and_is_never_moved() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Available);
        // An earlier version made it with the Keychain or the Secret Service.
        let mut vault = Vault::open_with_key(home.path(), system_way(&fake));
        let id = make_with_item(&mut vault);
        let wrapped = std::fs::read(home.path().join("box/vault/key.json")).unwrap();
        drop(vault);

        let mut again = reopened(home.path(), file_way(&fake));
        assert!(!again.locked());
        assert_eq!(value(&mut again, &id), "fixture-value");
        assert_eq!(again.key_kept().0, "safe-store");
        let folder = home.path().join("box/vault");
        assert!(!folder.join(KEY_FILE).exists(), "the key is never copied out of the safe store");
        assert_eq!(std::fs::read(folder.join("key.json")).unwrap(), wrapped, "never re-keyed");
        assert_eq!(fake.saves(), 1);
    }

    #[test]
    fn an_existing_vault_whose_safe_store_is_locked_stays_locked_and_unchanged_until_it_opens() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Available);
        let mut vault = Vault::open_with_key(home.path(), system_way(&fake));
        let id = make_with_item(&mut vault);
        drop(vault);
        let folder = home.path().join("box/vault");
        let before: Vec<_> = ["key.json", "items.json", "vault.db"].iter().map(|f| std::fs::read(folder.join(f)).unwrap()).collect();

        for missing in [Mode::Locked, Mode::Unavailable] {
            fake.set(missing);
            let mut locked = reopened(home.path(), file_way(&fake));
            assert!(locked.locked());
            assert_eq!(
                locked.locked_why(),
                Some("The computer's safe store isn't available. Your vault hasn't been changed.")
            );
            assert_eq!(locked.state(false).unwrap().locked_why.as_deref(), locked.locked_why());
            assert_eq!(locked.locked_error().message, locked.locked_why().unwrap());
            assert_eq!(locked.make().err().unwrap().status, 409, "a made vault is never made again");
            assert!(!folder.join(KEY_FILE).exists(), "no new key while the old one can't be read");
        }
        let after: Vec<_> = ["key.json", "items.json", "vault.db"].iter().map(|f| std::fs::read(folder.join(f)).unwrap()).collect();
        assert_eq!(before, after);

        fake.set(Mode::Available);
        let mut open = reopened(home.path(), file_way(&fake));
        assert!(open.locked_why().is_none());
        assert_eq!(value(&mut open, &id), "fixture-value");
    }

    #[test]
    fn an_older_key_given_once_goes_in_the_file_when_the_safe_store_is_missing() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Available);
        let mut vault = Vault::open_with_key(home.path(), system_way(&fake));
        let id = make_with_item(&mut vault);
        let older = vault.unlock_key().unwrap();
        drop(vault);

        // The store lost it (a new keyring, another computer's copy of the folder).
        let gone = Fake::new(Mode::Unavailable);
        let mut locked = reopened(home.path(), file_way(&gone));
        assert!(locked.locked());
        assert!(locked.unlock(older.expose()));
        assert!(home.path().join("box/vault").join(KEY_FILE).exists());
        drop(locked);
        assert_eq!(value(&mut reopened(home.path(), file_way(&gone)), &id), "fixture-value");
    }

    #[test]
    fn a_make_cut_short_before_its_wrapped_key_reuses_the_kept_key() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Unavailable);
        let store = Store::with_file(&home.path().join("box/vault"), fake.clone());
        let first = store.for_new_vault().unwrap();
        store.save(&first).unwrap();
        // key.json was never written.
        assert_eq!(*store.for_new_vault().unwrap(), *first);
        let mut vault = Vault::open_with_key(home.path(), file_way(&fake));
        let id = make_with_item(&mut vault);
        drop(vault);
        assert_eq!(value(&mut reopened(home.path(), file_way(&fake)), &id), "fixture-value");
    }

    #[cfg(unix)]
    #[test]
    fn a_key_file_another_account_could_read_is_refused_and_says_so() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Unavailable);
        let mut vault = Vault::open_with_key(home.path(), file_way(&fake));
        let id = make_with_item(&mut vault);
        drop(vault);
        let folder = home.path().join("box/vault");
        let file = folder.join(KEY_FILE);
        let set = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();

        for (path, open, shared) in [(&file, 0o600, 0o644), (&folder, 0o700, 0o755)] {
            set(path, shared);
            let mut locked = reopened(home.path(), file_way(&fake));
            assert!(locked.locked());
            assert_eq!(locked.locked_why(), Some(NOT_PRIVATE));
            assert_eq!(locked.values(&id).err().unwrap().status, 423);
            set(path, open);
        }
        // A link in its place is never followed.
        std::fs::rename(&file, folder.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(folder.join("elsewhere"), &file).unwrap();
        assert_eq!(reopened(home.path(), file_way(&fake)).locked_why(), Some(NOT_PRIVATE));
        std::fs::remove_file(&file).unwrap();
        std::fs::rename(folder.join("elsewhere"), &file).unwrap();
        assert_eq!(value(&mut reopened(home.path(), file_way(&fake)), &id), "fixture-value");
    }

    #[cfg(unix)]
    #[test]
    fn a_key_file_with_a_second_name_is_refused_until_that_link_goes() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Unavailable);
        let mut vault = Vault::open_with_key(home.path(), file_way(&fake));
        let id = make_with_item(&mut vault);
        drop(vault);
        let folder = home.path().join("box/vault");
        let file = folder.join(KEY_FILE);
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::metadata(&file).unwrap().nlink(), 1, "Kuvo's own save leaves one name");
        let before: Vec<_> = ["key.json", "items.json", "vault.db", KEY_FILE].iter().map(|f| std::fs::read(folder.join(f)).unwrap()).collect();

        // Linked from somewhere a process running as the account could read (a project).
        let elsewhere = home.path().join("project");
        std::fs::create_dir(&elsewhere).unwrap();
        let link = elsewhere.join("copy");
        std::fs::hard_link(&file, &link).unwrap();
        let mut locked = reopened(home.path(), file_way(&fake));
        assert!(locked.locked());
        assert_eq!(locked.locked_why(), Some(LINKED));
        assert_eq!(locked.values(&id).err().unwrap().status, 423);
        drop(locked);
        let after: Vec<_> = ["key.json", "items.json", "vault.db", KEY_FILE].iter().map(|f| std::fs::read(folder.join(f)).unwrap()).collect();
        assert_eq!(before, after, "the vault stays as it was");
        assert!(link.exists(), "Kuvo leaves another link where it is");

        std::fs::remove_file(&link).unwrap();
        assert_eq!(value(&mut reopened(home.path(), file_way(&fake)), &id), "fixture-value");
    }

    #[cfg(unix)]
    #[test]
    fn a_draft_an_earlier_version_left_linked_to_the_key_file_is_cleared_and_the_vault_opens() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Unavailable);
        let mut vault = Vault::open_with_key(home.path(), file_way(&fake));
        let id = make_with_item(&mut vault);
        drop(vault);
        let folder = home.path().join("box/vault");
        // An earlier version stopped between linking its draft to the key file and removing it.
        let draft = folder.join(".kuvo-write-a1b2c3");
        std::fs::hard_link(folder.join(KEY_FILE), &draft).unwrap();
        assert_eq!(value(&mut reopened(home.path(), file_way(&fake)), &id), "fixture-value");
        assert!(!draft.exists());
    }

    #[test]
    fn a_key_file_that_doesnt_open_the_vault_never_hides_the_safe_stores_key() {
        // A make cut short left a key file; an earlier version then made the
        // vault with the safe store.
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("box/vault");
        let fake = Fake::new(Mode::Available);
        let stale = Store::with_file(&folder, fake.clone());
        stale.save(&stale.for_new_vault().unwrap()).unwrap();
        let mut vault = Vault::open_with_key(home.path(), system_way(&fake));
        let id = make_with_item(&mut vault);
        let older = vault.unlock_key().unwrap();
        drop(vault);

        assert_eq!(value(&mut reopened(home.path(), file_way(&fake)), &id), "fixture-value");

        // Without the safe store it says so, and its older key, given once,
        // takes the stale file's place.
        fake.set(Mode::Unavailable);
        let mut locked = reopened(home.path(), file_way(&fake));
        assert!(locked.locked());
        assert!(locked.locked_why().is_some_and(|why| why.contains("doesn't open its vault")));
        assert!(locked.unlock(older.expose()));
        drop(locked);
        assert_eq!(value(&mut reopened(home.path(), file_way(&fake)), &id), "fixture-value");
    }

    #[test]
    fn windows_keeps_every_key_in_its_safe_store_and_refuses_without_it() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::new(Mode::Available);
        let mut vault = Vault::open_with_key(home.path(), system_way(&fake));
        assert_eq!(vault.key_kept().0, "safe-store");
        let id = make_with_item(&mut vault);
        assert!(fake.holds());
        assert!(!home.path().join("box/vault").join(KEY_FILE).exists());
        drop(vault);
        assert_eq!(value(&mut reopened(home.path(), system_way(&fake)), &id), "fixture-value");

        let other = tempfile::tempdir().unwrap();
        let missing = Fake::new(Mode::Unavailable);
        let mut refused = Vault::open_with_key(other.path(), system_way(&missing));
        let error = refused.make().err().unwrap();
        assert_eq!(error.message, "The computer's safe store isn't available. Your vault hasn't been changed.");
        assert!(!refused.made());
        assert!(!other.path().join("box/vault").join(KEY_FILE).exists());
    }
}
