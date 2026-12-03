//! One seam for the resident's wrapped-vault key. No production file fallback.
use super::{Error, Result, crypto::Key};
#[cfg(target_os = "linux")]
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub(super) struct Store {
    folder: PathBuf,
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    System,
    Fixture,
    Refused,
}

impl Store {
    pub fn new(folder: &Path) -> Self {
        let kind = if cfg!(test) {
            Kind::Fixture
        } else if std::env::var_os("KUVO_TEST_VAULT_STORE").is_some() {
            // A malformed fixture never falls back to a real system store.
            if std::env::var("KUVO_TEST_VAULT_STORE").as_deref() == Ok("1") && isolated(folder) {
                Kind::Fixture
            } else {
                Kind::Refused
            }
        } else {
            Kind::System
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

    pub fn read(&self) -> Result<Option<Key>> {
        let bytes = match self.kind {
            Kind::Fixture => kuvo_store::files::read(&self.folder.join("test-system-key"))
                .map_err(unavailable)?
                .map(Zeroizing::new),
            Kind::System => platform::read(&self.folder, &self.name()).map_err(unavailable)?,
            Kind::Refused => {
                return Err(Error::refused(
                    503,
                    "The vault test store requires an isolated home.",
                ));
            }
        };
        bytes
            .map(|bytes| {
                let mut key = Zeroizing::new([0; 32]);
                if bytes.len() != key.len() {
                    return Err(Error::refused(
                        503,
                        "The computer's vault key can't be read.",
                    ));
                }
                key.copy_from_slice(&bytes);
                Ok(key)
            })
            .transpose()
    }

    pub fn save(&self, key: &Key) -> Result<()> {
        if let Some(prior) = self.read()? {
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
        match self.kind {
            Kind::Fixture => {
                kuvo_store::files::write_secret(&self.folder.join("test-system-key"), key.as_ref())
                    .map_err(unavailable)
            }
            Kind::System => platform::save(&self.folder, &self.name(), key).map_err(unavailable),
            Kind::Refused => Err(Error::refused(
                503,
                "The vault test store requires an isolated home.",
            )),
        }
    }
}

pub(super) fn isolated(folder: &Path) -> bool {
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

fn unavailable(error: io::Error) -> Error {
    Error::disk(
        "The computer's safe store isn't available. Your vault hasn't been changed.",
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
            return Err(io::Error::other("Keychain lookup failed"));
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
            Err(io::Error::other("Keychain save failed"))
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
            return Err(io::Error::other("Secret Service lookup failed"));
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
            Err(io::Error::other("Secret Service save failed"))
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
