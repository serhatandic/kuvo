//! A removal accepted while daily backups existed can rely on a point they saved: it's read back
//! and authenticated before anything is erased. Nothing makes such a point any more.
use std::{
    io,
    path::{Path, PathBuf},
};

use kuvo_store::{declarations, files};
use serde::{Deserialize, Serialize};

use super::{Error, PointId, RecoveryKey, Result, Source, archive, context};

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct ConfiguredPoint {
    source: Source,
    id: PointId,
    at: i64,
}

#[derive(Deserialize)]
struct Configuration {
    version: u64,
    source: Source,
    key: String,
    dest: Destination,
    disk: Option<u64>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Destination {
    Disk { path: PathBuf },
    Computer {},
}

fn read_configuration(home: &Path) -> Result<Option<Configuration>> {
    let file = home.join("backup/configuration.json");
    let Some(bytes) = files::read(&file)? else {
        return Ok(None);
    };
    let config: Configuration = serde_json::from_slice(&bytes)?;
    if config.version != 1 {
        return Err(Error::Message("Unsupported backup configuration."));
    }
    Ok(Some(config))
}

/// Where the point is on the selected disk: outside what's erased, and through no link.
fn archive_on_disk(config: &Configuration, erase_boundary: &Path, id: &PointId) -> Result<PathBuf> {
    let Destination::Disk { path } = &config.dest else {
        return Err(Error::Message(
            "The verified pre-wipe backup could not be confirmed.",
        ));
    };
    std::fs::metadata(path)
        .map_err(|error| Error::Detail(format!("reading {}: {error}", path.display())))?;
    if files::file_stamp(path)?.map(|stamp| stamp.device) != config.disk {
        return Err(Error::Message("Reconnect the selected backup disk."));
    }
    let folder = path.canonicalize()?;
    let home = erase_boundary.canonicalize()?;
    if !path.is_absolute() || folder.starts_with(&home) || home.starts_with(&folder) {
        return Err(Error::Message(
            "The backup folder isn’t separate from the Kuvo folder.",
        ));
    }
    let storage = declarations::data("diskBackupArchives")
        .and_then(|kind| kind.external)
        .expect("backup destination is declared");
    let root = folder.join(storage.root).join(config.source.to_string());
    if root.canonicalize()? != root {
        return Err(Error::Message("The backup folder contains a link."));
    }
    let suffix = storage.archive_suffix.expect("archive suffix is declared");
    Ok(root.join(format!("{id}{suffix}")))
}

// Daily backup configuration is retired. Only an already journaled point
// needs the legacy configuration and recovery key for verification.
pub(crate) fn with_verified_configured_disk<T>(
    home: &Path,
    erase_boundary: &Path,
    point: Option<&ConfiguredPoint>,
    commit: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let verify = || -> Result<()> {
        let Some(point) = point else { return Ok(()) };
        let config = read_configuration(home)?
            .filter(|config| config.source == point.source)
            .ok_or(Error::Message("The pre-wipe backup configuration changed."))?;
        let file = archive_on_disk(&config, erase_boundary, &point.id)?;
        let key = RecoveryKey::parse(&config.key)?;
        archive::authenticate(&file, &key, &context(&point.source, &point.id)).map_err(|_| {
            Error::Message("The backup could not be read back and verified. Check its destination and retry.")
        })
    };
    verify().map_err(io::Error::other)?;
    commit().map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;
    use std::fs;

    /// A removal that relies on a saved point goes on only with that point whole on its disk.
    #[test]
    fn a_journaled_point_is_read_back_before_anything_is_erased() {
        let scratch = tempfile::tempdir().unwrap();
        let (home, disk) = (scratch.path().join("home"), scratch.path().join("disk"));
        fs::create_dir_all(home.join("backup")).unwrap();
        fs::create_dir_all(&disk).unwrap();
        let source = "b_AAAAAAAAAAAAAAAAAAAAAA";
        let id = "2026-02-02T024000.000Z-wipe-0123456789abcdef";
        let point: ConfiguredPoint = serde_json::from_value(json!({"source":source,"id":id,"at":1})).unwrap();
        let configure = |source: &str, dest: serde_json::Value, device: Option<u64>| {
            let config = json!({"version":1,"source":source,"key":URL_SAFE_NO_PAD.encode([35; 32]),"dest":dest,"disk":device});
            fs::write(home.join("backup/configuration.json"), config.to_string()).unwrap();
        };
        let on_disk = json!({"kind":"disk","path":disk});
        let device = files::file_stamp(&disk).unwrap().map(|stamp| stamp.device);
        let erases = || {
            let mut erased = false;
            let result = with_verified_configured_disk(&home, &home, Some(&point), || {
                erased = true;
                Ok(())
            });
            assert_eq!(result.is_ok(), erased);
            erased
        };
        configure(source, on_disk.clone(), device);
        assert!(!erases(), "nothing is saved there");
        assert_eq!(fs::read_dir(&disk).unwrap().count(), 0, "looking leaves nothing on the disk");

        let folder = disk.join("kuvo-backups").join(source);
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("{id}.kuvo"));
        let context = format!("backup\0{source}\0{id}");
        let whole = archive::sealed(&RecoveryKey([35; 32]), context.as_bytes(), b"the saved work, encrypted");
        fs::write(&file, &whole).unwrap();
        assert!(erases());

        let mut changed = whole.clone();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(&file, &changed).unwrap();
        assert!(!erases(), "the archive changed");
        fs::write(&file, &whole).unwrap();
        configure(source, on_disk.clone(), device.map(|device| device + 1));
        assert!(!erases(), "another disk is there");
        configure("b_BBBBBBBBBBBBBBBBBBBBBB", on_disk, device);
        assert!(!erases(), "it's another computer's configuration");
        configure(source, json!({"kind":"computer","computer":"one"}), None);
        assert!(!erases(), "the point isn't on a disk");
        assert!(with_verified_configured_disk(&home, &home, None, || Ok(())).is_ok());
    }
}
