//! A picture or file that several keep (a conversation, the artifacts, the Library, the Work Queue)
//! takes its space once: where the disk can, each one's file is a clone of one that's here already.
//! Every one stays a file of its own, so one that's deleted or replaced takes nothing from the
//! others, and nothing counts who uses what. (macOS, and Linux on Btrfs or XFS. Elsewhere, whole.)

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// The folder of a conversation's attachments with the pictures its transcript had as data.
pub const TRANSCRIPT_PICTURES: &str = "transcript-pictures";

/// Writes a private file, a clone of one that holds `bytes` already: of `near`, where they may come
/// from, or of what's kept by its content in `home`.
pub fn write(home: &Path, path: &Path, bytes: &[u8], near: impl IntoIterator<Item = PathBuf>) -> std::io::Result<()> {
    let kept = std::iter::once_with(|| kept(home, bytes)).flatten();
    crate::files::write_like(path, bytes, near.into_iter().chain(kept))
}

/// The files of `home` named for this content, there or not.
fn kept(home: &Path, bytes: &[u8]) -> Vec<PathBuf> {
    let hash = hex::encode(Sha256::digest(bytes));
    let mut files = vec![home.join("artifacts/copies").join(&hash[..2]).join(&hash)];
    if let Some(mime) = crate::file_kinds::picture_mime(bytes) {
        let name = format!("{hash}.{}", mime.trim_start_matches("image/").replace("jpeg", "jpg"));
        files.push(home.join("library/images").join(&name));
        let conversations = std::fs::read_dir(home.join("attachments")).into_iter().flatten().flatten();
        files.extend(conversations.map(|folder| folder.path().join(TRANSCRIPT_PICTURES).join(&name)));
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Where `file` starts on the disk.
    #[cfg(target_os = "macos")]
    fn place(file: &Path) -> i64 {
        use std::os::fd::AsRawFd as _;
        let file = fs::File::open(file).unwrap();
        let mut at = libc::log2phys { l2p_flags: 0, l2p_contigbytes: 1, l2p_devoffset: 0 };
        // SAFETY: the file is open, and the call fills in what it's given.
        assert_eq!(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_LOG2PHYS_EXT, &mut at) }, 0);
        at.l2p_devoffset
    }

    /// On a disk that can't, they only hold the same.
    #[cfg(not(target_os = "macos"))]
    fn place(_: &Path) -> i64 { 0 }

    fn picture(seed: u8) -> Vec<u8> {
        [vec![0x89, b'P', b'N', b'G'], vec![seed; 200_000]].concat()
    }

    fn put(path: PathBuf, bytes: &[u8]) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_picture_kept_by_many_is_on_the_disk_once_and_each_ones_stays_when_the_others_go() {
        let home = tempfile::tempdir().unwrap();
        let (home, bytes) = (home.path(), picture(1));
        let hash = hex::encode(Sha256::digest(&bytes));
        let shot = put(home.join("project/shot.png"), &bytes);
        let copy = home.join("artifacts/copies").join(&hash[..2]).join(&hash);
        let conversation = |id: &str| home.join("attachments").join(id).join(TRANSCRIPT_PICTURES).join(format!("{hash}.png"));
        write(home, &copy, &bytes, [shot.clone()]).unwrap();
        // By its content, each from one that's still there.
        write(home, &conversation("ses_a"), &bytes, None).unwrap();
        fs::write(&shot, picture(2)).unwrap();
        fs::remove_file(&copy).unwrap();
        write(home, &conversation("ses_b"), &bytes, [shot.clone()]).unwrap();
        fs::remove_dir_all(home.join("attachments/ses_a")).unwrap();
        let library = home.join("library/images").join(format!("{hash}.png"));
        write(home, &library, &bytes, None).unwrap();
        assert_eq!(place(&library), place(&conversation("ses_b")));
        write(home, &copy, &bytes, None).unwrap();
        assert_eq!(place(&library), place(&copy));

        fs::write(&library, "changed").unwrap();
        assert!(fs::read(conversation("ses_b")).unwrap() == bytes && fs::read(&copy).unwrap() == bytes);
        assert_eq!(fs::read_dir(copy.parent().unwrap()).unwrap().count(), 1, "no draft is left");
    }

    #[test]
    fn what_only_looks_the_same_isnt_taken_for_it() {
        let home = tempfile::tempdir().unwrap();
        let (home, bytes) = (home.path(), picture(1));
        let hash = hex::encode(Sha256::digest(&bytes));
        // Of the same size, a damaged copy by its name, a folder, and one that isn't there.
        let other = put(home.join("other.png"), &picture(2));
        put(home.join("artifacts/copies").join(&hash[..2]).join(&hash), &bytes[1..]);
        let to = home.join("attachments/ses_a/one/shot.png");
        write(home, &to, &bytes, [other, home.to_owned(), home.join("none")]).unwrap();
        assert!(fs::read(&to).unwrap() == bytes);
        assert_eq!(fs::read_dir(to.parent().unwrap()).unwrap().count(), 1, "no draft is left");
    }

    #[cfg(unix)]
    #[test]
    fn a_clone_is_the_accounts_alone_and_as_new_as_any_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        let from = put(home.path().join("shot.png"), &picture(1));
        let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::options().write(true).open(&from).unwrap().set_modified(long_ago).unwrap();
        fs::set_permissions(&from, fs::Permissions::from_mode(0o444)).unwrap();
        let to = home.path().join("kept/shot.png");
        write(home.path(), &to, &picture(1), [from]).unwrap();
        let made = fs::metadata(&to).unwrap();
        assert_eq!(made.permissions().mode() & 0o777, 0o600);
        assert!(made.modified().unwrap() > long_ago + std::time::Duration::from_secs(1_000_000));
    }
}
