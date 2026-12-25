//! Whether the app of a Mac was deleted: it's in the Trash or gone, and no other copy of it is
//! installed. One that was moved, renamed or updated, or whose disk isn't connected, wasn't.

use std::{
    ffi::{CStr, OsStr, c_void},
    fs, io,
    os::{fd::AsRawFd as _, unix::ffi::OsStrExt as _, unix::fs::{MetadataExt as _, OpenOptionsExt as _}},
    path::{Component, Path, PathBuf},
};

use super::{Info, KEPT, read_only, translocated};
use crate::APP_ID;

/// How the app stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stands {
    /// Where it said it opens from.
    There,
    /// In these places instead.
    Elsewhere(Vec<PathBuf>),
    /// The disk it's on isn't connected, or it can't be told whether it's there.
    Away,
    Deleted,
}

/// A bundle followed wherever it's moved on its disk.
pub struct Followed {
    file: fs::File,
    bundle: PathBuf,
    id: String,
}

impl Followed {
    /// None where there's no app at `bundle`.
    pub fn of(bundle: &Path) -> Option<Self> {
        let id = Info::of(bundle)?.id;
        // (Only for its events: a disk it's on can still be ejected.)
        let file = fs::File::options().read(true).custom_flags(libc::O_EVTONLY).open(bundle).ok()?;
        Some(Self { file, bundle: bundle.to_owned(), id })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Where it is now; none once it's gone for good.
    pub fn now(&self) -> Option<PathBuf> {
        let mut path = [0u8; libc::PATH_MAX as usize];
        // SAFETY: an open file, and a buffer of the size F_GETPATH writes at most.
        if unsafe { libc::fcntl(self.file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } != 0 {
            return None;
        }
        let path = path_in(&path)?;
        let (this, there) = (self.file.metadata().ok()?, fs::symlink_metadata(&path).ok()?);
        (this.ino() == there.ino() && this.dev() == there.dev()).then_some(path)
    }
}

fn path_in(buffer: &[u8]) -> Option<PathBuf> {
    Some(PathBuf::from(OsStr::from_bytes(CStr::from_bytes_until_nul(buffer).ok()?.to_bytes())))
}

/// Where this looks.
pub struct Look<'a> {
    /// Where disks are (`/Volumes`).
    pub disks: &'a Path,
    /// Every app with this bundle ID the system knows of.
    pub copies: &'a dyn Fn(&str) -> Vec<PathBuf>,
    /// Kuvo's own folder: the versions it keeps there aren't installed.
    pub own: &'a Path,
}

impl Look<'_> {
    /// How the app that said it opens from `bundle` stands.
    pub fn at(&self, bundle: &Path, followed: Option<&Followed>) -> Stands {
        match there(bundle) {
            Some(true) => return Stands::There,
            None => return Stands::Away,
            Some(false) => {}
        }
        if self.away(bundle) || translocated(bundle) {
            return Stands::Away;
        }
        let followed = followed.filter(|followed| followed.bundle == bundle);
        let id = followed.map_or(APP_ID, |followed| &followed.id);
        let mut found: Vec<PathBuf> = followed.and_then(Followed::now).into_iter().chain((self.copies)(id)).collect();
        found.retain(|copy| self.installed(copy, id));
        found.sort();
        found.dedup();
        if found.is_empty() { Stands::Deleted } else { Stands::Elsewhere(found) }
    }

    fn away(&self, bundle: &Path) -> bool {
        let Ok(within) = bundle.strip_prefix(self.disks) else { return false };
        within.components().next().is_some_and(|disk| !self.disks.join(disk).exists())
    }

    /// (Not one in the Trash, one an update keeps beside the app, nor the disk image it was installed from.)
    fn installed(&self, copy: &Path, id: &str) -> bool {
        let kept = |part: Component| matches!(part.as_os_str().to_str(), Some(".Trash" | ".Trashes" | KEPT));
        !copy.components().any(kept) && !copy.starts_with(self.own) && Info::of(copy).map_or_else(|| there(copy) != Some(false), |info| info.id == id) && !read_only(copy)
    }
}

/// Whether an app is at `bundle`; none where that can't be told, as in a folder macOS keeps from Kuvo.
fn there(bundle: &Path) -> Option<bool> {
    match fs::symlink_metadata(bundle.join("Contents/Info.plist")) {
        Ok(_) => Some(true),
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Some(false),
        Err(_) => None,
    }
}

/// Every app with this bundle ID that macOS knows of, and those in the folders apps are in.
pub fn copies(id: &str) -> Vec<PathBuf> {
    let mut found = known(id);
    let own = std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications"));
    for folder in [Some(PathBuf::from("/Applications")), own].into_iter().flatten() {
        let apps = fs::read_dir(folder).into_iter().flatten().flatten().map(|each| each.path());
        found.extend(apps.filter(|path| path.extension().is_some_and(|kind| kind == "app") && Info::of(path).is_some_and(|info| info.id == id)));
    }
    found
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyApplicationURLsForBundleIdentifier(id: *const c_void, error: *mut *const c_void) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithBytes(allocator: *const c_void, bytes: *const u8, length: isize, encoding: u32, external: u8) -> *const c_void;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, at: isize) -> *const c_void;
    fn CFURLGetFileSystemRepresentation(url: *const c_void, resolve: u8, buffer: *mut u8, size: isize) -> u8;
    fn CFRelease(value: *const c_void);
}

fn known(id: &str) -> Vec<PathBuf> {
    const UTF8: u32 = 0x0800_0100;
    let mut found = Vec::new();
    // SAFETY: each value made or copied here is checked, and let go of once; those an array gives are its
    // own, read while it's held. The buffer is as long as it's said to be.
    unsafe {
        let name = CFStringCreateWithBytes(std::ptr::null(), id.as_ptr(), id.len() as isize, UTF8, 0);
        if name.is_null() {
            return found;
        }
        let urls = LSCopyApplicationURLsForBundleIdentifier(name, std::ptr::null_mut());
        CFRelease(name);
        if urls.is_null() {
            return found;
        }
        for at in 0..CFArrayGetCount(urls) {
            let mut path = [0u8; libc::PATH_MAX as usize];
            if CFURLGetFileSystemRepresentation(CFArrayGetValueAtIndex(urls, at), 1, path.as_mut_ptr(), path.len() as isize) != 0 {
                found.extend(path_in(&path));
            }
        }
        CFRelease(urls);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "run.kuvo.test.deleted";

    fn app(at: &Path) {
        fs::create_dir_all(at.join("Contents")).unwrap();
        fs::write(at.join("Contents/Info.plist"), format!("<dict><key>CFBundleIdentifier</key><string>{ID}</string><key>CFBundleShortVersionString</key><string>0.9.0</string><key>CFBundleExecutable</key><string>Kuvo</string></dict>")).unwrap();
    }

    #[test]
    fn only_an_app_that_is_gone_or_in_the_trash_was_deleted() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (disks, own) = (root.join("Volumes"), root.join(".kuvo-code"));
        let (bundle, moved, trashed, other) = (root.join("Applications/Kuvo.app"), root.join("Tools/Agents.app"), root.join(".Trash/Kuvo.app"), root.join("Other/Kuvo.app"));
        for folder in ["Tools", ".Trash"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        // (An older version Kuvo keeps for itself is known to the system all along.)
        let kept = own.join("app/versions/v_0.8.1/bundle");
        app(&kept);
        let copies = |id: &str| {
            assert_eq!(id, ID);
            [&kept, &trashed, &other].into_iter().cloned().collect()
        };
        let look = Look { disks: &disks, copies: &copies, own: &own };

        app(&bundle);
        let followed = Followed::of(&bundle).unwrap();
        assert_eq!(look.at(&bundle, Some(&followed)), Stands::There);
        fs::rename(&bundle, &moved).unwrap();
        assert_eq!(look.at(&bundle, Some(&followed)), Stands::Elsewhere(vec![moved.clone()]), "moved and renamed");
        fs::rename(&moved, &trashed).unwrap();
        assert_eq!(followed.now().as_ref(), Some(&trashed));
        assert_eq!(look.at(&bundle, Some(&followed)), Stands::Deleted, "in the Trash");
        app(&other);
        assert_eq!(look.at(&bundle, Some(&followed)), Stands::Elsewhere(vec![other.clone()]), "another copy is installed");
        fs::remove_dir_all(&other).unwrap();
        app(&bundle);
        assert_eq!(look.at(&bundle, Some(&followed)), Stands::There, "put there again by hand");
        fs::remove_dir_all(&bundle).unwrap();
        fs::remove_dir_all(&trashed).unwrap();
        assert_eq!(look.at(&bundle, Some(&followed)), Stands::Deleted, "gone for good");
    }

    #[test]
    fn an_app_on_a_disk_that_isnt_connected_wasnt_deleted() {
        let scratch = tempfile::tempdir().unwrap();
        let disks = scratch.path().join("Volumes");
        let bundle = disks.join("Work/Kuvo.app");
        let look = Look { disks: &disks, copies: &|_| Vec::new(), own: &scratch.path().join(".kuvo-code") };
        assert_eq!(look.at(&bundle, None), Stands::Away);
        fs::create_dir_all(disks.join("Work")).unwrap();
        assert_eq!(look.at(&bundle, None), Stands::Deleted, "its disk is here, without it");
    }

    /// Opened from a download, macOS runs the app from a place of its own that goes with it; and a folder
    /// macOS keeps from Kuvo may well have it.
    #[test]
    fn an_app_that_cant_be_seen_wasnt_deleted() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let look = Look { disks: &root.join("Volumes"), copies: &|_| Vec::new(), own: &root.join(".kuvo-code") };
        assert_eq!(look.at(&root.join("AppTranslocation/7C1F/d/Kuvo.app"), None), Stands::Away);
        let kept = root.join("Downloads");
        let bundle = kept.join("Kuvo.app");
        app(&bundle);
        fs::set_permissions(&kept, fs::Permissions::from_mode(0o000)).unwrap();
        let stands = look.at(&bundle, None);
        fs::set_permissions(&kept, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(stands, Stands::Away);
    }

    #[test]
    fn macos_is_asked_which_apps_it_knows() {
        assert!(copies("com.apple.finder").iter().any(|app| app.ends_with("Finder.app")));
        assert_eq!(copies("run.kuvo.test.none"), Vec::<PathBuf>::new());
    }
}
