//! Where this app keeps its device key (what your computers know it by, and its relay secret): the
//! system's keychain on a Mac, the app's alone; Credential Manager on Windows, your account's;
//! Secret Service on Linux, or a private file where there is no keyring.
//! Never logged, never in the kept list of computers.

use std::path::PathBuf;

use kuvo_box::link::{Keeper, Kept};

/// The Mac's keychain: one generic password of the app's own.
#[cfg(target_os = "macos")]
pub struct Keychain {
    service: String,
}

#[cfg(target_os = "macos")]
const ACCOUNT: &str = "link-identity";

#[cfg(target_os = "macos")]
impl Keychain {
    /// `service`: the item's service name (the app's own; a test's is another).
    pub fn new(service: impl Into<String>) -> Keychain {
        Keychain { service: service.into() }
    }
}

#[cfg(target_os = "macos")]
impl Keeper for Keychain {
    fn read(&self) -> Kept {
        /// `errSecItemNotFound`: nothing's kept. Anything else (locked, refused) isn't "nothing".
        const NOT_FOUND: i32 = -25300;
        match security_framework::passwords::get_generic_password(&self.service, ACCOUNT) {
            Ok(bytes) => String::from_utf8(bytes).map_or(Kept::Unreadable, Kept::Found),
            Err(error) if error.code() == NOT_FOUND => Kept::Nothing,
            Err(_) => Kept::Unreadable,
        }
    }

    fn write(&self, kept: &str) -> bool {
        security_framework::passwords::set_generic_password(&self.service, ACCOUNT, kept.as_bytes()).is_ok()
    }

    fn forget(&self) {
        let _ = security_framework::passwords::delete_generic_password(&self.service, ACCOUNT);
    }
}

/// Windows' Credential Manager: one generic credential of the app's own, your account's alone.
#[cfg(windows)]
pub struct CredentialManager {
    /// The credential's target name, as UTF-16 with its terminator.
    target: Vec<u16>,
}

#[cfg(windows)]
impl CredentialManager {
    /// `service`: the credential's name (the app's own; a test's is another).
    pub fn new(service: impl Into<String>) -> CredentialManager {
        let target = format!("{}/link-identity", service.into());
        CredentialManager { target: target.encode_utf16().chain([0]).collect() }
    }
}

#[cfg(windows)]
impl Keeper for CredentialManager {
    fn read(&self) -> Kept {
        use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
        use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW};
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: the target is a terminated UTF-16 string; `found` is written only on success.
        if unsafe { CredReadW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 {
            // (Nothing kept; anything else, refused or unreadable, isn't "nothing".)
            // SAFETY: no preconditions.
            return if unsafe { GetLastError() } == ERROR_NOT_FOUND { Kept::Nothing } else { Kept::Unreadable };
        }
        // SAFETY: a successful read returned a credential whose blob is `CredentialBlobSize` bytes;
        // it's copied before the credential is freed, once.
        let bytes = unsafe {
            let credential = &*found;
            let bytes = if credential.CredentialBlob.is_null() { Vec::new() } else { std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize).to_vec() };
            CredFree(found.cast());
            bytes
        };
        String::from_utf8(bytes).map_or(Kept::Unreadable, Kept::Found)
    }

    fn write(&self, kept: &str) -> bool {
        use windows_sys::Win32::Security::Credentials::{CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW};
        let Ok(size) = u32::try_from(kept.len()) else { return false };
        let user: Vec<u16> = "Kuvo".encode_utf16().chain([0]).collect();
        // (Local to this computer, never roamed with your profile.)
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: self.target.as_ptr().cast_mut(),
            CredentialBlobSize: size,
            CredentialBlob: kept.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_ptr().cast_mut(),
            // SAFETY: every other field of CREDENTIALW is a plain integer or pointer, zero meaning none.
            ..unsafe { std::mem::zeroed() }
        };
        // SAFETY: the credential's strings and blob outlive the call, which copies them.
        unsafe { CredWriteW(&credential, 0) != 0 }
    }

    fn forget(&self) {
        use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
        // SAFETY: the target is a terminated UTF-16 string.
        unsafe { CredDeleteW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    }
}

/// Linux: keep the device identity in Secret Service when available. Once a backend has
/// stored a key, don't silently switch to another one when the keyring is unavailable.
#[cfg(target_os = "linux")]
pub struct LinuxKeeper {
    service: String,
    file: PrivateFile,
    marker: PrivateFile,
}

#[cfg(target_os = "linux")]
impl LinuxKeeper {
    pub fn new(service: String, folder: &std::path::Path) -> Self {
        Self { service, file: PrivateFile::new(folder.join("identity")), marker: PrivateFile::new(folder.join("identity-keyring")) }
    }

    fn attributes(&self) -> [(&str, &str); 2] {
        [("application", self.service.as_str()), ("account", "link-identity")]
    }

    /// Forgets the key; whether the keyring was asked, and has none of it now.
    pub fn forget_kept(&self) -> bool {
        self.file.forget();
        smol::block_on(async {
            let Ok(service) = oo7::dbus::Service::new().await else { return false };
            let Ok(collection) = service.default_collection().await else { return false };
            let Ok(items) = collection.search_items(&self.attributes()).await else { return false };
            for item in items {
                if item.unlock(None).await.is_err() || item.delete(None).await.is_err() { return false; }
            }
            self.marker.forget();
            true
        })
    }
}

#[cfg(target_os = "linux")]
impl Keeper for LinuxKeeper {
    fn read(&self) -> Kept {
        let private = self.file.read();
        if private != Kept::Nothing { return private; }
        smol::block_on(async {
            let service = match oo7::dbus::Service::new().await {
                Ok(service) => service,
                Err(_) if self.marker.read() == Kept::Nothing => return Kept::Nothing,
                Err(_) => return Kept::Unreadable,
            };
            let Ok(collection) = service.default_collection().await else { return Kept::Unreadable };
            let Ok(items) = collection.search_items(&self.attributes()).await else { return Kept::Unreadable };
            let Some(item) = items.first() else { return Kept::Nothing };
            if item.unlock(None).await.is_err() || !self.marker.write("secret-service") { return Kept::Unreadable; }
            match item.secret().await {
                Ok(secret) => String::from_utf8(secret.as_bytes().to_vec()).map_or(Kept::Unreadable, Kept::Found),
                Err(_) => Kept::Unreadable,
            }
        })
    }

    fn write(&self, kept: &str) -> bool {
        if self.file.read() != Kept::Nothing { return self.file.write(kept); }
        smol::block_on(async {
            let service = match oo7::dbus::Service::new().await {
                Ok(service) => service,
                Err(_) if self.marker.read() == Kept::Nothing => return self.file.write(kept),
                Err(_) => return false,
            };
            let Ok(collection) = service.default_collection().await else { return false };
            if collection.unlock(None).await.is_err() || !self.marker.write("secret-service") { return false; }
            collection.create_item("Kuvo device identity", &self.attributes(), oo7::Secret::text(kept), true, None).await.is_ok()
        })
    }

    fn forget(&self) {
        self.forget_kept();
    }
}

/// A file only you can read (`0600`), in a folder only you can open.
pub struct PrivateFile {
    path: PathBuf,
}

impl PrivateFile {
    pub fn new(path: impl Into<PathBuf>) -> PrivateFile {
        PrivateFile { path: path.into() }
    }
}

impl Keeper for PrivateFile {
    fn read(&self) -> Kept {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Kept::Found(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Kept::Nothing,
            Err(_) => Kept::Unreadable,
        }
    }

    fn write(&self, kept: &str) -> bool {
        kuvo_box::boxes::write_private(&self.path, kept.as_bytes()).is_ok()
    }

    fn forget(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The app's own folder for what it keeps as a client, under `home`: `<root>/desktop` on every
/// computer (`~/.kuvo-code/desktop`; a copy of the app's, a demo's or a test's, in its own root).
/// Never in `~/Library/Application Support/<bundle ID>`, which on a Mac is the earlier Kuvo Code's
/// folder (0.7's), only ever read by the move from it. Nothing of a box's is in it.
pub fn folder_of(home: &std::path::Path, root: &str) -> PathBuf {
    home.join(root).join("desktop")
}

/// The link's log, in the app's own folder ([`kuvo_box::link::log`]).
pub const LINK_LOG: &str = "link.log";

/// Your computers, as this app follows them: what it keeps of them (`boxes.json`) in its own
/// folder under `home`, this device's key with `keeper`, `nearest` the box on this computer.
pub fn boxes(home: &std::path::Path, root: &str, nearest: Option<std::sync::Arc<dyn kuvo_box::transport::Transport>>, keeper: std::sync::Arc<dyn kuvo_box::link::Keeper>, dial: std::sync::Arc<dyn kuvo_box::link::Dial>) -> kuvo_box::boxes::Boxes {
    // How the link to your other computers fares (each connection lost, and why), for a report:
    // `link.log` beside them, never on screen.
    kuvo_box::link::log::to_file(folder_of(home, root).join(LINK_LOG));
    kuvo_box::link::log::note(format!("Kuvo {} started", option_env!("KUVO_APP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))));
    kuvo_box::boxes::Boxes::new(kuvo_box::boxes::Options {
        nearest,
        keeper,
        dial,
        name: kuvo_box::boxes::device_name(),
        // (The bundle's version where it was built into one: scripts/build-desktop-app.sh.)
        app: option_env!("KUVO_APP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")).to_owned(),
        kept: Some(folder_of(home, root).join("boxes.json")),
        timing: Default::default(),
    })
}
