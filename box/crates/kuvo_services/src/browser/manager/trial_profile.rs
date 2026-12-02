//! Keep the last working profile intact until Chrome has started successfully.
//! A crash during a trial leaves the backup for the next launch to recover.
use kuvo_store::files;
use std::{fs, io, path::Path};

const BACKUP: &str = ".stable-profile-backup";

pub(super) fn prepare(browser: &Path, candidate: &Path) -> io::Result<()> {
    let id = candidate
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("Invalid browser build."))?;
    let stage = tempfile::Builder::new()
        .prefix(".stable-profile-copy-")
        .tempdir_in(browser)?;
    let profile = browser.join("profile");
    if profile.exists() {
        let needed = size(&profile)?.saturating_add(200_000_000);
        if kuvo_os::platform::available_space(browser).is_ok_and(|free| free < needed) {
            return Err(io::Error::other(
                "Not enough free space to preserve the browser profile.",
            ));
        }
        copy(&profile, &stage.path().join("profile"))?;
        files::write_new(&stage.path().join("had-profile"), b"yes")?;
    }
    files::write_new(&stage.path().join("build"), id.as_bytes())?;
    files::sync_tree(stage.path(), browser)?;
    let backup = browser.join(BACKUP);
    fs::rename(stage.path(), &backup)?;
    files::sync_parent(&backup)
}

fn size(folder: &Path) -> io::Result<u64> {
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Err(io::Error::other("The browser profile is not a folder."));
    }
    let mut total = 0u64;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            total = total.saturating_add(size(&entry.path())?);
        } else if kind.is_file() {
            total = total.saturating_add(entry.metadata()?.len());
        }
    }
    Ok(total)
}

fn copy(source: &Path, target: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(source)?.is_dir() {
        return Err(io::Error::other("The browser profile is not a folder."));
    }
    files::create_private_dirs(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = target.join(entry.file_name());
        if kind.is_dir() {
            copy(&entry.path(), &dest)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), dest)?;
        } else if !entry.file_name().to_string_lossy().starts_with("Singleton") {
            // Chrome's singleton lock/socket symlinks belong to the old process,
            // not to its profile. Never follow arbitrary links while copying.
            return Err(io::Error::other(
                "The browser profile contains an unsupported entry.",
            ));
        }
    }
    Ok(())
}

pub(super) fn recover(browser: &Path, selected: &Path) -> io::Result<()> {
    // Clean up only discarded (never recoverable) backups from earlier launches.
    for entry in fs::read_dir(browser)?.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(".stable-profile-discard-")
            || entry
                .file_name()
                .to_string_lossy()
                .starts_with(".stable-profile-copy-")
        {
            let _ = files::remove_tree_synced(&entry.path());
        }
    }
    let backup = browser.join(BACKUP);
    if !backup.exists() {
        return Ok(());
    }
    let id = files::text_of(&backup.join("build"))
        .ok_or_else(|| io::Error::other("Browser profile backup has no build name."))?;
    if selected.file_name().and_then(|n| n.to_str()) != Some(id.as_str()) {
        let profile = browser.join("profile");
        let saved = backup.join("profile");
        if saved.exists() {
            files::remove_tree_synced(&profile)?;
            fs::rename(saved, &profile)?;
            files::sync_parent(&profile)?;
        } else if !backup.join("had-profile").exists() {
            files::remove_tree_synced(&profile)?;
        }
    }
    // Once restored or committed, move the backup out of the recoverable
    // location atomically before attempting recursive deletion.
    let retired = browser.join(".stable-profile-discard-retired");
    fs::rename(&backup, &retired)?;
    files::sync_parent(&retired)?;
    let _ = files::remove_tree_synced(&retired);
    Ok(())
}
